//! Decrypted clips and what Spotlight gets to see of them.
//!
//! Clips never change once uploaded, so they're cached in memory by ID and
//! only fetched once. Entries go when the relay stops listing them (expired
//! or deleted), and the oldest go first once the cache is full.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use yacs_client::Client;
use yacs_core::api::ClipMeta;
use yacs_core::{Clip, ClipItem, Payload};

/// Enough for a few dozen screenshots.
pub const CACHE_BYTES: u64 = 256 * 1024 * 1024;
/// Text beyond this isn't needed for a preview.
const PREVIEW_TEXT_CHARS: usize = 20_000;
/// Rendering huge HTML in the preview is slow; plain text is shown instead.
const PREVIEW_HTML_BYTES: usize = 512 * 1024;

pub struct Entry {
    pub meta: ClipMeta,
    pub clip: Clip,
}

impl Entry {
    /// The image to preview: the clip's image, or else its first image file.
    pub fn image(&self) -> Option<&[u8]> {
        let items = &self.clip.items;
        let image = items.iter().find_map(|item| match item {
            ClipItem::Image(image) => Some(&image.data),
            _ => None,
        });
        let file = || {
            items.iter().find_map(|item| match item {
                ClipItem::File(file) if file.is_image() => Some(&file.data),
                _ => None,
            })
        };
        image.or_else(file).map(Vec::as_slice)
    }

    pub fn has_files(&self) -> bool {
        self.clip
            .items
            .iter()
            .any(|item| matches!(item, ClipItem::File(_) | ClipItem::Stream(_)))
            || !self.clip.empty_folders().is_empty()
    }

    /// Bytes this entry holds in memory: a chunked clip's files aren't here.
    fn cached_bytes(&self) -> u64 {
        if !self.meta.chunked {
            return self.meta.size;
        }
        let items = self.clip.items.iter().map(|item| match item {
            ClipItem::Text(s) | ClipItem::Html(s) | ClipItem::Rtf(s) => s.len(),
            ClipItem::Image(image) => image.data.len(),
            ClipItem::File(file) => file.data.len(),
            ClipItem::Stream(stream) => stream.files.iter().map(|f| f.name.len() + 64).sum(),
            ClipItem::Ext(ext) => ext.data.len(),
        });
        items.sum::<usize>() as u64
    }
}

/// A clip of one space: `(Space::id, clip id)`. The same clip id could be
/// in two spaces (on two relays), and a clip that arrives late must not land
/// in the space shown now.
type Key = (String, String);

pub struct ClipCache {
    entries: HashMap<Key, Arc<Entry>>,
    /// Insertion order, oldest first.
    order: VecDeque<Key>,
    bytes: u64,
    limit: u64,
}

fn key(space: &str, id: &str) -> Key {
    (space.to_owned(), id.to_owned())
}

impl ClipCache {
    pub fn new(limit: u64) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            bytes: 0,
            limit,
        }
    }

    pub fn get(&self, space: &str, id: &str) -> Option<Arc<Entry>> {
        self.entries.get(&key(space, id)).cloned()
    }

    /// Always keeps the new entry, even if it alone exceeds the limit.
    pub fn insert(&mut self, space: &str, entry: Entry) -> Arc<Entry> {
        let key = key(space, &entry.meta.id);
        self.remove_key(&key);
        let entry = Arc::new(entry);
        self.bytes += entry.cached_bytes();
        self.entries.insert(key.clone(), entry.clone());
        self.order.push_back(key);
        while self.bytes > self.limit && self.order.len() > 1 {
            let oldest = self.order[0].clone();
            self.remove_key(&oldest);
        }
        entry
    }

    pub fn remove(&mut self, space: &str, id: &str) {
        self.remove_key(&key(space, id));
    }

    fn remove_key(&mut self, key: &Key) {
        if let Some(entry) = self.entries.remove(key) {
            self.bytes -= entry.cached_bytes();
            self.order.retain(|o| o != key);
        }
    }

    fn remove_where(&mut self, gone: impl Fn(&Key) -> bool) {
        let gone: Vec<Key> = self.order.iter().filter(|k| gone(k)).cloned().collect();
        for key in gone {
            self.remove_key(&key);
        }
    }

    /// Drop the space's clips the relay no longer lists.
    pub fn retain_listed(&mut self, space: &str, listed: &[ClipMeta]) {
        let listed: HashSet<&str> = listed.iter().map(|m| m.id.as_str()).collect();
        self.remove_where(|(s, id)| s == space && !listed.contains(id.as_str()));
    }

    /// Drop every space's clips but this one's, e.g. after switching to it.
    pub fn retain_space(&mut self, space: Option<&str>) {
        self.remove_where(|(s, _)| Some(s.as_str()) != space);
    }

    /// Drop the space's clips, e.g. when it was cleared.
    pub fn clear_space(&mut self, space: &str) {
        self.remove_where(|(s, _)| s == space);
    }
}

