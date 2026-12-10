//! Drops ("Send as link"): a clip for someone without YACS, in a throwaway
//! channel of its own that the relay serves a few times, read-only.
//!
//! ```text
//! secret (32 random bytes, only in the link: https://relay/#drop=v1.<secret>)
//! secret ── Pairing::from_root ── the drop's channel id and key
//! ```
//!
//! The drop is an ordinary channel with an ordinary key, so its clip is
//! sealed like any other ([`crate::Envelope`], [`crate::Stream`]): bound to
//! the drop's channel id, it can't be replayed into the sender's space.
//!
//! The sender's space can keep a [`DropNote`] with each drop it made, sealed
//! under its own key, so its other devices can list, copy and stop the
//! space's open links. The sender can also leave a [`DropPreview`] with the
//! drop, sealed under the drop's key: what kind of thing it is and how big,
//! so whoever has the link learns that before downloading anything.

use core::fmt;
use core::str::FromStr;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use zeroize::Zeroize;

use crate::error::{Error, Result};
use crate::pairing::{ChannelId, Pairing};
use crate::{Clip, ClipItem, sealed};

/// In the link, before the secret.
const SECRET_PREFIX: &str = "v1.";
pub const HKDF_INFO_DROP_NOTE: &[u8] = b"yacs/v1/drop-note";
/// Bound into every sealed note, with the drop's channel id.
const NOTE_AAD_PREFIX: &[u8] = b"yacs/v1/drop-note";
/// Longest sealed note the relay keeps, base64url included: room for a
/// note padded to [`NOTE_MAX_PADDED`] (1,762 characters sealed), so a long
/// relay URL fits.
pub const MAX_DROP_NOTE: usize = 2048;
/// A note's label is cut to this many bytes, at a character boundary.
pub const MAX_NOTE_LABEL: usize = 200;
/// A note's plaintext is padded to this many bytes, or to twice that for a
/// long relay URL, so its sealed size says nothing about the label.
const NOTE_PADDED: usize = 640;
/// The most a note's plaintext is padded to: a longer label is cut further,
/// and a link longer than that on its own (a relay URL of about 1,200
/// characters) makes no note ([`Error::LinkTooLong`]).
const NOTE_MAX_PADDED: usize = 2 * NOTE_PADDED;
pub const HKDF_INFO_DROP_PREVIEW: &[u8] = b"yacs/v1/drop-preview";
const PREVIEW_AAD_PREFIX: &[u8] = b"yacs/v1/drop-preview";
/// Longest sealed preview the relay keeps, base64url included.
pub const MAX_DROP_PREVIEW: usize = 256;
/// A preview's sender name is cut to this many bytes.
pub const MAX_PREVIEW_FROM: usize = 64;
/// Every preview's plaintext is padded to this size.
const PREVIEW_PADDED: usize = 128;

/// What a link carries. Anyone who has it can download the drop, as often
/// as the sender allowed.
#[derive(Clone, PartialEq, Eq)]
pub struct DropSecret([u8; 32]);

impl DropSecret {
    pub fn generate() -> Result<Self> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|_| Error::Rng)?;
        Ok(Self(bytes))
    }

    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The drop's channel id and key.
    pub fn pairing(&self) -> Pairing {
        Pairing::from_root(&self.0)
    }
}

impl Drop for DropSecret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl fmt::Debug for DropSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DropSecret(<redacted>)")
    }
}

/// `v1.<secret>`, base64url: the part of the link after `#drop=`.
impl fmt::Display for DropSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{SECRET_PREFIX}{}", URL_SAFE_NO_PAD.encode(self.0))
    }
}

impl FromStr for DropSecret {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        let encoded = s.strip_prefix(SECRET_PREFIX).ok_or(Error::InvalidDrop)?;
        let mut bytes = URL_SAFE_NO_PAD
            .decode(encoded)
            .map_err(|_| Error::InvalidDrop)?;
        let secret = <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| Error::InvalidDrop);
        bytes.zeroize();
        Ok(Self(secret?))
    }
}

