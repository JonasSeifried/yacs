//! Clips fetched before they're asked for, so Spotlight's previews and ↵
//! are instant: newest first, each up to `CLIP_BYTES`, until `TOTAL_BYTES`.
//! Clips in the clip itself are just loaded (Spotlight asks for them, see
//! `Listed::eager`); big files (chunks) are downloaded quietly, one at a
//! time, into the app's cache folder, and ↵ copies them into Downloads (a
//! clone on APFS, so no time and no space) instead of downloading them.
//! Big transfers the user started go first; ↵ on a clip still being fetched
//! takes that fetch over as its download (`claim`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tauri::{AppHandle, Manager};
use tokio::sync::{Notify, watch};
use yacs_client::stream_of;
use yacs_core::api::ClipMeta;

use crate::clips;
use crate::state::{AppState, SpaceClient};
use crate::transfers::{FolderSink, Saved, Transfers};

/// Bigger clips are fetched when asked for.
pub const CLIP_BYTES: u64 = 100 * 1000 * 1000;
/// All clips fetched ahead for a space together: ten clips of 100 MB
/// shouldn't all come down because Spotlight opened.
pub const TOTAL_BYTES: u64 = 300 * 1000 * 1000;
/// How often a waiting prefetch looks whether the user's transfer is done.
const WAIT_FOR_TRANSFER: Duration = Duration::from_secs(2);

/// The clips to fetch ahead of `listed` (newest first): each up to
/// `CLIP_BYTES`, while they fit in `TOTAL_BYTES`; a clip that doesn't fit is
/// skipped for older, smaller ones.
pub fn plan(listed: &[ClipMeta]) -> Vec<&ClipMeta> {
    let mut left = TOTAL_BYTES;
    listed
        .iter()
        .filter(|meta| {
            let fits = meta.size <= CLIP_BYTES && meta.size <= left;
            if fits {
                left -= meta.size;
            }
            fits
        })
        .collect()
}

type Key = (String, String);

enum Prefetch {
    Running(Arc<Job>),
    /// In the cache folder.
    Ready(Saved),
}

/// A clip being fetched ahead.
pub struct Job {
    cancelled: AtomicBool,
    notify: Notify,
    /// ↵ waits for it: it goes on even while a transfer runs (it is that
    /// transfer), and stays when it's no longer planned.
    claimed: AtomicBool,
    /// Plaintext bytes in so far.
    done: AtomicU64,
    /// Set once it ended, whichever way; `Ready` in the entries if it worked.
    finished: watch::Sender<bool>,
}

impl Default for Job {
    fn default() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            notify: Notify::new(),
            claimed: AtomicBool::new(false),
            done: AtomicU64::new(0),
            finished: watch::Sender::new(false),
        }
    }
}

impl Job {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
        self.notify.notify_one();
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    fn is_claimed(&self) -> bool {
        self.claimed.load(Ordering::Relaxed)
    }

    /// Plaintext bytes in so far.
    pub fn done(&self) -> u64 {
        self.done.load(Ordering::Relaxed)
    }

    /// Resolves once it ended, whichever way.
    pub async fn finished(&self) {
        let _ = self.finished.subscribe().wait_for(|done| *done).await;
    }
}

#[derive(Default)]
pub struct Prefetches {
    entries: Mutex<HashMap<Key, Prefetch>>,
    /// One download at a time.
    turn: tokio::sync::Mutex<()>,
    /// Clips this computer sent: their files are here already.
    sent: Mutex<HashSet<Key>>,
    /// Clips being copied out of the cache: their folder stays meanwhile.
    copying: Mutex<HashSet<Key>>,
}

impl Prefetches {
    fn entries(&self) -> std::sync::MutexGuard<'_, HashMap<Key, Prefetch>> {
        self.entries.lock().expect("prefetch lock poisoned")
    }
}

/// Where a clip's big files are fetched to: `{cache}/prefetch/{space}/{id}`.
fn dir_of(app: &AppHandle, space: &str, id: &str) -> Option<PathBuf> {
    Some(root(app)?.join(space).join(id))
}

fn root(app: &AppHandle) -> Option<PathBuf> {
    app.path().app_cache_dir().ok().map(|d| d.join("prefetch"))
}

/// What an earlier run fetched: its state is gone, so its files go too.
/// Before anything is fetched, so it never removes a new fetch's files.
pub fn clear(app: &AppHandle) {
    if let Some(root) = root(app) {
        let _ = std::fs::remove_dir_all(root);
    }
}

