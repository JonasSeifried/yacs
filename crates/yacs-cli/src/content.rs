//! What `yacs send` sends: a file, an argument or stdin, as one clip item.
//! Receiving machines put text and images on the clipboard, and save files.

use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use yacs_core::{ClipItem, File, Image, StreamFile};

pub enum Content {
    /// Goes into the clip, with a short description for the "sent …" line.
    Inline(Vec<ClipItem>, String),
    /// Too big for that: sent in chunks, straight from disk, next to the
    /// other items (a folder's empty folders); described the same.
    Big(Vec<(PathBuf, StreamFile)>, Vec<ClipItem>, String),
}

/// Text and images are sent as such unless `as_file`, everything else as a
/// file. Files over `inline_limit` bytes are always [`Content::Big`] files.
pub fn from_file(path: &Path, as_file: bool, inline_limit: u64) -> Result<Content> {
    let not_found = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::NotFound => anyhow::anyhow!(
            "no such file: {}\n(to send text, use --text \"…\" or pipe it in)",
            path.display()
        ),
        _ => anyhow::Error::new(e).context(format!("reading {}", path.display())),
    };
    let metadata = std::fs::metadata(path).map_err(not_found)?;
    let name = match path
        .canonicalize()
        .ok()
        .as_deref()
        .unwrap_or(path)
        .file_name()
    {
        Some(name) => name.to_string_lossy().into_owned(),
        None => path.display().to_string(),
    };
    if metadata.is_dir() {
        return from_folder(path, &name, inline_limit);
    }
    if metadata.len() > inline_limit {
        let label = format!("{name} ({})", crate::human_size(metadata.len()));
        let file = StreamFile {
            mime: mime(path),
            name,
            size: metadata.len(),
        };
        return Ok(Content::Big(
            vec![(path.to_owned(), file)],
            Vec::new(),
            label,
        ));
    }
    let data = std::fs::read(path).map_err(not_found)?;
    let (item, label) = small_file(path, name, data, as_file);
    Ok(Content::Inline(vec![item], label))
}

/// A folder goes as its files, named by their paths in it (see
/// [`yacs_core::File`]), and its empty folders; they arrive as files, never
/// as text or images. Symbolic links aren't sent, which it says on stderr.
fn from_folder(path: &Path, name: &str, inline_limit: u64) -> Result<Content> {
    let folder = yacs_client::folder_files(path, name).map_err(anyhow::Error::msg)?;
    match folder.links {
        0 => {}
        1 => eprintln!("1 symbolic link isn't sent"),
        n => eprintln!("{n} symbolic links aren't sent"),
    }
    let files = folder.files;
    let extra: Vec<ClipItem> = match folder.empty.is_empty() {
        true => Vec::new(),
        false => vec![ClipItem::empty_folders(&folder.empty)],
    };
    let total: u64 = files.iter().map(|f| f.size).sum();
    let label = match files.len() {
        0 => format!("{name} (empty folder)"),
        1 => format!("{name} (1 file, {})", crate::human_size(total)),
        n => format!("{name} ({n} files, {})", crate::human_size(total)),
    };
    if total > inline_limit {
        let files = files
            .into_iter()
            .map(|f| {
                let mime = mime(&f.path);
                (
                    f.path,
                    StreamFile {
                        name: f.name,
                        mime,
                        size: f.size,
                    },
                )
            })
            .collect();
        return Ok(Content::Big(files, extra, label));
    }
    let mut items = files
        .into_iter()
        .map(|f| {
            let data = std::fs::read(&f.path).with_context(|| format!("reading {}", f.name))?;
            Ok(file(&f.path, f.name, data))
        })
        .collect::<Result<Vec<_>>>()?;
    items.extend(extra);
    Ok(Content::Inline(items, label))
}