/// What the sender's space remembers of a drop, readable by its members
/// only: the link (so another device can copy it again) and a label (a file
/// name, say) to tell the links apart. The relay keeps it sealed next to the
/// drop and hands it back in the space's list of drops.
///
/// Fields are only appended, like [`DropPreview`]'s.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropNote {
    pub link: String,
    pub label: String,
    /// What it holds, in bytes before it's sealed, like
    /// [`DropPreview::bytes`]: the relay only knows the sealed size. `None`
    /// when unknown, as in notes from before it.
    pub size: Option<u64>,
}

impl DropNote {
    /// Sealed under the space's key, bound to the drop's channel, as
    /// base64url for the relay's JSON.
    /// The label is cut to [`MAX_NOTE_LABEL`] bytes first (and further if
    /// the link is very long), and the note padded, so a long name can't
    /// make it too big and the relay can't tell how long the name is.
    pub fn seal(&self, space: &Pairing, drop: &ChannelId) -> Result<String> {
        let mut max_label = MAX_NOTE_LABEL;
        let mut plaintext = loop {
            let note = Self {
                link: self.link.clone(),
                label: truncate(&self.label, max_label).to_owned(),
                size: self.size,
            };
            let plaintext = postcard::to_allocvec(&note).map_err(|_| Error::Malformed)?;
            if plaintext.len() <= NOTE_MAX_PADDED {
                break plaintext;
            }
            if note.label.is_empty() {
                return Err(Error::LinkTooLong);
            }
            max_label = note
                .label
                .len()
                .saturating_sub(plaintext.len() - NOTE_MAX_PADDED);
        };
        pad(&mut plaintext, NOTE_PADDED);
        let sealed = sealed::seal(&note_key(space), &note_aad(drop), &plaintext);
        plaintext.zeroize();
        Ok(URL_SAFE_NO_PAD.encode(sealed?))
    }

    pub fn open(sealed: &str, space: &Pairing, drop: &ChannelId) -> Result<Self> {
        let sealed = URL_SAFE_NO_PAD
            .decode(sealed)
            .map_err(|_| Error::Malformed)?;
        let mut plaintext = sealed::open(&note_key(space), &note_aad(drop), &sealed)?;
        // The padding (none in notes from before it) follows the note; the
        // oldest notes end after the label.
        let note = postcard::take_from_bytes(&plaintext)
            .map(|(note, _)| note)
            .or_else(|_| {
                postcard::take_from_bytes::<(String, String)>(&plaintext).map(
                    |((link, label), _)| Self {
                        link,
                        label,
                        size: None,
                    },
                )
            })
            .map_err(|_| Error::Malformed);
        plaintext.zeroize();
        note
    }
}

impl Drop for DropNote {
    fn drop(&mut self) {
        self.link.zeroize();
    }
}

