//! Big files in the background: one upload or download at a time, with its
//! progress in Spotlight. Spotlight may hide meanwhile; it asks for the
//! progress again when it's shown.

use std::fs::File;
use std::future::Future;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::Notify;
use yacs_client::Sink;
use yacs_core::StreamFile;

use crate::windows;

/// Sent to Spotlight as a transfer progresses and when it ends.
pub const EVENT_TRANSFER_CHANGED: &str = "transfer-changed";
const PROGRESS_EVERY: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Direction {
    Upload,
    Download,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Transfer {
    pub direction: Direction,
    /// "disk.iso" or "3 files".
    pub label: String,
    pub done: u64,
    pub total: u64,
}

/// How a transfer ended, for Spotlight's notice.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Finished {
    pub direction: Direction,
    pub ok: bool,
    /// Stopped by the user: not an error worth showing in red.
    pub cancelled: bool,
    pub message: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Changed {
    transfer: Option<Transfer>,
    finished: Option<Finished>,
}

#[derive(Default)]
pub struct Transfers {
    current: Mutex<Option<Running>>,
}

struct Running {
    /// `Space::id` of the space the transfer is for.
    space: String,
    transfer: Transfer,
    cancel: Arc<Notify>,
    cancelled: Arc<AtomicBool>,
    reported: Instant,
}

impl Transfers {
    pub fn current(&self) -> Option<Transfer> {
        self.lock().as_ref().map(|r| r.transfer.clone())
    }

    /// The transfer stops at its next step and reports "Cancelled".
    pub fn cancel(&self) {
        if let Some(running) = &*self.lock() {
            running.cancelled.store(true, Ordering::Relaxed);
            running.cancel.notify_one();
        }
    }

    /// Cancels the transfer if it's for `space`, e.g. one this computer left.
    pub fn cancel_for(&self, space: &str) {
        if self.lock().as_ref().is_some_and(|r| r.space == space) {
            self.cancel();
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Running>> {
        self.current.lock().expect("transfers lock poisoned")
    }
}

/// Hands progress from a running transfer to Spotlight, a few times a second.
#[derive(Clone)]
pub struct Reporter(AppHandle);

impl Reporter {
    pub fn report(&self, done: u64, total: u64) {
        let transfers = self.0.state::<Transfers>();
        let mut current = transfers.lock();
        let Some(running) = current.as_mut() else {
            return;
        };
        running.transfer.done = done;
        running.transfer.total = total;
        if running.reported.elapsed() < PROGRESS_EVERY && done < total {
            return;
        }
        running.reported = Instant::now();
        let transfer = running.transfer.clone();
        drop(current);
        emit(&self.0, Some(transfer), None);
    }
}

/// Starts `work` as the one transfer, unless another is running. It gets a
/// [`Reporter`] and a cancel signal, and returns the message to show once
/// it's done.
pub fn start<Fut>(
    app: &AppHandle,
    space: &str,
    direction: Direction,
    label: String,
    total: u64,
    work: impl FnOnce(Reporter, Arc<Notify>) -> Fut,
) -> Result<Transfer, String>
where
    Fut: Future<Output = Result<String, String>> + Send + 'static,
{
    let transfers = app.state::<Transfers>();
    let transfer = Transfer {
        direction,
        label,
        done: 0,
        total,
    };
    let cancel = Arc::new(Notify::new());
    let cancelled = Arc::new(AtomicBool::new(false));
    {
        let mut current = transfers.lock();
        if let Some(running) = &*current {
            let what = match running.transfer.direction {
                Direction::Upload => "upload",
                Direction::Download => "download",
            };
            return Err(format!(
                "Wait for the {what} of {} to finish, or cancel it.",
                running.transfer.label
            ));
        }
        *current = Some(Running {
            space: space.to_owned(),
            transfer: transfer.clone(),
            cancel: cancel.clone(),
            cancelled: cancelled.clone(),
            reported: Instant::now(),
        });
    }
    emit(app, Some(transfer.clone()), None);
    crate::prefetch::pause(app);

    let work = work(Reporter(app.clone()), cancel);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let result = work.await;
        *app.state::<Transfers>().lock() = None;
        let (ok, message) = match result {
            Ok(message) => (true, message),
            Err(message) => (false, message),
        };
        tracing::info!(?direction, ok, %message, "transfer finished");
        let finished = Finished {
            direction,
            ok,
            cancelled: !ok && cancelled.load(Ordering::Relaxed),
            message,
        };
        emit(&app, None, Some(finished));
    });
    Ok(transfer)
}

fn emit(app: &AppHandle, transfer: Option<Transfer>, finished: Option<Finished>) {
    let changed = Changed { transfer, finished };
    let _ = app.emit_to(windows::SPOTLIGHT, EVENT_TRANSFER_CHANGED, changed);
}

/// What was copied: each loose file's name, and each folder's name once
/// for all its files (named `Folder/…`), in order.
pub fn roots<'a>(names: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let mut roots: Vec<&str> = Vec::new();
    for name in names {
        let root = name.split('/').next().unwrap_or(name);
        if !roots.contains(&root) {
            roots.push(root);
        }
    }
    roots
}

