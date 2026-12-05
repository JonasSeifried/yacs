//! The native clipboard. Reading collects every format YACS can carry;
//! writing puts all of a clip's formats on the clipboard at once, so the app
//! you paste into picks the richest one it understands.
//!
//! Both are blocking calls: run them off the async runtime.

use std::path::{Path, PathBuf};

use clipboard_rs::common::{RustImage, RustImageData};
use clipboard_rs::{Clipboard, ClipboardContent, ClipboardContext, ContentFormat};
use yacs_core::{Clip, ClipItem, Image};

const PNG_MIME: &str = "image/png";
const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";

/// The platform's name for PNG data on the clipboard.
#[cfg(target_os = "macos")]
const NATIVE_PNG: &str = "public.png";
#[cfg(target_os = "windows")]
const NATIVE_PNG: &str = "PNG";
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
const NATIVE_PNG: &str = "image/png";

/// What's on the clipboard.
pub enum Copied {
    Items(Vec<ClipItem>),
    /// Files copied in Finder or Explorer, not read yet: they may be huge.
    Files(CopiedFiles),
}

/// Copied files, and what's in copied folders.
#[derive(Debug, Default)]
pub struct CopiedFiles {
    pub files: Vec<LocalFile>,
    /// Folders with nothing to send in them (see `yacs_client::Folder`).
    pub empty_folders: Vec<String>,
    /// Symbolic links in the folders, which aren't sent.
    pub links: usize,
}

impl CopiedFiles {
    /// Goes next to the files: their folders' empty folders, if any.
    pub fn extra_items(&self) -> Option<ClipItem> {
        (!self.empty_folders.is_empty()).then(|| ClipItem::empty_folders(&self.empty_folders))
    }