impl fmt::Debug for DropNote {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DropNote")
            .field("label", &self.label)
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

/// What a link holds, in a few words, for whoever opens it to see before
/// downloading anything: sealed under the drop's own key (so only those
/// with the link can read it), padded to one size, and handed out by the
/// relay for free. All of it is the sender's say: `from` is whatever name
/// they chose to give.
///
/// Its fields can only ever be appended, never removed, reordered or
/// changed: it's postcard (no field names) padded with zeros, and
/// [`open`](Self::open) reads what it knows and ignores the rest
/// (`take_from_bytes`), so an older reader skips a newer field. A new
/// field must also read zero bytes as its "not given" (an `Option`, a
/// number), since that's what an older sender's padding gives a newer
/// reader. The same goes for [`DropNote`] and [`PreviewKind`] (new
/// variants only at the end; an older reader fails on one it doesn't know).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropPreview {
    pub kind: PreviewKind,
    /// The content's size: the text's bytes, or the files' together.
    pub bytes: u64,
    /// For text, how many characters it has.
    pub chars: u64,
    /// For files, how many.
    pub files: u32,
    /// The sender's name, if they give one; cut to [`MAX_PREVIEW_FROM`] bytes.
    pub from: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewKind {
    Text,
    Image,
    /// One file or several.
    Files,
    /// Anything else (a link with several kinds of things, say).
    Other,
}

impl DropPreview {
    /// What `clip` holds, as a preview: files (a lone image file is a
    /// image), else an image, else its text.
    pub fn of(clip: &Clip, from: Option<String>) -> Self {
        let mut preview = Self {
            kind: PreviewKind::Other,
            bytes: 0,
            chars: 0,
            files: 0,
            from: from.filter(|f| !f.trim().is_empty()),
        };
        let mut image_files = 0;
        for item in &clip.items {
            match item {
                ClipItem::File(file) => {
                    preview.files += 1;
                    preview.bytes += file.data.len() as u64;
                    image_files += u32::from(file.mime.starts_with("image/"));
                }
                ClipItem::Stream(stream) => {
                    for file in &stream.files {
                        preview.files += 1;
                        preview.bytes += file.size;
                        image_files += u32::from(file.mime.starts_with("image/"));
                    }
                }
                _ => {}
            }
        }
        if preview.files > 0 {
            preview.kind = match (preview.files, image_files) {
                (1, 1) => PreviewKind::Image,
                _ => PreviewKind::Files,
            };
            return preview;
        }
        let image = clip.items.iter().find_map(|item| match item {
            ClipItem::Image(image) => Some(image),
            _ => None,
        });
        let text = clip.items.iter().find_map(|item| match item {
            ClipItem::Text(text) => Some(text),
            _ => None,
        });
        if let Some(image) = image {
            preview.kind = PreviewKind::Image;
            preview.bytes = image.data.len() as u64;
        } else if let Some(text) = text {
            preview.kind = PreviewKind::Text;
            preview.bytes = text.len() as u64;
            preview.chars = text.chars().count() as u64;
        }
        preview
    }

    /// Its content's size, for the sender's [`DropNote`]; `None` when it
    /// doesn't say ([`PreviewKind::Other`]).
    pub fn size(&self) -> Option<u64> {
        (self.kind != PreviewKind::Other).then_some(self.bytes)
    }

    /// Sealed under the drop's key, bound to its channel, as base64url.
    pub fn seal(&self, drop: &Pairing) -> Result<String> {
        let preview = Self {
            from: self
                .from
                .as_deref()
                .map(|f| truncate(f, MAX_PREVIEW_FROM).to_owned()),
            ..self.clone()
        };
        let mut plaintext = postcard::to_allocvec(&preview).map_err(|_| Error::Malformed)?;
        pad(&mut plaintext, PREVIEW_PADDED);
        Ok(URL_SAFE_NO_PAD.encode(sealed::seal(
            &derived_key(drop, HKDF_INFO_DROP_PREVIEW),
            &aad(PREVIEW_AAD_PREFIX, &drop.channel_id),
            &plaintext,
        )?))
    }