fn small_file(path: &Path, name: String, data: Vec<u8>, as_file: bool) -> (ClipItem, String) {
    let label = format!("{name} ({})", crate::human_size(data.len() as u64));
    if as_file {
        return (file(path, name, data), label);
    }
    if let Some(mime) = image_type(&data) {
        let item = ClipItem::Image(Image {
            mime: mime.into(),
            data,
        });
        return (item, label);
    }
    let text = match String::from_utf8(data) {
        Ok(text) => text,
        Err(e) => return (file(path, name, e.into_bytes()), label),
    };
    let text = without_final_newline(text);
    let label = format!("{name} ({})", crate::human_size(text.len() as u64));
    (ClipItem::Text(text), label)
}

fn file(path: &Path, name: String, data: Vec<u8>) -> ClipItem {
    ClipItem::File(File {
        name,
        mime: mime(path),
        data,
    })
}

fn mime(path: &Path) -> String {
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    mime.essence_str().to_owned()
}

/// Fails without sending anything once more than `max` bytes come in,
/// which the relay wouldn't take as one clip.
pub fn from_stdin(max: u64) -> Result<(ClipItem, String)> {
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        bail!("nothing to send: pass a file, --text \"…\", or pipe something in");
    }
    let mut data = Vec::new();
    stdin
        .take(max.saturating_add(1))
        .read_to_end(&mut data)
        .context("reading stdin")?;
    if data.len() as u64 > max {
        bail!(
            "what's piped in is over {}, more than this relay takes in one clip; save it to a file and send that",
            crate::human_size(max)
        );
    }
    Ok(piped(data))
}

/// What came in on stdin has no name, so anything that isn't text or an
/// image arrives as [`STDIN_FILE`].
fn piped(data: Vec<u8>) -> (ClipItem, String) {
    let size = crate::human_size(data.len() as u64);
    if let Some(mime) = image_type(&data) {
        let item = ClipItem::Image(Image {
            mime: mime.into(),
            data,
        });
        return (item, format!("image ({size})"));
    }
    match String::from_utf8(data) {
        Ok(text) => {
            let text = without_final_newline(text);
            let label = format!("text ({})", crate::human_size(text.len() as u64));
            (ClipItem::Text(text), label)
        }
        Err(e) => {
            let item = ClipItem::File(File {
                name: STDIN_FILE.into(),
                mime: "application/octet-stream".into(),
                data: e.into_bytes(),
            });
            (item, format!("{STDIN_FILE} ({size})"))
        }
    }
}

/// The name piped bytes arrive under.
const STDIN_FILE: &str = "stdin.bin";

pub fn from_text(text: String) -> (ClipItem, String) {
    let label = format!("text ({})", crate::human_size(text.len() as u64));
    (ClipItem::Text(text), label)
}

/// Files and command output end in a newline that nobody means to paste (in
/// a terminal it would run the line), so drop one, like `$(…)` does.
fn without_final_newline(mut text: String) -> String {
    if text.ends_with('\n') {
        text.pop();
        if text.ends_with('\r') {
            text.pop();
        }
    }
    text
}