/// This computer sent clip `id`: never fetch it ahead.
pub fn sent(app: &AppHandle, space: &str, id: &str) {
    app.state::<Prefetches>()
        .sent
        .lock()
        .expect("prefetch lock poisoned")
        .insert((space.to_owned(), id.to_owned()));
}

/// A transfer of the user's starts: fetches running ahead stop, so it gets
/// the connection to itself. The next listing starts them again.
pub fn pause(app: &AppHandle) {
    let prefetches = app.state::<Prefetches>();
    let mut gone = Vec::new();
    prefetches.entries().retain(|key, prefetch| match prefetch {
        // The transfer that's starting may be this one, claimed.
        Prefetch::Running(job) if !job.is_claimed() => {
            job.cancel();
            gone.push(key.clone());
            false
        }
        _ => true,
    });
    for (space, id) in gone {
        let app = app.clone();
        tauri::async_runtime::spawn(async move { forget(&app, &space, &id).await });
    }
}

/// `client`'s space was just listed: fetch the big files of the `planned`
/// clips, and drop what's no longer planned (or listed). Clips whose
/// files were downloaded already aren't fetched again.
pub fn schedule(app: &AppHandle, client: &SpaceClient, planned: &[&ClipMeta]) {
    let state = app.state::<AppState>();
    let prefetches = app.state::<Prefetches>();
    let space = &client.space;
    let mut gone = Vec::new();
    let mut start = Vec::new();
    {
        let mut entries = prefetches.entries();
        entries.retain(|(s, id), prefetch| {
            // Another space's clips stay while this computer is in it.
            let claimed = matches!(prefetch, Prefetch::Running(job) if job.is_claimed());
            let keep = claimed
                || if s == space {
                    planned.iter().any(|m| &m.id == id)
                } else {
                    state.client_in(s).is_some()
                };
            if !keep {
                if let Prefetch::Running(job) = prefetch {
                    job.cancel();
                }
                gone.push((s.clone(), id.clone()));
            }
            keep
        });
        let downloaded = state.downloaded.lock().expect("lock poisoned");
        let sent = prefetches.sent.lock().expect("prefetch lock poisoned");
        for meta in planned.iter().filter(|m| m.chunked) {
            let key = (space.clone(), meta.id.clone());
            if entries.contains_key(&key) || downloaded.contains_key(&key) || sent.contains(&key) {
                continue;
            }
            let job = Arc::new(Job::default());
            entries.insert(key, Prefetch::Running(job.clone()));
            start.push((meta.id.clone(), job));
        }
    }
    for (s, id) in gone {
        let app = app.clone();
        tauri::async_runtime::spawn(async move { forget(&app, &s, &id).await });
    }
    for (id, job) in start {
        let (app, client) = (app.clone(), client.clone());
        tauri::async_runtime::spawn(async move {
            let result = fetch(&app, &client, &id, &job).await;
            let kept = {
                let prefetches = app.state::<Prefetches>();
                let mut entries = prefetches.entries();
                let key = (client.space.clone(), id.clone());
                let ours =
                    matches!(entries.get(&key), Some(Prefetch::Running(j)) if Arc::ptr_eq(j, &job));
                match result {
                    Ok(saved) if ours && !job.is_cancelled() => {
                        entries.insert(key, Prefetch::Ready(saved));
                        true
                    }
                    result => {
                        if let Err(e) = result {
                            tracing::info!(%e, "prefetch stopped");
                        }
                        if ours {
                            entries.remove(&key);
                        }
                        false
                    }
                }
            };
            // Before `forget`, which waits for the turn: a claimed transfer
            // waiting for this mustn't wait on another fetch too.
            job.finished.send_replace(true);
            if !kept {
                forget(&app, &client.space, &id).await;
            }
        });
    }
}

