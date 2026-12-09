//! The spaces `yacs join` and `yacs space new` save, so later commands need
//! no flags. On a computer with the desktop app that's the app's own file, so
//! both are always in the same space; see `yacs_client::spaces`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use yacs_client::spaces::{DEFAULT_SPACE_NAME, Space, Spaces};
use yacs_core::Pairing;

/// `cli.json` up to 0.3: one pairing, no name.
#[derive(Deserialize)]
struct Legacy {
    server: String,
    token: Option<String>,
    pairing: String,
}

impl Legacy {
    fn upgrade(self) -> Option<Spaces> {
        let pairing = Pairing::from_secret(&self.pairing).ok()?;
        let mut spaces = Spaces::default();
        spaces.set_current(
            Space::new(DEFAULT_SPACE_NAME, &self.server, &pairing),
            self.token,
        );
        Some(spaces)
    }
}

/// The desktop app's folder in the user's config directory (Tauri's
/// `app_config_dir`), named after the app's identifier.
const DESKTOP_APP_DIR: &str = "com.jonasseifried.yacs";

/// `YACS_CONFIG`; else the desktop app's `spaces.json` if the app is on this
/// computer; else `yacs/cli.json` in the user's config directory
/// (`~/.config` on Linux).
pub fn path() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("YACS_CONFIG") {
        return Ok(path.into());
    }
    let Some(dir) = dirs::config_dir() else {
        bail!("can't find a config directory; set YACS_CONFIG to a file path");
    };
    Ok(locate(&dir))
}

/// Is `path` the desktop app's file, so joining or leaving changes the app too?
pub fn is_desktop_apps(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name == "spaces.json")
}

/// The first time the desktop app's file is used, a space `yacs` joined on
/// its own goes there if the app isn't in one; otherwise the app's space
/// wins, and `cli.json` is kept as `cli.json.old`.
fn locate(config_dir: &Path) -> PathBuf {
    let own = config_dir.join("yacs").join("cli.json");
    let desktop = config_dir.join(DESKTOP_APP_DIR);
    if !desktop.is_dir() {
        return own;
    }
    let shared = desktop.join("spaces.json");
    if own.exists()
        && let Err(e) = move_into(&own, &shared)
    {
        eprintln!("warning: {e:#}");
    }
    shared
}

/// Leaves both files alone while the app's can't be read.
fn move_into(own: &Path, shared: &Path) -> Result<()> {
    let theirs = load(shared)?;
    let mut old = own.as_os_str().to_owned();
    old.push(".old");
    let old = PathBuf::from(old);
    match load(own) {
        Ok(mine) => match (mine.current(), theirs.current()) {
            (Some(_), None) => save(shared, &mine)?,
            (Some(mine), Some(theirs)) if mine.pairing().ok() != theirs.pairing().ok() => {
                eprintln!(
                    "yacs now uses the desktop app's space, \"{}\" on {}, instead of \"{}\" (kept in {}).",
                    theirs.name,
                    theirs.relay,
                    mine.name,
                    old.display()
                );
            }
            _ => {}
        },
        Err(e) => eprintln!("{e:#}. Kept it as {}.", old.display()),
    }
    std::fs::rename(own, &old).with_context(|| format!("moving {} aside", own.display()))
}

/// Empty if nothing is saved yet. A file from 0.3 or earlier becomes a space
/// called "My devices" (and is saved that way the next time it's saved).
pub fn load(path: &Path) -> Result<Spaces> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Spaces::default()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let damaged = || format!("{} is damaged; run `yacs join` again", path.display());
    if let Ok(legacy) = serde_json::from_slice::<Legacy>(&bytes) {
        return legacy.upgrade().with_context(damaged);
    }
    let json = std::str::from_utf8(&bytes).map_err(anyhow::Error::from);
    let (spaces, skipped) = json
        .and_then(|json| Ok(Spaces::from_json(json)?))
        .with_context(damaged)?;
    if skipped > 0 {
        eprintln!(
            "warning: {} has {skipped} space(s) that can't be read; left out (the file is kept aside when it's next saved)",
            path.display()
        );
        partly_unreadable().push(path.to_owned());
    }
    Ok(spaces)
}

/// Files `load` left spaces out of: `save` keeps them aside first, since
/// the spaces it couldn't read may still be useful to someone.
fn partly_unreadable() -> std::sync::MutexGuard<'static, Vec<PathBuf>> {
    static PATHS: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());
    PATHS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Readable by the owner only: the file holds the spaces' keys and tokens.
pub fn save(path: &Path, saved: &Spaces) -> Result<()> {
    let set_aside = {
        let mut paths = partly_unreadable();
        let before = paths.len();
        paths.retain(|p| p != path);
        paths.len() != before
    };
    if set_aside
        && let Some(aside) = yacs_client::spaces::set_aside(path)
            .with_context(|| format!("moving {} aside", path.display()))?
    {
        eprintln!("Kept the old file as {}.", aside.display());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let json = serde_json::to_vec_pretty(saved).expect("config always serializes");
    let tmp = path.with_extension("tmp");
    write_private(&tmp, &json).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))
}

#[cfg(unix)]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let _ = std::fs::remove_file(path);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    // On disk before `save` renames it over the old file.
    file.sync_all()
}