/// `disk.iso`, `Photos` (a folder), `3 files` or `3 items` (some folders).
pub fn label<'a>(names: impl Iterator<Item = &'a str> + Clone) -> String {
    match roots(names.clone())[..] {
        [one] => one.to_owned(),
        ref all if names.clone().any(|n| n.contains('/')) => format!("{} items", all.len()),
        ref all => format!("{} files", all.len()),
    }
}

/// Writes downloaded files into a folder, each as `name.part` until it's
/// complete, then under a free name (numbered if taken). Files from a copied
/// folder go into that folder, rebuilt under a free name of its own.
pub struct FolderSink {
    dir: PathBuf,
    paths: Vec<Vec<String>>,
    /// Each copied folder's name, and where it's being rebuilt.
    folders: Vec<(String, PathBuf)>,
    /// The open file: its writer, `.part` path, folder and final name.
    current: Option<(BufWriter<File>, PathBuf, PathBuf, String)>,
    saved: Vec<PathBuf>,
    /// What to put on the clipboard: loose files, and each folder once.
    tops: Vec<PathBuf>,
}

/// Where a download went.
#[derive(Debug, Clone, PartialEq)]
pub struct Saved {
    /// Each file's final path, in stream order.
    pub files: Vec<PathBuf>,
    /// What to put on the clipboard: loose files, and each folder once.
    pub tops: Vec<PathBuf>,
}

impl FolderSink {
    pub fn new(dir: &Path, files: &[StreamFile]) -> Result<Self, String> {
        std::fs::create_dir_all(dir).map_err(|e| format!("can't create {}: {e}", dir.display()))?;
        Ok(Self {
            dir: dir.to_owned(),
            paths: files.iter().map(StreamFile::safe_path).collect(),
            folders: Vec::new(),
            current: None,
            saved: Vec::new(),
            tops: Vec::new(),
        })
    }

    /// The folder file `index` goes into, created, and its name there.
    fn place(&mut self, index: usize) -> std::io::Result<(PathBuf, String)> {
        let (name, parents) = self.paths[index].split_last().expect("never empty");
        let name = name.clone();
        match parents.split_first() {
            Some((root, inner)) => {
                let (root, inner) = (root.clone(), inner.to_vec());
                Ok((self.folder(&root, &inner)?, name))
            }
            None => Ok((self.dir.clone(), name)),
        }
    }

    /// `inner` in the copied folder `root`, created; the copied folder is
    /// rebuilt under a free name the first time.
    fn folder(&mut self, root: &str, inner: &[String]) -> std::io::Result<PathBuf> {
        let top = match self.folders.iter().find(|(r, _)| r == root) {
            Some((_, top)) => top.clone(),
            None => {
                let top = crate::clipboard::free_folder(&self.dir, root);
                std::fs::create_dir(&top)?;
                self.folders.push((root.to_owned(), top.clone()));
                self.tops.push(top.clone());
                top
            }
        };
        let folder = inner.iter().fold(top, |p, part| p.join(part));
        std::fs::create_dir_all(&folder)?;
        Ok(folder)
    }

    fn close(&mut self) -> std::io::Result<()> {
        let Some((mut out, part, folder, name)) = self.current.take() else {
            return Ok(());
        };
        out.flush()?;
        drop(out);
        let path = crate::clipboard::free_path(&folder, &name);
        std::fs::rename(&part, &path)?;
        if folder == self.dir {
            self.tops.push(path.clone());
        }
        self.saved.push(path);
        Ok(())
    }