/// Removes clip `id`'s cache folder, unless it's being fetched again: with
/// the turn held, so no fetch is writing there meanwhile.
async fn forget(app: &AppHandle, space: &str, id: &str) {
    let prefetches = app.state::<Prefetches>();
    let _turn = prefetches.turn.lock().await;
    let key = (space.to_owned(), id.to_owned());
    if prefetches.entries().contains_key(&key)
        || prefetches
            .copying
            .lock()
            .expect("prefetch lock poisoned")
            .contains(&key)
    {
        return;
    }
    if let Some(dir) = dir_of(app, space, id) {
        // Quick enough to do here: the turn must be held until it's gone.
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Downloads clip `id`'s big files into its cache folder, when it's its turn
/// and no transfer of the user's is running.
async fn fetch(
    app: &AppHandle,
    client: &SpaceClient,
    id: &str,
    job: &Job,
) -> Result<Saved, String> {
    let prefetches = app.state::<Prefetches>();
    // Waits for the user's transfer without holding the turn, which the
    // transfer may need (a claimed fetch queued behind this one).
    while app.state::<Transfers>().current().is_some() && !job.is_cancelled() && !job.is_claimed() {
        tokio::select! {
            () = tokio::time::sleep(WAIT_FOR_TRANSFER) => {}
            () = job.notify.notified() => job.notify.notify_one(), // seen below
        }
    }
    let _turn = prefetches.turn.lock().await;
    if job.is_cancelled() {
        return Err("cancelled".into());
    }
    let state = app.state::<AppState>();
    let key = (client.space.clone(), id.to_owned());
    // Downloaded by ↵ while this waited (not claimed: that waits for this).
    if state
        .downloaded
        .lock()
        .expect("lock poisoned")
        .contains_key(&key)
    {
        return Err("downloaded already".into());
    }
    // Sent from here while this waited: listed before the upload returned.
    if prefetches
        .sent
        .lock()
        .expect("prefetch lock poisoned")
        .contains(&key)
    {
        return Err("sent from here".into());
    }
    let entry = clips::load(&client.client, &state.clips, &client.space, id)
        .await?
        .ok_or("this clip expired or was deleted")?;
    let stream = stream_of(&entry.clip)
        .ok_or("this clip has no big files")?
        .clone();
    let dir = dir_of(app, &client.space, id).ok_or("no cache folder")?;
    let _ = std::fs::remove_dir_all(&dir);
    let mut sink = FolderSink::new(&dir, &stream.files)?;
    let progress = |done, _| job.done.store(done, Ordering::Relaxed);
    let fetched = tokio::select! {
        fetched = client.client.fetch_stream(id, &stream, &mut sink, &progress) => fetched.map_err(|e| e.to_string()),
        () = job.notify.notified() => Err("cancelled".into()),
    };
    if let Err(e) = fetched {
        sink.discard();
        return Err(e);
    }
    sink.finish(&entry.clip.empty_folders())
}

/// ↵ on clip `id` while it's being fetched ahead: the fetch is the clip's
/// download now, and goes on whatever else starts. None if it isn't
/// running.
pub fn claim(app: &AppHandle, space: &str, id: &str) -> Option<Arc<Job>> {
    let prefetches = app.state::<Prefetches>();
    let entries = prefetches.entries();
    match entries.get(&(space.to_owned(), id.to_owned()))? {
        Prefetch::Running(job) if !job.is_cancelled() => {
            job.claimed.store(true, Ordering::Relaxed);
            Some(job.clone())
        }
        _ => None,
    }
}

/// The transfer that claimed clip `id` couldn't start: it's an ordinary
/// fetch ahead again.
pub fn unclaim(job: &Job) {
    job.claimed.store(false, Ordering::Relaxed);
}

/// Clip `id`'s big files, copied from the cache into `dest` under free
/// names, if they were fetched ahead and are all still there. None also if
/// copying failed: the clip is downloaded as usual then.
pub async fn take(app: &AppHandle, space: &str, id: &str, dest: &Path) -> Option<Saved> {
    let prefetches = app.state::<Prefetches>();
    let key = (space.to_owned(), id.to_owned());
    let copying = || prefetches.copying.lock().expect("prefetch lock poisoned");
    let saved = {
        let entries = prefetches.entries();
        let Prefetch::Ready(saved) = entries.get(&key)? else {
            return None;
        };
        // With the entries held: `forget` can't remove the folder now.
        copying().insert(key.clone());
        saved.clone()
    };
    let dest = dest.to_owned();
    let copied = match saved.files.iter().all(|f| f.exists()) {
        true => tauri::async_runtime::spawn_blocking(move || copy_into(&saved, &dest))
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r.map_err(|e| e.to_string())),
        false => Err("files gone from the cache".into()),
    };
    copying().remove(&key);
    copied
        .inspect_err(|e| tracing::info!(%e, "can't copy a clip fetched ahead"))
        .ok()
}

/// Copies what `saved` holds into `dest`: each loose file and folder under a
/// free name there. Where each file went, in the same order.
pub fn copy_into(saved: &Saved, dest: &Path) -> std::io::Result<Saved> {
    std::fs::create_dir_all(dest)?;
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    if let Err(e) = copy_tops(saved, dest, &mut moved) {
        // No half of it left in Downloads.
        for (_, to) in &moved {
            let _ = std::fs::remove_dir_all(to).or_else(|_| std::fs::remove_file(to));
        }
        return Err(e);
    }
    let files = saved
        .files
        .iter()
        .map(|file| {
            moved
                .iter()
                .find_map(|(from, to)| file.strip_prefix(from).ok().map(|rel| to.join(rel)))
                .unwrap_or_else(|| file.clone())
        })
        .map(|path| path.components().collect::<PathBuf>())
        .collect();
    Ok(Saved {
        files,
        tops: moved.into_iter().map(|(_, to)| to).collect(),
    })
}

/// Each of `saved`'s tops into `dest`, noted in `moved` before it's copied,
/// so a failed copy can be cleaned up.
fn copy_tops(
    saved: &Saved,
    dest: &Path,
    moved: &mut Vec<(PathBuf, PathBuf)>,
) -> std::io::Result<()> {
    for top in &saved.tops {
        let name = top
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if top.is_dir() {
            let to = crate::clipboard::free_folder(dest, &name);
            moved.push((top.clone(), to.clone()));
            copy_dir(top, &to)?;
        } else {
            let to = crate::clipboard::free_path(dest, &name);
            moved.push((top.clone(), to.clone()));
            // A clone on APFS: instant, and no space until either changes.
            std::fs::copy(top, &to)?;
        }
    }
    Ok(())
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1000 * 1000;

    fn meta(id: &str, size: u64) -> ClipMeta {
        ClipMeta {
            id: id.into(),
            created_at_ms: 0,
            expires_at_ms: 1,
            size,
            chunked: size > 8 * MB,
        }
    }

    fn ids(planned: Vec<&ClipMeta>) -> Vec<&str> {
        planned.into_iter().map(|m| m.id.as_str()).collect()
    }

    #[test]
    fn plans_newest_first_within_both_limits() {
        let listed = [
            meta("a", 2 * MB),
            meta("b", 150 * MB),
            meta("c", 90 * MB),
            meta("d", 5 * MB),
        ];
        assert_eq!(ids(plan(&listed)), ["a", "c", "d"]);

        // Ten clips of 100 MB: the newest three, not a gigabyte.
        let big: Vec<ClipMeta> = (0..10).map(|i| meta(&i.to_string(), 100 * MB)).collect();
        assert_eq!(ids(plan(&big)), ["0", "1", "2"]);

        // A clip that doesn't fit what's left is skipped for smaller, older ones.
        let listed = [
            meta("a", 100 * MB),
            meta("b", 100 * MB),
            meta("c", 95 * MB),
            meta("d", 10 * MB),
            meta("e", MB),
        ];
        assert_eq!(ids(plan(&listed)), ["a", "b", "c", "e"]);
    }

    #[test]
    fn copies_files_and_folders_under_free_names() {
        let cache = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        let photos = cache.path().join("Photos");
        std::fs::create_dir_all(photos.join("2024")).unwrap();
        std::fs::write(photos.join("2024/a.jpg"), "a").unwrap();
        std::fs::write(cache.path().join("x.txt"), "x").unwrap();
        std::fs::write(dest.path().join("x.txt"), "taken").unwrap();
        let saved = Saved {
            files: vec![photos.join("2024/a.jpg"), cache.path().join("x.txt")],
            tops: vec![photos.clone(), cache.path().join("x.txt")],
        };

        let copied = copy_into(&saved, dest.path()).unwrap();
        let x = dest.path().join("x (1).txt");
        assert_eq!(
            copied.files,
            [dest.path().join("Photos/2024/a.jpg"), x.clone()]
        );
        assert_eq!(copied.tops, [dest.path().join("Photos"), x.clone()]);
        assert_eq!(std::fs::read(&copied.files[0]).unwrap(), b"a");
        assert_eq!(std::fs::read(&x).unwrap(), b"x");
        // The cache keeps its copy.
        assert!(photos.join("2024/a.jpg").exists());
    }

    #[test]
    fn a_failed_copy_leaves_nothing_behind() {
        let cache = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        std::fs::write(cache.path().join("a.txt"), "a").unwrap();
        let saved = Saved {
            files: vec![cache.path().join("a.txt"), cache.path().join("gone.txt")],
            tops: vec![cache.path().join("a.txt"), cache.path().join("gone.txt")],
        };
        assert!(copy_into(&saved, dest.path()).is_err());
        assert_eq!(std::fs::read_dir(dest.path()).unwrap().count(), 0);
    }
}