/// From the cache, or fetched and decrypted. `None` if the relay doesn't
/// have the clip (anymore).
pub async fn load(
    client: &Client,
    cache: &Mutex<ClipCache>,
    space: &str,
    id: &str,
) -> Result<Option<Arc<Entry>>, String> {
    if let Some(entry) = lock(cache).get(space, id) {
        return Ok(Some(entry));
    }
    let Some((meta, payload)) = client.get(id).await.map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let Payload::Clip(clip) = payload;
    Ok(Some(lock(cache).insert(space, Entry { meta, clip })))
}

/// Encrypt and upload the items; the sent clip goes straight into the cache.
pub async fn send(
    client: &Client,
    cache: &Mutex<ClipCache>,
    space: &str,
    device_name: String,
    items: Vec<ClipItem>,
    ttl: Duration,
    progress: Option<Arc<dyn Fn(u64, u64) + Send + Sync>>,
) -> Result<Arc<Entry>, String> {
    let payload = Payload::Clip(Clip {
        created_at_ms: now_ms(),
        device_name,
        items,
    });
    let meta = client
        .push_reporting(&payload, Some(ttl), progress)
        .await
        .map_err(|e| e.to_string())?;
    let Payload::Clip(clip) = payload;
    Ok(lock(cache).insert(space, Entry { meta, clip }))
}

/// For `Clip::created_at_ms`.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn lock(cache: &Mutex<ClipCache>) -> std::sync::MutexGuard<'_, ClipCache> {
    cache.lock().expect("clip cache lock poisoned")
}