    /// Tells the sender what wasn't sent, if anything.
    pub fn note(&self) -> Option<String> {
        match self.links {
            0 => None,
            1 => Some("1 symbolic link wasn't sent.".into()),
            n => Some(format!("{n} symbolic links weren't sent.")),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LocalFile {
    pub path: PathBuf,
    pub name: String,
    pub mime: String,
    pub size: u64,
}

pub fn read() -> Result<Copied, String> {
    let ctx = context()?;
    // Files copied in Finder or Explorer. Their clipboard entry also carries
    // the file names as text and the file icon as an image, which are
    // useless to the receiver: only the files are sent.
    if ctx.has(ContentFormat::Files) {
        let files = ctx
            .get_files()
            .map_err(|e| format!("can't read the copied files: {e}"))?;
        let paths: Vec<PathBuf> = files.iter().map(|f| local_path(f)).collect();
        return local_files(&paths).map(Copied::Files);
    }
    let mut items = Vec::new();
    let string = |format, get: fn(&ClipboardContext) -> clipboard_rs::Result<String>| {
        ctx.has(format)
            .then(|| get(&ctx).ok())
            .flatten()
            .filter(|s| !s.is_empty())
    };
    if let Some(text) = string(ContentFormat::Text, Clipboard::get_text) {
        items.push(ClipItem::Text(text));
    }
    if let Some(html) = string(ContentFormat::Html, Clipboard::get_html) {
        items.push(ClipItem::Html(html));
    }
    if let Some(rtf) = string(ContentFormat::Rtf, Clipboard::get_rich_text) {
        items.push(ClipItem::Rtf(rtf));
    }
    if let Some(image) = read_image(&ctx) {
        items.push(ClipItem::Image(image));
    }

    if items.is_empty() {
        return Err("The clipboard is empty, or holds nothing YACS can send.".into());
    }
    Ok(Copied::Items(items))
}

fn read_image(ctx: &ClipboardContext) -> Option<Image> {
    if !ctx.has(ContentFormat::Image) {
        return None;
    }
    // Most sources offer PNG already: pass it through instead of decoding and
    // re-encoding a possibly huge screenshot.
    if let Ok(data) = ctx.get_buffer(NATIVE_PNG)
        && data.starts_with(PNG_MAGIC)
    {
        return Some(png(data));
    }
    let encoded = ctx.get_image().and_then(|image| image.to_png());
    match encoded {
        Ok(buffer) => Some(png(buffer.get_bytes().to_vec())),
        Err(e) => {
            tracing::warn!(error = %e, "can't read the clipboard image");
            None
        }
    }
}

/// Linux hands out `file://` URIs; macOS and Windows plain paths.
fn local_path(file: &str) -> PathBuf {
    url::Url::parse(file)
        .ok()
        .filter(|url| url.scheme() == "file")
        .and_then(|url| url.to_file_path().ok())
        .unwrap_or_else(|| PathBuf::from(file))
}

/// The copied files, and every file and empty folder in the copied folders,
/// in order. A folder's files are named by their path in it, starting with
/// the folder's name (see [`yacs_core::File`]).
fn local_files(paths: &[PathBuf]) -> Result<CopiedFiles, String> {
    let mut copied = CopiedFiles::default();
    for path in paths {
        let name = path.file_name().map_or_else(
            || path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        let metadata = std::fs::metadata(path).map_err(|e| format!("can't read {name}: {e}"))?;
        if metadata.is_dir() {
            let folder = yacs_client::folder_files(path, &name)?;
            let files = folder.files.into_iter();
            copied
                .files
                .extend(files.map(|f| local_file(&f.path, f.name, f.size)));
            copied.empty_folders.extend(folder.empty);
            copied.links += folder.links;
        } else {
            copied.files.push(local_file(path, name, metadata.len()));
        }
    }
    Ok(copied)
}

fn local_file(path: &Path, name: String, size: u64) -> LocalFile {
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    LocalFile {
        path: path.to_owned(),
        name,
        mime: mime.essence_str().to_owned(),
        size,
    }
}

/// "report.pdf is 30 MB" or "These 3 files are 30 MB".
pub fn files_too_big(files: &[LocalFile], limit: u64) -> String {
    let total = files.iter().map(|f| f.size).sum();
    let what = what_is(files);
    format!(
        "{what} {}, but the relay takes up to {} per clip. Update the relay to send bigger files.",
        size(total),
        size(limit)
    )
}

/// "report.pdf is", "Photos is" (a folder's files) or "These 3 files are".
fn what_is(files: &[LocalFile]) -> String {
    match crate::transfers::roots(files.iter().map(|f| f.name.as_str()))[..] {
        [one] => format!("{one} is"),
        _ => format!("These {} files are", files.len()),
    }
}

/// Over what the space's plan takes, which no relay update changes.
pub fn files_over_plan(files: &[LocalFile], limit: u64) -> String {
    let total = files.iter().map(|f| f.size).sum();
    let what = what_is(files);
    format!(
        "{what} {}, but this space takes up to {} per clip.",
        size(total),
        size(limit)
    )
}

/// The files' contents, to send in the clip itself.
pub fn read_files(files: Vec<LocalFile>) -> Result<Vec<ClipItem>, String> {
    files
        .into_iter()
        .map(|file| {
            let data =
                std::fs::read(&file.path).map_err(|e| format!("can't read {}: {e}", file.name))?;
            Ok(ClipItem::File(yacs_core::File {
                name: file.name,
                mime: file.mime,
                data,
            }))
        })
        .collect()
}

pub fn size(bytes: u64) -> String {
    match bytes {
        0..1_000_000 => format!("{} KB", bytes.div_ceil(1000)),
        1_000_000..1_000_000_000 => format!("{:.0} MB", bytes as f64 / 1e6),
        _ => format!("{:.1} GB", bytes as f64 / 1e9),
    }
}

/// Something in a copied folder: its path past the folder's own name, and
/// the file, or `None` for an empty folder (the copied folder itself if
/// the path is empty).
type Placed<'a> = (Vec<String>, Option<&'a yacs_core::File>);

/// What goes right into the folder files are saved to.
enum Root<'a> {
    File(String, &'a yacs_core::File),
    Folder(String, Vec<Placed<'a>>),
}

/// Writes the clip's files and empty folders into `dir` (reusing what's
/// already there with the same content) and returns what to put on the
/// clipboard: each loose file, and each folder (rebuilt from its files'
/// paths) once.
pub fn save_files(items: &[ClipItem], dir: &Path) -> Result<Vec<PathBuf>, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("can't create {}: {e}", dir.display()))?;
    let files = items.iter().filter_map(|item| match item {
        ClipItem::File(file) => Some((file.safe_path(), Some(file))),
        _ => None,
    });
    let empty = yacs_core::empty_folders(items);
    let empty = empty.iter().map(|path| (yacs_core::safe_path(path), None));
    // In order of first appearance.
    let mut roots: Vec<Root> = Vec::new();
    for (mut rest, file) in files.chain(empty) {
        let root = rest.remove(0);
        if let (true, Some(file)) = (rest.is_empty(), file) {
            roots.push(Root::File(root, file));
            continue;
        }
        let folder = roots.iter_mut().find_map(|r| match r {
            Root::Folder(name, placed) if *name == root => Some(placed),
            _ => None,
        });
        match folder {
            Some(placed) => placed.push((rest, file)),
            None => roots.push(Root::Folder(root, vec![(rest, file)])),
        }
    }
    roots
        .into_iter()
        .map(|root| match root {
            Root::File(name, file) => save_named(&name, &file.data, dir),
            Root::Folder(name, placed) => save_folder(&name, &placed, dir),
        })
        .collect()
}

/// A folder's files and empty folders into `dir/name`, or the first free
/// `name (n)`; one already there with all of them is reused instead.
fn save_folder(name: &str, placed: &[Placed], dir: &Path) -> Result<PathBuf, String> {
    let within =
        |top: &Path, parts: &[String]| parts.iter().fold(top.to_owned(), |p, part| p.join(part));
    let create = |path: &Path| {
        std::fs::create_dir_all(path).map_err(|e| format!("can't create {}: {e}", path.display()))
    };
    for candidate in folder_candidates(dir, name) {
        match std::fs::create_dir(&candidate) {
            Ok(()) => {
                for (rest, file) in placed {
                    match (file, rest.split_last()) {
                        (Some(file), Some((last, parents))) => {
                            let parent = within(&candidate, parents);
                            create(&parent)?;
                            save_named(last, &file.data, &parent)?;
                        }
                        _ => create(&within(&candidate, rest))?,
                    }
                }
                return Ok(candidate);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if holds_exactly(&candidate, placed) {
                    return Ok(candidate);
                }
            }
            Err(e) => return Err(format!("can't save {name}: {e}")),
        }
    }
    unreachable!("some name is always free")
}

/// Whether `folder` holds these files and empty folders and nothing else,
/// so it's this clip saved before. Anything more might be the user's own,
/// which mustn't end up on the clipboard. Links aren't followed.
fn holds_exactly(folder: &Path, placed: &[Placed]) -> bool {
    let mut expected = std::collections::BTreeMap::new();
    for (rest, file) in placed {
        // Every folder on the way, and the file (or empty folder) itself.
        for depth in 1..rest.len() {
            expected.insert(rest[..depth].join("/"), None);
        }
        if !rest.is_empty() {
            expected.insert(rest.join("/"), *file);
        }
    }
    let mut found = Vec::new();
    if !list_tree(folder, "", &mut found) || found.len() != expected.len() {
        return false;
    }
    found
        .into_iter()
        .all(|(rel, is_dir)| match expected.get(&rel) {
            Some(Some(file)) => {
                let path = folder.join(&rel);
                !is_dir
                    && std::fs::metadata(&path).is_ok_and(|m| m.len() == file.data.len() as u64)
                    && std::fs::read(&path).is_ok_and(|d| d == file.data)
            }
            Some(None) => is_dir,
            None => false,
        })
}

/// Everything under `dir` as `/`-separated paths, with whether each is a
/// folder; false if anything can't be read or is neither file nor folder.
fn list_tree(dir: &Path, prefix: &str, found: &mut Vec<(String, bool)>) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in entries {
        let Ok(entry) = entry else { return false };
        let Ok(kind) = entry.file_type() else {
            return false;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        let rel = match prefix {
            "" => name,
            _ => format!("{prefix}/{name}"),
        };
        if kind.is_dir() {
            found.push((rel.clone(), true));
            if !list_tree(&entry.path(), &rel, found) {
                return false;
            }
        } else if kind.is_file() {
            found.push((rel, false));
        } else {
            return false;
        }
    }
    true
}

/// `name` in `dir`, then `name (1)`, `name (2)`, …: a folder's dot isn't
/// an extension's.
fn folder_candidates<'a>(dir: &'a Path, name: &'a str) -> impl Iterator<Item = PathBuf> + 'a {
    (0..).map(move |n| match n {
        0 => dir.join(name),
        _ => dir.join(format!("{name} ({n})")),
    })
}

/// The first of [`folder_candidates`] that doesn't exist yet.
pub fn free_folder(dir: &Path, name: &str) -> PathBuf {
    folder_candidates(dir, name)
        .find(|path| !path.exists())
        .expect("some name is always free")
}

/// `name` in `dir`, then `name (1)`, `name (2)`, … keeping the extension.
fn candidates<'a>(dir: &'a Path, name: &'a str) -> impl Iterator<Item = PathBuf> + 'a {
    let (stem, ext) = match name.rfind('.') {
        Some(dot) if dot > 0 => (&name[..dot], &name[dot..]),
        _ => (name, ""),
    };
    (0..).map(move |n| match n {
        0 => dir.join(name),
        _ => dir.join(format!("{stem} ({n}){ext}")),
    })
}

/// The first of [`candidates`] that doesn't exist yet.
pub fn free_path(dir: &Path, name: &str) -> PathBuf {
    candidates(dir, name)
        .find(|path| !path.exists())
        .expect("some name is always free")
}

fn save_named(name: &str, data: &[u8], dir: &Path) -> Result<PathBuf, String> {
    for candidate in candidates(dir, name) {
        let mut options = std::fs::OpenOptions::new();
        match options.write(true).create_new(true).open(&candidate) {
            Ok(mut out) => {
                return std::io::Write::write_all(&mut out, data)
                    .map(|()| candidate)
                    .map_err(|e| format!("can't save {name}: {e}"));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let same = std::fs::metadata(&candidate)
                    .is_ok_and(|m| m.len() == data.len() as u64)
                    && std::fs::read(&candidate).is_ok_and(|d| d == data);
                if same {
                    return Ok(candidate);
                }
            }
            Err(e) => return Err(format!("can't save {name}: {e}")),
        }
    }
    unreachable!("some name is always free")
}

/// The file name a clipboard image saves under: `Image from <device>.png`,
/// or the extension its type has. Safe to put on a filesystem.
pub fn image_file_name(mime: &str, device_name: &str) -> String {
    let ext = match mime {
        "image/jpeg" | "image/jpg" => "jpg".to_string(),
        "image/svg+xml" => "svg".to_string(),
        "image/x-icon" | "image/vnd.microsoft.icon" => "ico".to_string(),
        _ => {
            // image/png, image/webp, image/avif, image/heic, …: the subtype.
            let subtype = mime.split_once('/').map_or("", |(_, sub)| sub);
            let subtype = subtype.split(['+', ';']).next().unwrap_or_default();
            let subtype = subtype.strip_prefix("x-").unwrap_or(subtype);
            match subtype.chars().all(|c| c.is_ascii_alphanumeric()) && !subtype.is_empty() {
                true => subtype.to_ascii_lowercase(),
                false => "png".to_string(),
            }
        }
    };
    // A slash in the device's name would otherwise cut the name short.
    let device: String = device_name.trim().replace(['/', '\\'], "-");
    let name = match device.is_empty() {
        true => format!("Image.{ext}"),
        false => format!("Image from {device}.{ext}"),
    };
    let named = yacs_core::File {
        name,
        mime: String::new(),
        data: Vec::new(),
    };
    named.safe_name()
}

/// Saves `data` in `dir` under `name` (already safe), or the first free
/// `name (n)`; the same bytes saved before are found instead of saved again.
pub fn save_bytes(name: &str, data: &[u8], dir: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("can't create {}: {e}", dir.display()))?;
    save_named(name, data, dir)
}

/// Shows the file in Finder or Explorer, selected; on Linux, opens its folder.
pub fn reveal(path: &Path) -> Result<(), String> {
    use std::process::Command;
    #[cfg(target_os = "macos")]
    let spawned = Command::new("open").arg("-R").arg(path).spawn();
    #[cfg(target_os = "windows")]
    let spawned = {
        use std::os::windows::process::CommandExt;
        // Explorer doesn't take the `\\?\` paths `canonicalize` gives:
        // `\\?\C:\…` becomes `C:\…`, `\\?\UNC\server\…` becomes `\\server\…`.
        let full = path.to_string_lossy();
        let plain = match full.strip_prefix(r"\\?\UNC\") {
            Some(share) => format!(r"\\{share}"),
            None => full.strip_prefix(r"\\?\").unwrap_or(&full).to_string(),
        };
        let mut arg = std::ffi::OsString::from("/select,\"");
        arg.push(plain);
        arg.push("\"");
        Command::new("explorer").raw_arg(arg).spawn()
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let spawned = Command::new("xdg-open")
        .arg(path.parent().unwrap_or(path))
        .spawn();
    let mut child = spawned.map_err(|e| format!("can't show {}: {e}", path.display()))?;
    // Waited for, so it doesn't stay behind as a zombie until the app quits.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Puts files on the clipboard, as if they were copied in Finder or Explorer.
pub fn write_files(paths: &[PathBuf]) -> Result<(), String> {
    let paths = paths.iter().map(|p| p.display().to_string()).collect();
    context()?
        .set_files(paths)
        .map_err(|e| format!("couldn't write to the clipboard: {e}"))
}

pub fn write(items: &[ClipItem]) -> Result<(), String> {
    let ctx = context()?;
    let image = items.iter().find_map(|item| match item {
        ClipItem::Image(image) => Some(image),
        _ => None,
    });

    // clipboard-rs empties the Windows clipboard when it sets an image, which
    // would drop the other formats. An image on its own goes through its
    // image path, which also adds a bitmap for older apps like Paint; next to
    // text, it's added as plain PNG data, which rich-text apps read.
    #[cfg(target_os = "windows")]
    if let (Some(image), 1) = (image, items.len()) {
        let decoded = RustImageData::from_bytes(&image.data).map_err(|e| e.to_string())?;
        return ctx
            .set_image(decoded)
            .map_err(|e| format!("couldn't write to the clipboard: {e}"));
    }

    let mut contents = Vec::new();
    for item in items {
        match item {
            ClipItem::Text(text) => contents.push(ClipboardContent::Text(text.clone())),
            ClipItem::Html(html) => contents.push(ClipboardContent::Html(html.clone())),
            ClipItem::Rtf(rtf) => contents.push(ClipboardContent::Rtf(rtf.clone())),
            // Handled below: the clipboard holds one image.
            ClipItem::Image(_) => {}
            // See `save_files` and `write_files`.
            ClipItem::File(_) | ClipItem::Stream(_) => {}
            // Kinds newer than this build: skipped, the rest still copies.
            ClipItem::Ext(_) => {}
        }
    }
    if let Some(image) = image {
        contents.push(ClipboardContent::Other(NATIVE_PNG.into(), to_png(image)?));
    }
    if contents.is_empty() {
        return Err("this clip has nothing to copy".into());
    }
    ctx.set(contents)
        .map_err(|e| format!("couldn't write to the clipboard: {e}"))
}

/// A file, or a copied folder's empty folders.
pub fn is_folder_part(item: &ClipItem) -> bool {
    matches!(item, ClipItem::File(_)) || item.empty_folder_paths().is_some()
}

/// What copying several clips at once puts on the clipboard, in the order
/// given: all their files, if each has some; else their plain text, a line
/// apart, if each has some (a spreadsheet's copy carries a picture of the
/// cells too, but it's the text that's wanted); else, if each has files or
/// pictures, all of them as files, a picture named like ⌘S saves it. The
/// clipboard holds one image and one piece of formatted text, so pictures
/// and formatting don't combine as such.
pub fn combine(clips: &[&Clip]) -> Result<Vec<ClipItem>, String> {
    if clips.is_empty() {
        return Err("nothing to copy".into());
    }
    let is_file = |item: &ClipItem| matches!(item, ClipItem::File(_));
    let is_image = |item: &ClipItem| matches!(item, ClipItem::Image(_));
    if clips
        .iter()
        .any(|c| c.items.iter().any(|i| matches!(i, ClipItem::Stream(_))))
    {
        return Err("big files copy one clip at a time".into());
    }
    if clips.iter().all(|c| c.items.iter().any(is_folder_part)) {
        return Ok(clips
            .iter()
            .flat_map(|c| c.items.iter().filter(|i| is_folder_part(i)).cloned())
            .collect());
    }
    let texts: Option<Vec<&str>> = clips
        .iter()
        .map(|c| {
            c.items.iter().find_map(|item| match item {
                ClipItem::Text(text) => Some(text.as_str()),
                _ => None,
            })
        })
        .collect();
    if let Some(texts) = texts {
        let mut joined = String::new();
        for text in texts {
            if !joined.is_empty() && !joined.ends_with('\n') {
                joined.push('\n');
            }
            joined.push_str(text);
        }
        return Ok(vec![ClipItem::Text(joined)]);
    }
    if clips
        .iter()
        .all(|c| c.items.iter().any(|i| is_file(i) || is_image(i)))
    {
        // A clip's files, or else all its pictures (older phones sent
        // several photos as several pictures in one clip).
        return Ok(clips
            .iter()
            .flat_map(|c| {
                let has_files = c.items.iter().any(is_file);
                c.items.iter().filter_map(move |item| match item {
                    ClipItem::File(_) => Some(item.clone()),
                    ClipItem::Image(image) if !has_files => Some(ClipItem::File(yacs_core::File {
                        name: image_file_name(&image.mime, &c.device_name),
                        mime: image.mime.clone(),
                        data: image.data.clone(),
                    })),
                    _ => None,
                })
            })
            .collect());
    }
    Err("these can't be copied together: pick only text, or only files and images".into())
}

fn context() -> Result<ClipboardContext, String> {
    ClipboardContext::new().map_err(|e| format!("can't open the clipboard: {e}"))
}

fn png(data: Vec<u8>) -> Image {
    Image {
        mime: PNG_MIME.into(),
        data,
    }
}

/// Clips from other senders (e.g. a phone) may carry JPEG or another format.
fn to_png(image: &Image) -> Result<Vec<u8>, String> {
    if image.data.starts_with(PNG_MAGIC) {
        return Ok(image.data.clone());
    }
    RustImageData::from_bytes(&image.data)
        .and_then(|decoded| decoded.to_png())
        .map(|buffer| buffer.get_bytes().to_vec())
        .map_err(|e| format!("can't convert the {} image: {e}", image.mime))
}

#[cfg(test)]
mod tests {
    use image::ImageFormat;

    use super::*;

    /// A phone's picture saves as a file named after the device, once.
    #[test]
    fn image_files_are_named_after_their_device_and_saved_once() {
        assert_eq!(
            image_file_name("image/jpeg", "Jonas's iPhone"),
            "Image from Jonas's iPhone.jpg"
        );
        assert_eq!(image_file_name("image/png", " "), "Image.png");
        assert_eq!(
            image_file_name("image/png", "Work/Home Mac"),
            "Image from Work-Home Mac.png"
        );
        assert_eq!(image_file_name("image/png", "Mac/"), "Image from Mac-.png");
        assert_eq!(
            image_file_name("image/avif", "Pixel"),
            "Image from Pixel.avif"
        );
        assert_eq!(
            image_file_name("image/svg+xml", "Pixel"),
            "Image from Pixel.svg"
        );
        assert_eq!(
            image_file_name("image/x-icon", "Pixel"),
            "Image from Pixel.ico"
        );
        assert_eq!(
            image_file_name("image/x-bmp", "Pixel"),
            "Image from Pixel.bmp"
        );
        assert_eq!(image_file_name("", "Pixel"), "Image from Pixel.png");

        let dir = std::env::temp_dir().join(format!("yacs-image-{}", std::process::id()));
        let first = save_bytes("Image.png", &[1, 2, 3], &dir).unwrap();
        let again = save_bytes("Image.png", &[1, 2, 3], &dir).unwrap();
        let other = save_bytes("Image.png", &[4], &dir).unwrap();
        assert_eq!(first, again);
        assert_eq!(other, dir.join("Image (1).png"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn clip(items: Vec<ClipItem>) -> Clip {
        Clip {
            created_at_ms: 0,
            device_name: "PC".into(),
            items,
        }
    }

    fn file(name: &str) -> ClipItem {
        ClipItem::File(yacs_core::File {
            name: name.into(),
            mime: "text/plain".into(),
            data: b"hi".to_vec(),
        })
    }

    #[test]
    fn combines_text_a_line_apart() {
        let a = clip(vec![
            ClipItem::Text("one".into()),
            ClipItem::Html("<b>one</b>".into()),
        ]);
        let b = clip(vec![ClipItem::Text("two\n".into())]);
        let c = clip(vec![ClipItem::Text("three".into())]);
        assert_eq!(
            combine(&[&a, &b, &c]).unwrap(),
            vec![ClipItem::Text("one\ntwo\nthree".into())]
        );
    }

    #[test]
    fn combines_files() {
        let a = clip(vec![file("a.txt")]);
        let b = clip(vec![file("b.txt"), file("c.txt")]);
        assert_eq!(
            combine(&[&a, &b]).unwrap(),
            vec![file("a.txt"), file("b.txt"), file("c.txt")]
        );
    }

    #[test]
    fn combines_images_as_files() {
        let image = clip(vec![ClipItem::Image(png(vec![1]))]);
        let jpeg = clip(vec![ClipItem::Image(Image {
            mime: "image/jpeg".into(),
            data: vec![2],
        })]);
        let files = clip(vec![file("a.txt")]);
        let combined = combine(&[&image, &jpeg, &files]).unwrap();
        let names: Vec<&str> = combined
            .iter()
            .map(|i| match i {
                ClipItem::File(f) => f.name.as_str(),
                _ => panic!("not a file: {i:?}"),
            })
            .collect();
        assert_eq!(names, ["Image from PC.png", "Image from PC.jpg", "a.txt"]);
        assert!(
            matches!(&combined[1], ClipItem::File(f) if f.data == [2] && f.mime == "image/jpeg")
        );
    }

    #[test]
    fn combines_every_picture_of_a_clip() {
        let photos = clip(vec![
            ClipItem::Image(png(vec![1])),
            ClipItem::Image(png(vec![2])),
        ]);
        let other = clip(vec![ClipItem::Image(png(vec![3]))]);
        assert_eq!(combine(&[&photos, &other]).unwrap().len(), 3);
    }

    #[test]
    fn text_beats_pictures_of_it() {
        // Like a spreadsheet's copy: text, formatting and a picture of the cells.
        let cells = |text: &str| {
            clip(vec![
                ClipItem::Text(text.into()),
                ClipItem::Html(format!("<td>{text}</td>")),
                ClipItem::Image(png(vec![1])),
            ])
        };
        assert_eq!(
            combine(&[&cells("a\tb"), &cells("c\td")]).unwrap(),
            vec![ClipItem::Text("a\tb\nc\td".into())]
        );
    }

    #[test]
    fn wont_mix_images_or_files_with_text() {
        let text = clip(vec![ClipItem::Text("one".into())]);
        let image = clip(vec![ClipItem::Image(png(vec![1]))]);
        assert!(combine(&[&text, &image]).is_err());
        // A file and text: the text wins only if each clip has some.
        assert!(combine(&[&text, &clip(vec![file("a.txt")])]).is_err());
    }

    fn encoded(format: image::ImageFormat) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(3, 2, image::Rgb([200, 40, 90]))
            .write_to(&mut out, format)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn png_passes_through_and_other_formats_are_converted() {
        let png = encoded(ImageFormat::Png);
        let as_is = to_png(&Image {
            mime: PNG_MIME.into(),
            data: png.clone(),
        });
        assert_eq!(as_is.unwrap(), png);

        let converted = to_png(&Image {
            mime: "image/jpeg".into(),
            data: encoded(ImageFormat::Jpeg),
        })
        .unwrap();
        assert!(converted.starts_with(PNG_MAGIC));
        let decoded = image::load_from_memory(&converted).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (3, 2));

        let err = to_png(&Image {
            mime: "image/heic".into(),
            data: vec![1, 2, 3],
        })
        .unwrap_err();
        assert!(err.contains("image/heic"), "{err}");
    }

    #[test]
    fn copied_folders_are_listed_file_by_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Photos");
        std::fs::create_dir_all(root.join("2024/empty")).unwrap();
        std::fs::write(root.join("b.jpg"), b"b").unwrap();
        std::fs::write(root.join("2024/a.jpg"), b"aa").unwrap();
        std::fs::write(root.join(".DS_Store"), b"").unwrap();
        std::fs::write(root.join(".hidden"), b"h").unwrap();
        let loose = dir.path().join("x.txt");
        std::fs::write(&loose, b"x").unwrap();

        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc", root.join("etc")).unwrap();

        let copied = local_files(&[root.clone(), loose]).unwrap();
        assert_eq!(copied.empty_folders, ["Photos/2024/empty"]);
        #[cfg(unix)]
        assert_eq!(copied.note().unwrap(), "1 symbolic link wasn't sent.");
        let files = copied.files;
        let names: Vec<_> = files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Photos/.hidden",
                "Photos/2024/a.jpg",
                "Photos/b.jpg",
                "x.txt"
            ]
        );
        assert_eq!(files[1].path, root.join("2024/a.jpg"));
        assert_eq!((files[1].size, files[1].mime.as_str()), (2, "image/jpeg"));
        assert_eq!(what_is(&files[..3]), "Photos is");
        assert_eq!(what_is(&files), "These 4 files are");
    }

    #[test]
    fn copied_files_are_listed_then_read() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, data: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, data).unwrap();
            path
        };
        let pdf = file("report.pdf", b"%PDF-1.7 hello");
        let bin = file("blob", &[0, 1, 2]);

        let copied = local_files(&[pdf.clone(), bin.clone()]).unwrap();
        assert!(copied.extra_items().is_none() && copied.note().is_none());
        let files = copied.files;
        assert_eq!(
            (
                files[0].name.as_str(),
                files[0].mime.as_str(),
                files[0].size
            ),
            ("report.pdf", "application/pdf", 14)
        );
        assert_eq!(files[1].mime, "application/octet-stream");
        let items = read_files(files.clone()).unwrap();
        let [ClipItem::File(a), ClipItem::File(_)] = &items[..] else {
            panic!("{items:?}");
        };
        assert_eq!(a.data, b"%PDF-1.7 hello");

        assert_eq!(
            files_too_big(&files[..1], 10),
            "report.pdf is 1 KB, but the relay takes up to 1 KB per clip. Update the relay to send bigger files."
        );
        assert!(files_too_big(&files, 10).starts_with("These 2 files are"));
        let empty = dir.path().join("empty");
        std::fs::create_dir(&empty).unwrap();
        let copied = local_files(&[empty]).unwrap();
        assert!(copied.files.is_empty());
        assert_eq!(
            copied.extra_items(),
            Some(ClipItem::empty_folders(&["empty".into()]))
        );
        let err = local_files(&[dir.path().join("gone.txt")]).unwrap_err();
        assert!(err.starts_with("can't read gone.txt"), "{err}");
        assert_eq!(size(4_700_000_000), "4.7 GB");
    }

