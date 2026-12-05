//! What travels inside an [`Envelope`](crate::Envelope), after decryption.
//!
//! Serialized with postcard, which encodes enum variants by index. Never reorder
//! or remove variants or fields. Postcard can't skip a variant or field it
//! doesn't know, so new kinds of clip item travel as [`ClipItem::Ext`], which
//! older builds skip, instead of as new variants, which make them fail the
//! whole clip. Anything else new needs a new envelope version.

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::stream::Stream;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Payload {
    Clip(Clip),
}

/// One copy action: every format the source clipboard offered for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Clip {
    /// Unix time in milliseconds, set by the sending device. Supplied by the
    /// caller because `std::time` is unavailable on `wasm32-unknown-unknown`.
    pub created_at_ms: i64,
    pub device_name: String,
    pub items: Vec<ClipItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClipItem {
    Text(String),
    Html(String),
    Rtf(String),
    Image(Image),
    /// A copied file. One clip can carry several.
    File(File),
    /// Files too big for one envelope: their names and sizes, and how to
    /// decrypt their chunks, which the relay stores next to the clip. At
    /// most one per clip.
    Stream(Stream),
    /// A kind of item added after 0.7.2. Every build skips kinds it doesn't
    /// know, keeping the clip's other items. The last variant for good.
    Ext(Ext),
}

/// A clip item of a kind newer than [`ClipItem`]'s other variants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ext {
    /// Which kind; numbers are handed out in this file as kinds are added.
    pub kind: u32,
    /// The item, encoded as its kind says (postcard, for Rust types).
    #[serde(with = "serde_bytes")]
    pub data: Vec<u8>,
}

impl Ext {
    /// Empty folders of copied folders: their paths, named like a folder's
    /// files (`Photos/2024/empty`, see [`File`]), as a postcard `Vec<String>`.
    /// Paths come from another device: use [`safe_path`] on them.
    pub const EMPTY_FOLDERS: u32 = 1;
}

impl ClipItem {
    /// See [`Ext::EMPTY_FOLDERS`].
    pub fn empty_folders(paths: &[String]) -> Self {
        let data = postcard::to_allocvec(paths).expect("strings always serialize");
        Self::Ext(Ext {
            kind: Ext::EMPTY_FOLDERS,
            data,
        })
    }

    /// The paths of an [`Ext::EMPTY_FOLDERS`] item; `None` for other items
    /// and broken ones.
    pub fn empty_folder_paths(&self) -> Option<Vec<String>> {
        match self {
            Self::Ext(ext) if ext.kind == Ext::EMPTY_FOLDERS => {
                postcard::from_bytes(&ext.data).ok()
            }
            _ => None,
        }
    }
}

impl Clip {
    /// The paths of all its [`Ext::EMPTY_FOLDERS`] items.
    pub fn empty_folders(&self) -> Vec<String> {
        empty_folders(&self.items)
    }
}

/// See [`Clip::empty_folders`].
pub fn empty_folders(items: &[ClipItem]) -> Vec<String> {
    items
        .iter()
        .filter_map(ClipItem::empty_folder_paths)
        .flatten()
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Image {
    pub mime: String,
    #[serde(with = "serde_bytes")]
    pub data: Vec<u8>,
}

/// A file as the sender had it. `name` comes from another device: use
/// [`File::safe_name`] or [`File::safe_path`] before putting it on a
/// filesystem.
///
/// A file from a copied folder is named by its path in that folder,
/// separated by `/` and starting with the folder's own name:
/// `Photos/2024/beach.jpg`. Builds from before 0.8 save it as `beach.jpg`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct File {
    pub name: String,
    /// Guessed by the sender, `application/octet-stream` if unknown.
    pub mime: String,
    #[serde(with = "serde_bytes")]
    pub data: Vec<u8>,
}

/// Longest file name written to disk, in bytes; most filesystems allow 255.
const MAX_NAME_BYTES: usize = 200;

impl File {
    /// The name, made safe to create in a folder on any OS: no path parts,
    /// no characters Windows rejects, no reserved device names, not hidden,
    /// and short enough (keeping the extension).
    pub fn safe_name(&self) -> String {
        safe_file_name(&self.name)
    }

    /// The path in a copied folder, one safe name per part, ending with the
    /// file's; a single part for a file that wasn't in a folder.
    pub fn safe_path(&self) -> Vec<String> {
        safe_path(&self.name)
    }

