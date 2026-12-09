//! JSON files the relay keeps in its data dir (`accounts.json`,
//! `drops.json`), written so a crash leaves the old file or the new one,
//! with the previous save kept as `{name}.bak`.

use std::io;
use std::path::Path;

use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::fs;
use tokio::io::AsyncWriteExt;

/// Reads `path`. A damaged file is replaced by the previous save
/// (`{name}.bak`) and kept as `{name}.damaged`; without a good backup it's
/// an error, since starting empty might lose what the file held. A missing
/// file reads as the default.
pub async fn open<T: DeserializeOwned + Default>(path: &Path, what: &str) -> io::Result<T> {
    match read(path).await {
        Ok(file) => Ok(file.unwrap_or_default()),
        Err(e) if e.kind() == io::ErrorKind::InvalidData => {
            let backup = with_suffix(path, "bak");
            let Ok(Some(file)) = read(&backup).await else {
                return Err(e);
            };
            tracing::error!(error = %e, "using the previous save of the {what}");
            if let Err(e) = fs::copy(path, with_suffix(path, "damaged")).await {
                tracing::warn!(error = %e, "can't keep the damaged {what}");
            }
            // Not atomic, but a copy cut short is just damaged again, and
            // the backup is still there.
            fs::copy(&backup, path).await?;
            Ok(file)
        }
        Err(e) => Err(e),
    }
}

/// `None` if there's no file yet.
pub async fn read<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    let bytes = match fs::read(path).await {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    serde_json::from_slice(&bytes).map(Some).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is damaged: {e}", path.display()),
        )
    })
}

/// Replaces `path` with `value` in one step, keeping the previous file as
/// `{name}.bak`. Callers serialize their saves, so an older snapshot never
/// replaces a newer one.
pub async fn save<T: Serialize>(path: &Path, value: &T, what: &str) -> io::Result<()> {
    let json = serde_json::to_vec(value).map_err(io::Error::other)?;
    let tmp = with_suffix(path, "tmp");
    // On disk before the rename, so a power cut leaves the old file or the
    // new one, never an empty one.
    let mut out = fs::File::create(&tmp).await?;
    out.write_all(&json).await?;
    out.sync_all().await?;
    drop(out);
    // The previous save, for when this one gets damaged later.
    match fs::copy(path, with_suffix(path, "bak")).await {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => tracing::warn!(error = %e, "can't back up the {what}"),
    }
    fs::rename(&tmp, path).await?;
    sync_dir(path).await
}

/// `accounts.json` → `accounts.json.bak`.
fn with_suffix(path: &Path, suffix: &str) -> std::path::PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".");
    name.push(suffix);
    path.with_file_name(name)
}

/// Makes a rename in `file`'s dir durable. Only Unix can open a dir for that.
async fn sync_dir(file: &Path) -> io::Result<()> {
    #[cfg(unix)]
    if let Some(dir) = file.parent() {
        let dir = if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            dir
        };
        fs::File::open(dir).await?.sync_all().await?;
    }
    #[cfg(not(unix))]
    let _ = file;
    Ok(())
}