    #[test]
    fn linux_file_uris_become_paths() {
        #[cfg(unix)]
        assert_eq!(
            local_path("file:///home/me/My%20Notes.txt"),
            PathBuf::from("/home/me/My Notes.txt")
        );
        assert_eq!(
            local_path("/Users/me/a.txt"),
            PathBuf::from("/Users/me/a.txt")
        );
        assert_eq!(
            local_path(r"C:\Users\me\a.txt"),
            PathBuf::from(r"C:\Users\me\a.txt")
        );
    }

    #[test]
    fn saved_files_get_free_names_and_are_reused() {
        let dir = tempfile::tempdir().unwrap();
        let item = |name: &str, data: &[u8]| {
            ClipItem::File(yacs_core::File {
                name: name.into(),
                mime: "text/plain".into(),
                data: data.to_vec(),
            })
        };
        let saved = save_files(&[item("../notes.txt", b"one")], dir.path()).unwrap();
        assert_eq!(saved, [dir.path().join("notes.txt")]);
        // The same file again: nothing new.
        assert_eq!(
            save_files(&[item("notes.txt", b"one")], dir.path()).unwrap(),
            saved
        );
        // Same name, other content: numbered.
        let other = save_files(
            &[item("notes.txt", b"two"), item("README", b"x")],
            dir.path(),
        )
        .unwrap();
        assert_eq!(
            other,
            [dir.path().join("notes (1).txt"), dir.path().join("README")]
        );
        assert_eq!(std::fs::read(&other[0]).unwrap(), b"two");
    }