/// Recognized by content, not by file name.
fn image_type(data: &[u8]) -> Option<&'static str> {
    match data {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, rest @ ..] if rest.starts_with(b"WEBP") => {
            Some("image/webp")
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_one_final_newline() {
        assert_eq!(without_final_newline("key\n".into()), "key");
        assert_eq!(without_final_newline("key\r\n".into()), "key");
        assert_eq!(without_final_newline("a\n\n".into()), "a\n");
        assert_eq!(without_final_newline("key".into()), "key");
    }

    #[test]
    fn sends_text_images_and_everything_else_as_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str, data: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, data).unwrap();
            path
        };
        let inline = |path: &Path, as_file| match from_file(path, as_file, 100).unwrap() {
            Content::Inline(mut items, label) if items.len() == 1 => (items.remove(0), label),
            _ => panic!("not one inline item"),
        };
        let notes = path("notes.txt", b"hi\n");
        assert_eq!(inline(&notes, false).0, ClipItem::Text("hi".into()));
        let png = path("shot.png", b"\x89PNG\r\n\x1a\n");
        assert!(matches!(inline(&png, false).0, ClipItem::Image(_)));

        let (item, label) = inline(&path("report.pdf", b"%PDF\xff"), false);
        let ClipItem::File(file) = item else {
            panic!("{item:?}")
        };
        assert_eq!(
            (file.name.as_str(), file.mime.as_str()),
            ("report.pdf", "application/pdf")
        );
        assert_eq!(file.data, b"%PDF\xff");
        assert_eq!(label, "report.pdf (5 B)");

        let ClipItem::File(file) = inline(&notes, true).0 else {
            panic!()
        };
        assert_eq!(
            (file.mime.as_str(), &file.data[..]),
            ("text/plain", &b"hi\n"[..])
        );

        // Over the limit, even text is a file, sent in chunks.
        let big = path("log.txt", &[b'x'; 101]);
        let Content::Big(files, _, label) = from_file(&big, false, 100).unwrap() else {
            panic!("not big")
        };
        let [(at, file)] = &files[..] else { panic!() };
        assert_eq!(at, &big);
        assert_eq!((file.name.as_str(), file.size), ("log.txt", 101));
        assert_eq!(label, "log.txt (101 B)");
    }

    #[test]
    fn sends_folders_as_their_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("site");
        std::fs::create_dir_all(root.join("css")).unwrap();
        std::fs::write(root.join("index.html"), b"<p>hi</p>").unwrap();
        std::fs::write(root.join("css/a.css"), b"p{}").unwrap();

        let Content::Inline(items, label) = from_file(&root, false, 100).unwrap() else {
            panic!("not inline")
        };
        assert_eq!(label, "site (2 files, 12 B)");
        let names: Vec<_> = items
            .iter()
            .map(|i| match i {
                ClipItem::File(f) => f.name.as_str(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(names, ["site/css/a.css", "site/index.html"]);
        // `yacs send .` names the folder, not `.`.
        let Content::Big(files, ..) = from_file(&root.join("css/.."), false, 5).unwrap() else {
            panic!("not big")
        };
        assert_eq!(files[0].1.name, "site/css/a.css");
        assert_eq!(files[0].0, root.join("css/../css/a.css"));

        std::fs::create_dir(dir.path().join("empty")).unwrap();
        let Content::Inline(items, label) =
            from_file(&dir.path().join("empty"), false, 100).unwrap()
        else {
            panic!("not inline")
        };
        assert_eq!(label, "empty (empty folder)");
        assert_eq!(items, [ClipItem::empty_folders(&["empty".into()])]);
    }

    #[test]
    fn piped_bytes_go_as_a_file() {
        assert_eq!(piped(b"hi\n".to_vec()).0, ClipItem::Text("hi".into()));
        assert!(matches!(piped(b"GIF89a".to_vec()).0, ClipItem::Image(_)));
        let (item, label) = piped(vec![0x1f, 0x8b, 0x08, 0xff]);
        let ClipItem::File(file) = item else {
            panic!("{item:?}")
        };
        assert_eq!(
            (file.name.as_str(), file.mime.as_str()),
            ("stdin.bin", "application/octet-stream")
        );
        assert_eq!(file.data, [0x1f, 0x8b, 0x08, 0xff]);
        assert_eq!(label, "stdin.bin (4 B)");
    }

    #[test]
    fn recognizes_images_by_content() {
        assert_eq!(image_type(b"\x89PNG\r\n\x1a\n...."), Some("image/png"));
        assert_eq!(image_type(b"\xFF\xD8\xFF\xE0"), Some("image/jpeg"));
        assert_eq!(image_type(b"GIF89a"), Some("image/gif"));
        assert_eq!(image_type(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(image_type(b"ssh-ed25519 AAAA"), None);
        assert_eq!(image_type(b""), None);
    }
}