    pub fn open(sealed: &str, drop: &Pairing) -> Result<Self> {
        let sealed = URL_SAFE_NO_PAD
            .decode(sealed)
            .map_err(|_| Error::Malformed)?;
        let plaintext = sealed::open(
            &derived_key(drop, HKDF_INFO_DROP_PREVIEW),
            &aad(PREVIEW_AAD_PREFIX, &drop.channel_id),
            &sealed,
        )?;
        postcard::take_from_bytes(&plaintext)
            .map(|(preview, _)| preview)
            .map_err(|_| Error::Malformed)
    }
}

/// `s` cut to at most `max` bytes, at a character boundary.
fn truncate(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Zeros up to `size`, or the next multiple of it.
fn pad(plaintext: &mut Vec<u8>, size: usize) {
    let padded = plaintext.len().div_ceil(size).max(1) * size;
    plaintext.resize(padded, 0);
}

fn note_key(space: &Pairing) -> [u8; 32] {
    derived_key(space, HKDF_INFO_DROP_NOTE)
}

fn derived_key(pairing: &Pairing, info: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    Hkdf::<Sha256>::new(None, pairing.key.as_bytes())
        .expand(info, &mut out)
        .expect("32 bytes is a valid HKDF-SHA256 output length");
    out
}

fn note_aad(drop: &ChannelId) -> Vec<u8> {
    aad(NOTE_AAD_PREFIX, drop)
}

fn aad(prefix: &[u8], drop: &ChannelId) -> Vec<u8> {
    [prefix, drop.as_bytes()].concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Envelope, File, Image, Payload};

    #[test]
    fn secret_round_trips_through_strings() {
        let secret = DropSecret::generate().unwrap();
        let s = secret.to_string();
        assert_eq!(s.len(), 3 + 43);
        assert_eq!(s.parse::<DropSecret>(), Ok(secret.clone()));
        for bad in ["", "v1.", "v2.AAAA", &s[3..], &format!("{s}A"), "v1.!!"] {
            assert_eq!(bad.parse::<DropSecret>(), Err(Error::InvalidDrop), "{bad}");
        }
        assert_eq!(format!("{secret:?}"), "DropSecret(<redacted>)");
    }

    #[test]
    fn a_drop_is_a_channel_of_its_own() {
        let secret = DropSecret::from_bytes([3; 32]);
        assert_eq!(secret.pairing(), Pairing::from_root(&[3; 32]));
        assert_ne!(
            secret.pairing().channel_id,
            DropSecret::from_bytes([4; 32]).pairing().channel_id
        );
    }

    /// A clip sealed for the drop doesn't open in the space that sent it,
    /// nor the other way round.
    #[test]
    fn clips_stay_in_their_channel() {
        let space = Pairing::from_root(&[1; 32]);
        let drop = DropSecret::from_bytes([2; 32]).pairing();
        let payload = Payload::Clip(Clip {
            created_at_ms: 1,
            device_name: String::new(),
            items: vec![ClipItem::Text("hi".into())],
        });
        let sealed = Envelope::seal(&drop, &payload).unwrap().to_bytes();
        let envelope = Envelope::from_bytes(&sealed).unwrap();
        assert_eq!(envelope.open(&drop).unwrap(), payload);
        let relabeled = Pairing {
            channel_id: space.channel_id,
            key: drop.key.clone(),
        };
        assert_eq!(envelope.open(&relabeled), Err(Error::Decrypt));
    }

    #[test]
    fn notes_open_in_their_space_for_their_drop_only() {
        let space = Pairing::from_root(&[1; 32]);
        let drop = DropSecret::from_bytes([2; 32]).pairing().channel_id;
        let note = DropNote {
            link: "https://relay/#drop=v1.secret".into(),
            label: "photos.zip".into(),
            size: Some(2_300_000),
        };
        let sealed = note.seal(&space, &drop).unwrap();
        assert!(sealed.len() < MAX_DROP_NOTE);
        assert_eq!(DropNote::open(&sealed, &space, &drop), Ok(note.clone()));
        assert_ne!(sealed, note.seal(&space, &drop).unwrap(), "fresh nonce");

        let other = DropSecret::from_bytes([3; 32]).pairing().channel_id;
        assert_eq!(DropNote::open(&sealed, &space, &other), Err(Error::Decrypt));
        let stranger = Pairing::from_root(&[9; 32]);
        assert_eq!(
            DropNote::open(&sealed, &stranger, &drop),
            Err(Error::Decrypt)
        );
        assert_eq!(DropNote::open("!", &space, &drop), Err(Error::Malformed));
        assert!(!format!("{note:?}").contains("secret"));
    }

    #[test]
    fn long_labels_are_cut_and_every_note_seals_to_one_size() {
        let space = Pairing::from_root(&[1; 32]);
        let drop = DropSecret::from_bytes([2; 32]).pairing().channel_id;
        let note = |label: &str| DropNote {
            link: format!("https://relay.example.com/#drop={}", "x".repeat(46)),
            label: label.into(),
            size: Some(u64::MAX),
        };
        let long = "ü".repeat(500);
        let sealed = note(&long).seal(&space, &drop).unwrap();
        assert!(sealed.len() <= MAX_DROP_NOTE);
        let opened = DropNote::open(&sealed, &space, &drop).unwrap();
        assert_eq!(opened.label, "ü".repeat(100));
        assert_eq!(note("a").seal(&space, &drop).unwrap().len(), sealed.len());
        assert_eq!(opened.size, Some(u64::MAX));
        // Notes from before the padding and the size still open, without one.
        let plain = postcard::to_allocvec(&("https://relay/#drop=x", "old")).unwrap();
        let old = sealed::seal(&note_key(&space), &note_aad(&drop), &plain).unwrap();
        let old = DropNote::open(&URL_SAFE_NO_PAD.encode(old), &space, &drop).unwrap();
        assert_eq!((old.label.as_str(), old.size), ("old", None));
        // Padded, from before the size: the padding reads as none.
        let mut plain = plain;
        pad(&mut plain, NOTE_PADDED);
        let old = sealed::seal(&note_key(&space), &note_aad(&drop), &plain).unwrap();
        let old = DropNote::open(&URL_SAFE_NO_PAD.encode(old), &space, &drop).unwrap();
        assert_eq!((old.label.as_str(), old.size), ("old", None));
    }

    #[test]
    fn long_relay_urls_still_make_notes_the_relay_keeps() {
        let space = Pairing::from_root(&[1; 32]);
        let drop = DropSecret::from_bytes([2; 32]).pairing().channel_id;
        let secret = DropSecret::from_bytes([3; 32]);
        let note = |url_len: usize| DropNote {
            link: format!("https://{}/#drop={secret}", "r".repeat(url_len)),
            label: "ü".repeat(500),
            size: Some(u64::MAX),
        };
        for url_len in [400, 700, 1000, 1150] {
            let sealed = note(url_len).seal(&space, &drop).unwrap();
            assert!(sealed.len() <= MAX_DROP_NOTE, "{url_len}: {}", sealed.len());
            let opened = DropNote::open(&sealed, &space, &drop).unwrap();
            assert_eq!(opened.link, note(url_len).link);
        }
        // Too long even without a label: refused, not too big for the relay.
        assert_eq!(
            note(1300).seal(&space, &drop).map(|_| ()),
            Err(Error::LinkTooLong)
        );
    }

    #[test]
    fn previews_open_with_the_link_only() {
        let drop = DropSecret::from_bytes([2; 32]).pairing();
        let preview = DropPreview {
            kind: PreviewKind::Text,
            bytes: 80,
            chars: 75,
            files: 0,
            from: Some("A".repeat(100)),
        };
        let sealed = preview.seal(&drop).unwrap();
        assert!(sealed.len() <= MAX_DROP_PREVIEW);
        let opened = DropPreview::open(&sealed, &drop).unwrap();
        assert_eq!(opened.from.as_deref(), Some("A".repeat(64).as_str()));
        assert_eq!(opened.chars, 75);
        let short = DropPreview {
            from: None,
            ..preview
        };
        assert_eq!(short.seal(&drop).unwrap().len(), sealed.len());

        let other = DropSecret::from_bytes([3; 32]).pairing();
        assert_eq!(DropPreview::open(&sealed, &other), Err(Error::Decrypt));
    }

    #[test]
    fn previews_say_what_a_clip_holds() {
        let clip = |items| Clip {
            created_at_ms: 1,
            device_name: String::new(),
            items,
        };
        let text = DropPreview::of(&clip(vec![ClipItem::Text("héllo".into())]), None);
        assert_eq!(
            (text.kind, text.chars, text.bytes),
            (PreviewKind::Text, 5, 6)
        );
        let image = Image {
            mime: "image/png".into(),
            data: vec![0; 10],
        };
        let shot = clip(vec![ClipItem::Image(image), ClipItem::Text("x".into())]);
        let shot = DropPreview::of(&shot, Some(" ".into()));
        assert_eq!(
            (shot.kind, shot.bytes, shot.from),
            (PreviewKind::Image, 10, None)
        );
        let file = |name: &str, mime: &str| {
            ClipItem::File(File {
                name: name.into(),
                mime: mime.into(),
                data: vec![0; 5],
            })
        };
        let photo = DropPreview::of(&clip(vec![file("a.jpg", "image/jpeg")]), None);
        assert_eq!(photo.kind, PreviewKind::Image);
        let files = clip(vec![
            file("a.jpg", "image/jpeg"),
            file("b.pdf", "application/pdf"),
        ]);
        let files = DropPreview::of(&files, Some("Alex".into()));
        assert_eq!(
            (files.kind, files.files, files.bytes),
            (PreviewKind::Files, 2, 10)
        );
        assert_eq!(files.from.as_deref(), Some("Alex"));
    }
}