    /// Whether browsers and the desktop can show it as a picture.
    pub fn is_image(&self) -> bool {
        is_image_mime(&self.mime)
    }
}

/// Deepest folder path kept; deeper parts are left out, the file's name stays.
const MAX_DEPTH: usize = 32;

/// See [`File::safe_name`].
pub(crate) fn safe_file_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    safe_part(base, false)
}

/// See [`File::safe_path`]. `..`, `.` and empty parts are dropped, so the
/// path never leaves the folder it's saved into. Only the first part can't
/// be hidden: inside a copied folder, `.gitignore` stays `.gitignore`.
pub fn safe_path(name: &str) -> Vec<String> {
    let mut parts: Vec<&str> = name
        .split(['/', '\\'])
        .filter(|p| !matches!(*p, "" | "." | ".."))
        .collect();
    if parts.len() > MAX_DEPTH {
        let last = parts.pop().expect("more than one part");
        parts.truncate(MAX_DEPTH - 1);
        parts.push(last);
    }
    if parts.is_empty() {
        return vec![safe_part("", false)];
    }
    parts
        .iter()
        .enumerate()
        .map(|(i, part)| safe_part(part, i > 0))
        .collect()
}

/// One file or folder name: no characters Windows rejects, no reserved
/// device names, hidden only if `hidden_ok`, and short enough.
fn safe_part(base: &str, hidden_ok: bool) -> String {
    let cleaned: String = base
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let start: &[char] = if hidden_ok { &[' '] } else { &['.', ' '] };
    let mut name = cleaned
        .trim_start_matches(start)
        .trim_end_matches(['.', ' '])
        .to_owned();
    if name.is_empty() || name.chars().all(|c| c == '.') {
        name = "file".into();
    }
    let stem = name.split('.').next().unwrap_or_default();
    const RESERVED: [&str; 4] = ["CON", "PRN", "AUX", "NUL"];
    let reserved = RESERVED.iter().any(|r| stem.eq_ignore_ascii_case(r))
        || (stem.len() == 4
            && (stem[..3].eq_ignore_ascii_case("COM") || stem[..3].eq_ignore_ascii_case("LPT"))
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        name.insert(0, '_');
    }
    if name.len() > MAX_NAME_BYTES {
        let ext = match name.rfind('.') {
            Some(dot) if name.len() - dot <= 16 => name[dot..].to_owned(),
            _ => String::new(),
        };
        let mut cut = MAX_NAME_BYTES - ext.len();
        while !name.is_char_boundary(cut) {
            cut -= 1;
        }
        name = format!("{}{ext}", &name[..cut]);
    }
    name
}

pub(crate) fn is_image_mime(mime: &str) -> bool {
    matches!(
        mime,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
    )
}

impl Payload {
    pub(crate) fn to_bytes(&self) -> Vec<u8> {
        postcard::to_allocvec(self).expect("payload types always serialize")
    }