    #[test]
    fn folders_are_rebuilt_and_reused() {
        let dir = tempfile::tempdir().unwrap();
        let item = |name: &str, data: &[u8]| {
            ClipItem::File(yacs_core::File {
                name: name.into(),
                mime: "text/plain".into(),
                data: data.to_vec(),
            })
        };
        let clip = [
            item("Photos/a.jpg", b"a"),
            item("x.txt", b"x"),
            item("Photos/2024/b.jpg", b"b"),
            item("Photos/../../c.jpg", b"c"),
            ClipItem::empty_folders(&["Photos/empty/inner".into(), "Blank".into()]),
        ];
        let saved = save_files(&clip, dir.path()).unwrap();
        let photos = dir.path().join("Photos");
        assert_eq!(
            saved,
            [
                photos.clone(),
                dir.path().join("x.txt"),
                dir.path().join("Blank")
            ]
        );
        assert!(photos.join("empty/inner").is_dir());
        assert!(dir.path().join("Blank").is_dir());
        assert_eq!(std::fs::read(photos.join("2024/b.jpg")).unwrap(), b"b");
        assert_eq!(std::fs::read(photos.join("c.jpg")).unwrap(), b"c");
        // The same clip again: nothing new.
        assert_eq!(save_files(&clip, dir.path()).unwrap(), saved);
        // Another folder of that name: numbered.
        let other = save_files(&[item("Photos/a.jpg", b"new")], dir.path()).unwrap();
        assert_eq!(other, [dir.path().join("Photos (1)")]);
        assert_eq!(
            std::fs::read(dir.path().join("Photos (1)/a.jpg")).unwrap(),
            b"new"
        );

        assert_eq!(free_folder(dir.path(), "my.app"), dir.path().join("my.app"));

        // A folder of the user's with that name is never taken for it, not
        // even with the clip's files in it, since more is there.
        std::fs::create_dir(dir.path().join("Documents")).unwrap();
        std::fs::write(dir.path().join("Documents/private.txt"), b"mine").unwrap();
        let blank = ClipItem::empty_folders(&["Documents".into()]);
        assert_eq!(
            save_files(std::slice::from_ref(&blank), dir.path()).unwrap(),
            [dir.path().join("Documents (1)")]
        );
        // Saved again: that one is reused.
        assert_eq!(
            save_files(&[blank], dir.path()).unwrap(),
            [dir.path().join("Documents (1)")]
        );
        std::fs::write(photos.join("extra.txt"), b"mine").unwrap();
        assert_eq!(
            save_files(&clip, dir.path()).unwrap()[0],
            dir.path().join("Photos (2)")
        );
    }