#[cfg(not(unix))]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    // The profile directory is already private to the user on Windows.
    let mut file = std::fs::File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Removes the file once no space is left, rather than leaving an empty one.
pub fn save_or_remove(path: &Path, saved: &Spaces) -> Result<()> {
    if !saved.spaces.is_empty() {
        return save(path, saved);
    }
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("removing {}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use yacs_core::{ChannelId, ChannelKey};

    use super::*;

    fn joined(name: &str, n: u8) -> Spaces {
        let pairing = Pairing {
            channel_id: ChannelId::from_bytes([n; 32]),
            key: ChannelKey::from_bytes([n; 32]),
        };
        let mut spaces = Spaces::default();
        spaces.set_current(Space::new(name, "https://clip.example.com", &pairing), None);
        spaces
    }

    #[test]
    fn without_the_desktop_app_yacs_keeps_its_own_file() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(locate(dir.path()), dir.path().join("yacs").join("cli.json"));
    }

    /// Joined with `yacs` while the app was in no space: the app joins too.
    #[test]
    fn a_space_only_yacs_is_in_goes_to_the_desktop_app() {
        let dir = tempfile::tempdir().unwrap();
        let own = dir.path().join("yacs").join("cli.json");
        save(&own, &joined("Server", 1)).unwrap();
        std::fs::create_dir(dir.path().join(DESKTOP_APP_DIR)).unwrap();

        let shared = locate(dir.path());
        assert_eq!(shared, dir.path().join(DESKTOP_APP_DIR).join("spaces.json"));
        assert_eq!(load(&shared).unwrap(), joined("Server", 1));
        assert!(!own.exists());
        assert!(own.with_extension("json.old").exists());
        assert_eq!(locate(dir.path()), shared);
    }

    #[test]
    fn the_desktop_apps_space_wins() {
        let dir = tempfile::tempdir().unwrap();
        let own = dir.path().join("yacs").join("cli.json");
        let shared = dir.path().join(DESKTOP_APP_DIR).join("spaces.json");
        save(&own, &joined("Server", 1)).unwrap();
        save(&shared, &joined("Home", 2)).unwrap();

        assert_eq!(locate(dir.path()), shared);
        assert_eq!(load(&shared).unwrap(), joined("Home", 2));
        assert_eq!(
            load(&own.with_extension("json.old")).unwrap(),
            joined("Server", 1)
        );
    }

    /// Whatever is in it may be the only copy of a space's key.
    #[test]
    fn nothing_moves_while_the_desktop_apps_file_is_damaged() {
        let dir = tempfile::tempdir().unwrap();
        let own = dir.path().join("yacs").join("cli.json");
        let shared = dir.path().join(DESKTOP_APP_DIR).join("spaces.json");
        save(&own, &joined("Server", 1)).unwrap();
        std::fs::create_dir(shared.parent().unwrap()).unwrap();
        std::fs::write(&shared, "garbage").unwrap();

        assert_eq!(locate(dir.path()), shared);
        assert_eq!(load(&own).unwrap(), joined("Server", 1));
        assert_eq!(std::fs::read_to_string(&shared).unwrap(), "garbage");
    }

    #[test]
    fn upgrades_a_pairing_saved_before_spaces() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cli.json");
        assert_eq!(load(&path).unwrap(), Spaces::default());

        let pairing = Pairing {
            channel_id: ChannelId::from_bytes([7; 32]),
            key: ChannelKey::from_bytes([9; 32]),
        };
        let legacy = format!(
            r#"{{"server":"https://clip.example.com","token":"s3cret","pairing":"{}"}}"#,
            pairing.to_secret()
        );
        std::fs::write(&path, legacy).unwrap();
        let spaces = load(&path).unwrap();
        let space = spaces.current().unwrap();
        assert_eq!(space.name, DEFAULT_SPACE_NAME);
        assert_eq!(space.relay, "https://clip.example.com");
        assert_eq!(space.pairing().unwrap(), pairing);
        assert_eq!(spaces.token("https://clip.example.com"), Some("s3cret"));

        save(&path, &spaces).unwrap();
        assert_eq!(load(&path).unwrap(), spaces);
        save_or_remove(&path, &Spaces::default()).unwrap();
        assert!(!path.exists());

        std::fs::write(&path, r#"{"server":"x","pairing":"v1.nope"}"#).unwrap();
        assert!(load(&path).is_err());
        std::fs::write(&path, r#"{"spaces":7}"#).unwrap();
        assert!(load(&path).is_err());
    }

    #[test]
    fn a_space_that_cant_be_read_is_left_out_and_the_file_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cli.json");
        let good = joined("Good", 3);
        let json = format!(
            r#"{{"spaces":[{{"name":"a","relay":"b","secret":"v1.nope"}},{{"name":"Good","relay":"https://clip.example.com","secret":"{}"}}]}}"#,
            good.spaces[0].secret()
        );
        std::fs::write(&path, &json).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.spaces, good.spaces);

        save(&path, &loaded).unwrap();
        let aside: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.to_string_lossy().contains("cli.json.corrupt-"))
            .collect();
        assert_eq!(aside.len(), 1, "{aside:?}");
        assert_eq!(std::fs::read_to_string(&aside[0]).unwrap(), json);
        // Only once.
        save(&path, &loaded).unwrap();
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}