    /// Once all files arrived: creates the copied folders' `empty` folders
    /// (paths from another device, named like the files).
    pub fn finish(mut self, empty: &[String]) -> Result<Saved, String> {
        self.close()
            .map_err(|e| format!("can't save the file: {e}"))?;
        for path in empty {
            let mut parts = yacs_core::safe_path(path);
            let root = parts.remove(0);
            self.folder(&root, &parts)
                .map_err(|e| format!("can't create the folder {path}: {e}"))?;
        }
        Ok(Saved {
            files: self.saved,
            tops: self.tops,
        })
    }

    /// Removes the unfinished file; finished ones stay.
    pub fn discard(mut self) {
        if let Some((out, part, _, _)) = self.current.take() {
            drop(out);
            let _ = std::fs::remove_file(part);
        }
    }
}

impl Sink for FolderSink {
    fn start_file(&mut self, index: usize) -> std::io::Result<()> {
        self.close()?;
        let (folder, name) = self.place(index)?;
        let part = folder.join(format!("{name}.part"));
        let file = File::create(&part)?;
        self.current = Some((BufWriter::with_capacity(1 << 20, file), part, folder, name));
        Ok(())
    }

    fn write(&mut self, data: &[u8]) -> std::io::Result<()> {
        let (out, ..) = self.current.as_mut().expect("start_file comes first");
        out.write_all(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str) -> StreamFile {
        StreamFile {
            name: name.into(),
            mime: "application/octet-stream".into(),
            size: 0,
        }
    }

    #[test]
    fn folder_sink_saves_under_free_names_and_discards_partial_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "taken").unwrap();

        let mut sink = FolderSink::new(dir.path(), &[file("../a.txt"), file("b")]).unwrap();
        sink.start_file(0).unwrap();
        sink.write(b"one").unwrap();
        sink.start_file(1).unwrap();
        let saved = sink.finish(&[]).unwrap().files;
        assert_eq!(saved, [dir.path().join("a (1).txt"), dir.path().join("b")]);
        assert_eq!(std::fs::read(&saved[0]).unwrap(), b"one");
        assert_eq!(std::fs::read(&saved[1]).unwrap(), b"");

        let mut sink = FolderSink::new(dir.path(), &[file("c")]).unwrap();
        sink.start_file(0).unwrap();
        sink.write(b"half").unwrap();
        sink.discard();
        assert!(!dir.path().join("c").exists());
        assert!(!dir.path().join("c.part").exists());
    }

    #[test]
    fn folder_sink_rebuilds_folders_under_free_names() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("Photos")).unwrap();
        let files = [file("Photos/a.jpg"), file("x"), file("Photos/2024/b.jpg")];
        let mut sink = FolderSink::new(dir.path(), &files).unwrap();
        for (i, data) in [b"a", b"x", b"b"].iter().enumerate() {
            sink.start_file(i).unwrap();
            sink.write(*data).unwrap();
        }
        let empty = ["Photos/2024/empty".into(), "Blank/../Blank".into()];
        let saved = sink.finish(&empty).unwrap();
        let photos = dir.path().join("Photos (1)");
        assert_eq!(
            saved.files,
            [
                photos.join("a.jpg"),
                dir.path().join("x"),
                photos.join("2024/b.jpg")
            ]
        );
        assert_eq!(std::fs::read(&saved.files[2]).unwrap(), b"b");
        assert!(photos.join("2024/empty").is_dir());
        assert_eq!(
            saved.tops,
            [photos, dir.path().join("x"), dir.path().join("Blank")]
        );
        assert!(dir.path().join("Blank/Blank").is_dir());
    }

    #[test]
    fn labels() {
        assert_eq!(label(["disk.iso"].into_iter()), "disk.iso");
        assert_eq!(label(["a", "b", "c"].into_iter()), "3 files");
        assert_eq!(
            label(["Photos/a.jpg", "Photos/b/c.jpg"].into_iter()),
            "Photos"
        );
        assert_eq!(label(["Photos/a.jpg", "x.txt"].into_iter()), "2 items");
    }
}