    pub(crate) fn from_bytes(bytes: &[u8]) -> Result<Self> {
        match postcard::take_from_bytes(bytes) {
            Ok((payload, [])) => Ok(payload),
            _ => Err(Error::Malformed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Payload {
        Payload::Clip(Clip {
            created_at_ms: 1_758_600_000_000,
            device_name: "MacBook".into(),
            items: vec![
                ClipItem::Text("hello".into()),
                ClipItem::Html("<b>hello</b>".into()),
                ClipItem::Image(Image {
                    mime: "image/png".into(),
                    data: vec![0x89, b'P', b'N', b'G'],
                }),
                ClipItem::File(File {
                    name: "report.pdf".into(),
                    mime: "application/pdf".into(),
                    data: b"%PDF-1.7".to_vec(),
                }),
                ClipItem::Stream(Stream {
                    salt: [9; 32],
                    chunk_size: crate::DEFAULT_CHUNK_SIZE,
                    files: vec![crate::StreamFile {
                        name: "disk.iso".into(),
                        mime: "application/x-iso9660-image".into(),
                        size: 5_000_000_000,
                    }],
                }),
            ],
        })
    }

    #[test]
    fn round_trips() {
        let payload = sample();
        assert_eq!(Payload::from_bytes(&payload.to_bytes()), Ok(payload));
    }

    #[test]
    fn rejects_trailing_bytes() {
        let mut bytes = sample().to_bytes();
        bytes.push(0);
        assert_eq!(Payload::from_bytes(&bytes), Err(Error::Malformed));
    }

    /// Clips from before `File` existed must still decode the same.
    #[test]
    fn earlier_variants_keep_their_encoding() {
        let text = Payload::Clip(Clip {
            created_at_ms: 1,
            device_name: "a".into(),
            items: vec![ClipItem::Text("x".into())],
        });
        assert_eq!(text.to_bytes(), [0, 2, 1, b'a', 1, 0, 1, b'x']);
    }

    /// The salt is a byte string (no per-byte varints), and the variant comes after `File`.
    #[test]
    fn stream_encoding() {
        let item = ClipItem::Stream(Stream {
            salt: [0xff; 32],
            chunk_size: 1,
            files: vec![],
        });
        let bytes = postcard::to_allocvec(&item).unwrap();
        assert_eq!(bytes[0], 5);
        assert_eq!(bytes[1], 32);
        assert_eq!(bytes.len(), 1 + 1 + 32 + 1 + 1);
    }

    #[test]
    fn safe_names() {
        let name = |n: &str| {
            File {
                name: n.into(),
                mime: String::new(),
                data: vec![],
            }
            .safe_name()
        };
        assert_eq!(name("report.pdf"), "report.pdf");
        assert_eq!(name("Präsentation (final).key"), "Präsentation (final).key");
        assert_eq!(name("../../etc/passwd"), "passwd");
        assert_eq!(name("C:\\Users\\x\\evil.exe"), "evil.exe");
        assert_eq!(name("a:b*c?.txt"), "a_b_c_.txt");
        assert_eq!(name(".bashrc"), "bashrc");
        assert_eq!(name("notes. "), "notes");
        assert_eq!(name(".."), "file");
        assert_eq!(name(""), "file");
        assert_eq!(name("tab\there"), "tab_here");
        assert_eq!(name("con.txt"), "_con.txt");
        assert_eq!(name("COM1"), "_COM1");
        assert_eq!(name("console.log"), "console.log");
        let long = name(&format!("{}.tar.gz", "ü".repeat(300)));
        assert!(
            long.len() <= MAX_NAME_BYTES && long.ends_with(".gz"),
            "{long}"
        );
    }

    #[test]
    fn empty_folders_travel_as_an_ext_item() {
        let paths = ["Photos/empty".to_owned(), "Other".to_owned()];
        let item = ClipItem::empty_folders(&paths);
        // The encoding other implementations (the web app) decode.
        let ClipItem::Ext(ext) = &item else { panic!() };
        assert_eq!(ext.kind, 1);
        assert_eq!(&ext.data[..2], [2, 12]);
        let clip = Clip {
            created_at_ms: 0,
            device_name: String::new(),
            items: vec![
                item,
                ClipItem::Ext(Ext {
                    kind: Ext::EMPTY_FOLDERS,
                    data: vec![9],
                }),
            ],
        };
        let payload = Payload::Clip(clip.clone());
        assert_eq!(Payload::from_bytes(&payload.to_bytes()), Ok(payload));
        assert_eq!(clip.empty_folders(), paths);
    }

    #[test]
    fn safe_paths() {
        assert_eq!(safe_path("report.pdf"), ["report.pdf"]);
        assert_eq!(
            safe_path("Photos/2024/beach.jpg"),
            ["Photos", "2024", "beach.jpg"]
        );
        assert_eq!(safe_path("../../etc/passwd"), ["etc", "passwd"]);
        assert_eq!(safe_path("/abs/./x"), ["abs", "x"]);
        assert_eq!(safe_path("C:\\Users\\x.txt"), ["C_", "Users", "x.txt"]);
        assert_eq!(safe_path(".git/config"), ["git", "config"]);
        assert_eq!(safe_path("repo/.git/config"), ["repo", ".git", "config"]);
        assert_eq!(safe_path("repo/.gitignore"), ["repo", ".gitignore"]);
        assert_eq!(safe_path("a/.../b"), ["a", "file", "b"]);
        assert_eq!(safe_path("a/con/b "), ["a", "_con", "b"]);
        assert_eq!(safe_path(""), ["file"]);
        assert_eq!(safe_path("../.."), ["file"]);
        let deep = format!("{}f.txt", "d/".repeat(100));
        let parts = safe_path(&deep);
        assert_eq!(parts.len(), MAX_DEPTH);
        assert_eq!(parts.last().unwrap(), "f.txt");
    }

    #[test]
    fn rejects_unknown_variant() {
        assert_eq!(Payload::from_bytes(&[42]), Err(Error::Malformed));
    }
}