/// A decrypted clip as Spotlight shows it: capped text for the preview and
/// image facts. Image bytes are fetched separately, as binary.
#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ClipView {
    pub meta: ClipMeta,
    pub device_name: String,
    pub text: Option<String>,
    /// `text` was cut to `PREVIEW_TEXT_CHARS`.
    pub text_truncated: bool,
    /// `None` when the clip has no HTML or it's too large to preview.
    pub html: Option<String>,
    /// The clip has HTML, previewed or not.
    pub has_html: bool,
    pub rtf: bool,
    pub image: Option<ImageView>,
    pub files: Vec<FileView>,
    /// Copied folders' empty folders, named like the files.
    pub empty_folders: Vec<String>,
}

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FileView {
    pub name: String,
    pub mime: String,
    pub size: u64,
}

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ImageView {
    pub mime: String,
    pub size: usize,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

impl From<&Entry> for ClipView {
    fn from(entry: &Entry) -> Self {
        let mut view = ClipView {
            meta: entry.meta.clone(),
            device_name: entry.clip.device_name.clone(),
            text: None,
            text_truncated: false,
            html: None,
            has_html: false,
            rtf: false,
            image: None,
            files: Vec::new(),
            empty_folders: entry.clip.empty_folders(),
        };
        for item in &entry.clip.items {
            match item {
                ClipItem::Text(text) if view.text.is_none() => {
                    let cut = text.char_indices().nth(PREVIEW_TEXT_CHARS);
                    view.text_truncated = cut.is_some();
                    view.text = Some(match cut {
                        Some((at, _)) => text[..at].to_owned(),
                        None => text.clone(),
                    });
                }
                ClipItem::Html(html) => {
                    view.has_html = true;
                    if view.html.is_none() && html.len() <= PREVIEW_HTML_BYTES {
                        view.html = Some(html.clone());
                    }
                }
                ClipItem::Rtf(_) => view.rtf = true,
                ClipItem::Image(image) if view.image.is_none() => {
                    let size = image::ImageReader::new(std::io::Cursor::new(&image.data))
                        .with_guessed_format()
                        .ok()
                        .and_then(|reader| reader.into_dimensions().ok());
                    view.image = Some(ImageView {
                        mime: image.mime.clone(),
                        size: image.data.len(),
                        width: size.map(|s| s.0),
                        height: size.map(|s| s.1),
                    });
                }
                ClipItem::File(file) => view.files.push(FileView {
                    name: file.name.clone(),
                    mime: file.mime.clone(),
                    size: file.data.len() as u64,
                }),
                ClipItem::Stream(stream) => {
                    view.files.extend(stream.files.iter().map(|file| FileView {
                        name: file.name.clone(),
                        mime: file.mime.clone(),
                        size: file.size,
                    }));
                }
                _ => {}
            }
        }
        view
    }
}

#[cfg(test)]
mod tests {
    use yacs_core::{Image, Pairing};

    use super::*;
    use crate::test_support::relay;

    const S: &str = "0123456789abcdef";
    const T: &str = "fedcba9876543210";

    fn entry(id: &str, size: u64, items: Vec<ClipItem>) -> Entry {
        Entry {
            meta: ClipMeta {
                id: id.into(),
                created_at_ms: 1,
                expires_at_ms: 2,
                size,
                chunked: false,
            },
            clip: Clip {
                created_at_ms: 1,
                device_name: "MacBook".into(),
                items,
            },
        }
    }

    #[test]
    fn cache_evicts_oldest_first_but_keeps_the_newest() {
        let mut cache = ClipCache::new(100);
        cache.insert(S, entry("a", 40, vec![]));
        cache.insert(S, entry("b", 40, vec![]));
        cache.insert(T, entry("c", 40, vec![]));
        assert!(cache.get(S, "a").is_none());
        assert!(cache.get(S, "b").is_some() && cache.get(T, "c").is_some());

        cache.insert(S, entry("huge", 500, vec![]));
        assert!(cache.get(S, "huge").is_some());
        assert!(cache.get(S, "b").is_none() && cache.get(T, "c").is_none());
        assert_eq!(cache.bytes, 500);
    }

    #[test]
    fn cache_drops_what_the_relay_no_longer_lists() {
        let mut cache = ClipCache::new(1000);
        for id in ["a", "b", "c"] {
            cache.insert(S, entry(id, 10, vec![]));
        }
        cache.insert(T, entry("a", 10, vec![]));
        cache.retain_listed(S, &[entry("b", 10, vec![]).meta]);
        assert!(cache.get(S, "a").is_none() && cache.get(S, "c").is_none());
        assert!(cache.get(S, "b").is_some());
        // Another space's clip with the same id stays.
        assert!(cache.get(T, "a").is_some());
        assert_eq!(cache.bytes, 20);
        cache.clear_space(S);
        assert!(cache.get(S, "b").is_none());
        assert_eq!(cache.bytes, 10);
    }

    /// After a switch, clips of other spaces go, and a clip that arrives
    /// late for the old space doesn't show in the new one.
    #[test]
    fn cache_keeps_spaces_apart() {
        let mut cache = ClipCache::new(1000);
        cache.insert(S, entry("a", 10, vec![]));
        cache.insert(T, entry("b", 10, vec![]));
        cache.retain_space(Some(T));
        assert!(cache.get(S, "a").is_none());
        assert!(cache.get(T, "b").is_some());
        cache.insert(S, entry("late", 10, vec![]));
        assert!(cache.get(T, "late").is_none());
        cache.retain_space(None);
        assert_eq!(cache.bytes, 0);
    }

    #[test]
    fn view_caps_text_and_skips_huge_html() {
        let long = "é".repeat(PREVIEW_TEXT_CHARS + 5);
        let huge_html = "x".repeat(PREVIEW_HTML_BYTES + 1);
        let view = ClipView::from(&entry(
            "a",
            1,
            vec![
                ClipItem::Text(long),
                ClipItem::Html(huge_html),
                ClipItem::Rtf("{\\rtf1}".into()),
            ],
        ));
        assert_eq!(view.text.unwrap().chars().count(), PREVIEW_TEXT_CHARS);
        assert!(view.text_truncated);
        assert_eq!(view.html, None);
        // Still formatted text, for the list.
        assert!(view.has_html);
        assert!(view.rtf);
        assert_eq!(view.image, None);
        assert_eq!(view.device_name, "MacBook");
    }

    /// A kind of item newer than this build is skipped; the rest shows.
    #[test]
    fn view_skips_newer_kinds_of_item() {
        let view = ClipView::from(&entry(
            "a",
            1,
            vec![
                ClipItem::Ext(yacs_core::Ext {
                    kind: 1000,
                    data: vec![1, 2, 3],
                }),
                ClipItem::Text("hi".into()),
            ],
        ));
        assert_eq!(view.text.as_deref(), Some("hi"));
        assert!(view.files.is_empty() && view.image.is_none());
    }

    #[test]
    fn view_reads_image_dimensions() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(64, 48)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let data = png.into_inner();
        let len = data.len();
        let view = ClipView::from(&entry(
            "a",
            1,
            vec![ClipItem::Image(Image {
                mime: "image/png".into(),
                data,
            })],
        ));
        let image = view.image.unwrap();
        assert_eq!((image.width, image.height), (Some(64), Some(48)));
        assert_eq!(image.size, len);
        assert_eq!(view.text, None);
    }

    #[test]
    fn files_are_listed_and_image_files_previewed() {
        let file = |name: &str, mime: &str| {
            ClipItem::File(yacs_core::File {
                name: name.into(),
                mime: mime.into(),
                data: vec![1, 2, 3],
            })
        };
        let entry = entry(
            "a",
            1,
            vec![
                file("report.pdf", "application/pdf"),
                file("shot.png", "image/png"),
            ],
        );
        let view = ClipView::from(&entry);
        let names: Vec<_> = view.files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["report.pdf", "shot.png"]);
        assert_eq!(view.files[0].size, 3);
        assert_eq!(view.image, None);
        assert!(entry.has_files());
        assert_eq!(entry.image(), Some(&[1u8, 2, 3][..]));
    }

    #[test]
    fn chunked_clips_list_their_files_and_cost_little_cache() {
        let stream = yacs_core::Stream {
            salt: [0; 32],
            chunk_size: yacs_core::DEFAULT_CHUNK_SIZE,
            files: vec![yacs_core::StreamFile {
                name: "disk.iso".into(),
                mime: "application/octet-stream".into(),
                size: 5_000_000_000,
            }],
        };
        let mut chunked = entry("a", 5_000_000_100, vec![ClipItem::Stream(stream)]);
        chunked.meta.chunked = true;
        let view = ClipView::from(&chunked);
        assert_eq!(view.files[0].size, 5_000_000_000);
        assert!(chunked.has_files());
        assert_eq!(chunked.image(), None);

        let mut cache = ClipCache::new(1000);
        cache.insert(S, entry("small", 500, vec![]));
        cache.insert(S, chunked);
        assert!(cache.get(S, "small").is_some() && cache.get(S, "a").is_some());
    }

    #[tokio::test]
    async fn sends_then_loads_from_cache_or_relay() {
        let (url, _data) = relay(&[]).await;
        let client = Client::new(&url, None, Pairing::generate().unwrap()).unwrap();

        let cache = Mutex::new(ClipCache::new(CACHE_BYTES));
        let items = vec![ClipItem::Text("hi".into())];
        let reported = Arc::new(Mutex::new(Vec::new()));
        let progress = {
            let reported = reported.clone();
            Arc::new(move |done, total| reported.lock().unwrap().push((done, total)))
        };
        let sent = send(
            &client,
            &cache,
            S,
            "PC".into(),
            items.clone(),
            Duration::from_secs(60),
            Some(progress),
        )
        .await
        .unwrap();
        let reported = reported.lock().unwrap().clone();
        assert_eq!(reported.last(), Some(&(sent.meta.size, sent.meta.size)));
        assert_eq!(sent.clip.items, items);
        assert!(sent.meta.expires_at_ms - sent.meta.created_at_ms <= 60_000);

        // A fresh cache, as on another device: fetched and decrypted.
        let other = Mutex::new(ClipCache::new(CACHE_BYTES));
        let loaded = load(&client, &other, S, &sent.meta.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(loaded.clip.device_name, "PC");
        assert_eq!(loaded.meta, sent.meta);
        assert!(lock(&other).get(S, &sent.meta.id).is_some());

        client.delete(&sent.meta.id).await.unwrap();
        // Still cached here until the next listing drops it.
        assert!(
            load(&client, &cache, S, &sent.meta.id)
                .await
                .unwrap()
                .is_some()
        );
        let fresh = Mutex::new(ClipCache::new(CACHE_BYTES));
        assert!(
            load(&client, &fresh, S, &sent.meta.id)
                .await
                .unwrap()
                .is_none()
        );
    }
}