    /// Replaces whatever is on the clipboard, so it only runs on request:
    /// `cargo test -p yacs-desktop -- --ignored clipboard`
    #[test]
    #[ignore]
    fn round_trips_through_the_real_clipboard() {
        let items = vec![
            ClipItem::Text("hello from yacs".into()),
            ClipItem::Html("<b>hello</b> from yacs".into()),
            ClipItem::Rtf(r"{\rtf1\ansi {\b hello} from yacs}".into()),
            ClipItem::Image(png(encoded(ImageFormat::Png))),
        ];
        write(&items).unwrap();
        let Copied::Items(back) = read().unwrap() else {
            panic!("not items");
        };
        assert_eq!(back[0], items[0]);
        assert!(matches!(&back[1], ClipItem::Html(h) if h.contains("<b>hello</b>")));
        assert!(matches!(&back[2], ClipItem::Rtf(r) if r.contains("hello")));
        assert!(matches!(&back[3], ClipItem::Image(i) if i.data.starts_with(PNG_MAGIC)));

        write(&items[3..]).unwrap();
        let Copied::Items(back) = read().unwrap() else {
            panic!("not items");
        };
        assert!(
            matches!(&back[..], [ClipItem::Image(_)]),
            "{} items",
            back.len()
        );

        let dir = tempfile::tempdir().unwrap();
        let file = ClipItem::File(yacs_core::File {
            name: "yacs test.txt".into(),
            mime: "text/plain".into(),
            data: b"hello".to_vec(),
        });
        let saved = save_files(std::slice::from_ref(&file), dir.path()).unwrap();
        write_files(&saved).unwrap();
        let Copied::Files(copied) = read().unwrap() else {
            panic!("not files");
        };
        assert_eq!(read_files(copied.files).unwrap(), [file]);
    }
}
