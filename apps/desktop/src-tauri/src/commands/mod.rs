//! Everything the webviews can ask the Rust side to do. Errors are plain
//! strings because they're shown to the user as-is.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::ipc::{Channel, Response};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_autostart::ManagerExt;
use yacs_client::{LocalFiles, stream_of};
use yacs_core::api::{ClipMeta, ServerConfig, SpaceLimits};
use yacs_core::{Clip, ClipItem, Stream, StreamFile};

use crate::clipboard::{Copied, CopiedFiles, LocalFile};
use crate::clips::{self, ClipView, Entry};
use crate::state::{AppState, SpaceClient};
use crate::transfers::{self, Direction, FolderSink, Transfer, Transfers};
use crate::update::{self, Updates};
use crate::{cli, clipboard, hotkey, prefetch, windows};

mod links;
mod premium;
mod spaces;

pub use links::*;
pub use premium::*;
pub use spaces::*;

pub type CmdResult<T> = Result<T, String>;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// The space shown; `None` until this computer starts or joins one.
    space: Option<SpaceStatus>,
    /// Every space this computer is in, in the user's order.
    spaces: Vec<SpaceStatus>,
    device_name: String,
    hotkey: String,
    hotkey_error: Option<String>,
    /// Wayland: bind the command in the desktop instead of recording a hotkey.
    manual_shortcut: Option<hotkey::ManualShortcut>,
    ignore_hotkey_in_fullscreen: bool,
    hide_after_use: bool,
    default_ttl_secs: u64,
    autostart: bool,
    /// `macos`, `windows`, `linux`: lets the UI show ⌘ vs Ctrl.
    os: &'static str,
    version: String,
    /// A newer release that's ready to install.
    update: Option<String>,
    /// The version being installed right now (from the tray, say).
    update_installing: Option<String>,
    /// Why the last install failed.
    update_error: Option<String>,
    cli: cli::CliStatus,
}

#[derive(Clone, Serialize)]
pub struct SpaceStatus {
    /// `Space::id`, which every command for the space takes.
    id: String,
    name: String,
    relay: String,
}

#[tauri::command]
pub fn status(app: AppHandle, state: State<'_, AppState>) -> Status {
    let settings = state.settings().clone();
    let active = state.active();
    let spaces: Vec<SpaceStatus> = state
        .spaces()
        .spaces
        .iter()
        .map(|s| SpaceStatus {
            id: s.id(),
            name: s.name.clone(),
            relay: s.relay.clone(),
        })
        .filter(|s| state.client_in(&s.id).is_some())
        .collect();
    let space = spaces
        .iter()
        .find(|s| Some(&s.id) == active.as_ref())
        .cloned();
    Status {
        space,
        spaces,
        device_name: settings.device_name,
        hotkey: settings.hotkey,
        hotkey_error: state.hotkey_error.lock().expect("lock poisoned").clone(),
        manual_shortcut: hotkey::manual(),
        ignore_hotkey_in_fullscreen: settings.ignore_hotkey_in_fullscreen,
        hide_after_use: settings.hide_after_use,
        default_ttl_secs: settings.default_ttl_secs,
        autostart: app.autolaunch().is_enabled().unwrap_or(false),
        os: std::env::consts::OS,
        version: app.package_info().version.to_string(),
        update: app.state::<Updates>().available(),
        update_installing: app.state::<Updates>().installing(),
        update_error: app.state::<Updates>().error(),
        cli: cli::status(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Preferences {
    device_name: String,
    hotkey: String,
    ignore_hotkey_in_fullscreen: bool,
    hide_after_use: bool,
    default_ttl_secs: u64,
    autostart: bool,
}

#[tauri::command]
pub fn save_preferences(
    app: AppHandle,
    state: State<'_, AppState>,
    preferences: Preferences,
) -> CmdResult<()> {
    let device_name = preferences.device_name.trim().to_owned();
    if device_name.is_empty() {
        return Err("device name can't be empty".into());
    }
    if preferences.default_ttl_secs == 0 {
        return Err("expiry must be greater than zero".into());
    }

    let old_hotkey = state.settings().hotkey.clone();
    hotkey::replace(&app, &old_hotkey, &preferences.hotkey)?;
    *state.hotkey_error.lock().expect("lock poisoned") = None;

    let autolaunch = app.autolaunch();
    if autolaunch.is_enabled().unwrap_or(false) != preferences.autostart {
        let toggled = if preferences.autostart {
            autolaunch.enable()
        } else {
            autolaunch.disable()
        };
        toggled.map_err(|e| format!("couldn't change launch at login: {e}"))?;
    }

    {
        let mut settings = state.settings();
        settings.device_name = device_name;
        settings.hotkey = preferences.hotkey;
        settings.ignore_hotkey_in_fullscreen = preferences.ignore_hotkey_in_fullscreen;
        settings.hide_after_use = preferences.hide_after_use;
        settings.default_ttl_secs = preferences.default_ttl_secs;
        state
            .settings_file
            .save(&settings)
            .map_err(|e| e.to_string())?;
    }
    let _ = app.emit(windows::EVENT_STATUS_CHANGED, ());
    Ok(())
}

fn client(state: &AppState) -> CmdResult<SpaceClient> {
    state
        .client()
        .ok_or_else(|| "this computer isn't in a space yet".into())
}

/// The client for the space with this `Space::id`: the windows name the
/// space they show with every request, so a reply for the space they showed
/// before a switch never mixes into the next one.
fn client_in(state: &AppState, space: &str) -> CmdResult<SpaceClient> {
    state
        .client_in(space)
        .ok_or_else(|| "this computer isn't in that space anymore".into())
}

#[tauri::command]
pub async fn server_config(state: State<'_, AppState>, space: String) -> CmdResult<ServerConfig> {
    client_in(&state, &space)?
        .client
        .config()
        .await
        .map_err(|e| e.to_string())
}

/// What the space may do; `None` from relays before 0.5.0.
#[tauri::command]
pub async fn space_limits(
    state: State<'_, AppState>,
    space: String,
) -> CmdResult<Option<SpaceLimits>> {
    client_in(&state, &space)?
        .client
        .limits()
        .await
        .map_err(|e| e.to_string())
}

#[derive(Serialize)]
pub struct Listed {
    /// The space listed, so a window that switched since can drop it.
    space: String,
    clips: Vec<ClipMeta>,
    /// The clips to load right away (see `prefetch::plan`); their big files
    /// are fetched into the cache meanwhile.
    eager: Vec<String>,
}

/// Newest first. Also forgets cached clips that expired or were deleted,
/// and starts fetching the newest ones ahead (`prefetch`).
#[tauri::command]
pub async fn list_clips(
    app: AppHandle,
    state: State<'_, AppState>,
    space: String,
) -> CmdResult<Listed> {
    let client = client_in(&state, &space)?;
    let listed = client.client.list().await.map_err(|e| e.to_string())?;
    state
        .clips
        .lock()
        .expect("clip cache lock poisoned")
        .retain_listed(&client.space, &listed);
    state.retain_downloaded(&client.space, &listed);
    if state.active().as_deref() == Some(space.as_str()) {
        let newest = listed.iter().map(|m| m.id.as_str()).max();
        spaces::listed_shown(&state, &space, newest);
    }
    // Only for Spotlight on screen: a hidden one lists too (live updates,
    // the tray), and shouldn't pull every new clip down meanwhile.
    let eager = if windows::spotlight_showing(&app) {
        let planned = prefetch::plan(&listed);
        prefetch::schedule(&app, &client, &planned);
        planned.iter().map(|m| m.id.clone()).collect()
    } else {
        Vec::new()
    };
    Ok(Listed {
        space,
        clips: listed,
        eager,
    })
}

async fn load(state: &AppState, space: &str, id: &str) -> CmdResult<Arc<Entry>> {
    let client = client_in(state, space)?;
    clips::load(&client.client, &state.clips, &client.space, id)
        .await?
        .ok_or_else(|| "this clip expired or was deleted".into())
}

/// Decrypted, for the preview. `None` if it's gone from the relay.
#[tauri::command]
pub async fn get_clip(
    state: State<'_, AppState>,
    space: String,
    id: String,
) -> CmdResult<Option<ClipView>> {
    let client = client_in(&state, &space)?;
    let entry = clips::load(&client.client, &state.clips, &client.space, &id).await?;
    Ok(entry.as_deref().map(ClipView::from))
}

/// The clip's image as raw bytes, which reach the webview as an `ArrayBuffer`.
#[tauri::command]
pub async fn clip_image(
    state: State<'_, AppState>,
    space: String,
    id: String,
) -> CmdResult<Response> {
    let entry = load(&state, &space, &id).await?;
    let image = entry.image().ok_or("this clip has no image")?;
    Ok(Response::new(image.to_vec()))
}

/// Put every format of the clip on the clipboard. Files are saved to
/// Downloads first and go on the clipboard as files. Returns `false` when
/// they're big and download in the background first (see `transfers`); they
/// go on the clipboard once they're in.
///
/// `plain`: just the text, without its formatting (for apps that paste
/// formatted text badly). A clip without text is copied as usual.
#[tauri::command]
pub async fn copy_clip(
    app: AppHandle,
    state: State<'_, AppState>,
    space: String,
    id: String,
    plain: Option<bool>,
) -> CmdResult<bool> {
    let client = client_in(&state, &space)?;
    let entry = clips::load(&client.client, &state.clips, &client.space, &id)
        .await?
        .ok_or("this clip expired or was deleted")?;
    let text = entry.clip.items.iter().find_map(|item| match item {
        ClipItem::Text(text) => Some(text.clone()),
        _ => None,
    });
    if let (Some(true), Some(text), false) = (plain, text, entry.has_files()) {
        tauri::async_runtime::spawn_blocking(move || clipboard::write(&[ClipItem::Text(text)]))
            .await
            .map_err(|e| e.to_string())??;
        return Ok(true);
    }
    let downloads = match entry.has_files() {
        true => Some(
            app.path()
                .download_dir()
                .map_err(|e| format!("can't find the Downloads folder: {e}"))?,
        ),
        false => None,
    };
    if let (Some(stream), Some(dir)) = (stream_of(&entry.clip), &downloads) {
        if let Some(tops) = downloaded(&state, &client.space, &id, stream) {
            tauri::async_runtime::spawn_blocking(move || clipboard::write_files(&tops))
                .await
                .map_err(|e| e.to_string())??;
            return Ok(true);
        }
        // Fetched ahead: copied out of the cache, no download.
        if let Some(saved) = prefetch::take(&app, &client.space, &id, dir).await {
            keep_and_copy(&app, &client.space, &id, saved).await?;
            return Ok(true);
        }
        // Still being fetched ahead: that fetch is the download.
        let ahead = prefetch::claim(&app, &client.space, &id);
        if ahead.is_none()
            && let Some(saved) = prefetch::take(&app, &client.space, &id, dir).await
        {
            // It finished just now.
            keep_and_copy(&app, &client.space, &id, saved).await?;
            return Ok(true);
        }
        let empty = entry.clip.empty_folders();
        if let Err(e) = download(
            &app,
            client,
            id,
            stream.clone(),
            empty,
            dir.clone(),
            ahead.clone(),
        ) {
            // Another transfer runs: nothing waits for the fetch after all.
            if let Some(job) = &ahead {
                prefetch::unclaim(job);
            }
            return Err(e);
        }
        return Ok(false);
    }
    tauri::async_runtime::spawn_blocking(move || match downloads {
        Some(dir) => clipboard::write_files(&clipboard::save_files(&entry.clip.items, &dir)?),
        None => clipboard::write(&entry.clip.items),
    })
    .await
    .map_err(|e| e.to_string())??;
    Ok(true)
}

/// Saves the clip's image to Downloads as a file, without touching the
/// clipboard; resolves to where it went. For images copied as pictures (a
/// phone's screenshot, say), which `copy_clip` puts on the clipboard as such.
#[tauri::command]
pub async fn save_clip_image(
    app: AppHandle,
    state: State<'_, AppState>,
    space: String,
    id: String,
) -> CmdResult<String> {
    let entry = load(&state, &space, &id).await?;
    let dir = app
        .path()
        .download_dir()
        .map_err(|e| format!("can't find the Downloads folder: {e}"))?;
    let path = tauri::async_runtime::spawn_blocking(move || {
        let image = entry
            .clip
            .items
            .iter()
            .find_map(|item| match item {
                ClipItem::Image(image) => Some(image),
                _ => None,
            })
            .ok_or("this clip has no image")?;
        let name = clipboard::image_file_name(&image.mime, &entry.clip.device_name);
        clipboard::save_bytes(&name, &image.data, &dir)
    })
    .await
    .map_err(|e| e.to_string())??;
    Ok(path.display().to_string())
}

/// Shows a file this app saved in Finder or Explorer. Only files right in
/// Downloads: the path comes from the webview.
#[tauri::command]
pub fn reveal_file(app: AppHandle, path: String) -> CmdResult<()> {
    let refused = || "only files in Downloads can be shown".to_string();
    let downloads = app
        .path()
        .download_dir()
        .map_err(|e| format!("can't find the Downloads folder: {e}"))?;
    let downloads = std::fs::canonicalize(downloads).map_err(|_| refused())?;
    let path = std::fs::canonicalize(path).map_err(|_| refused())?;
    if !path.is_file() || path.parent() != Some(downloads.as_path()) {
        return Err(refused());
    }
    clipboard::reveal(&path)
}

/// Several clips at once, in the order given: their files, or their text a
/// line apart (see `clipboard::combine`).
#[tauri::command]
pub async fn copy_clips(
    app: AppHandle,
    state: State<'_, AppState>,
    space: String,
    ids: Vec<String>,
) -> CmdResult<()> {
    let mut entries = Vec::with_capacity(ids.len());
    for id in &ids {
        entries.push(load(&state, &space, id).await?);
    }
    let downloads = app.path().download_dir();
    tauri::async_runtime::spawn_blocking(move || {
        let clips: Vec<&Clip> = entries.iter().map(|e| &e.clip).collect();
        let items = clipboard::combine(&clips)?;
        if items.iter().all(clipboard::is_folder_part) {
            let dir = downloads.map_err(|e| format!("can't find the Downloads folder: {e}"))?;
            let mut paths = clipboard::save_files(&items, &dir)?;
            // The same file in two clips is saved once: put it on once.
            let mut seen = std::collections::HashSet::new();
            paths.retain(|p| seen.insert(p.clone()));
            clipboard::write_files(&paths)
        } else {
            clipboard::write(&items)
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

/// What to put on the clipboard for the clip's big files, if they were
/// downloaded before and are all still there.
fn downloaded(state: &AppState, space: &str, id: &str, stream: &Stream) -> Option<Vec<PathBuf>> {
    let saved = state
        .downloaded
        .lock()
        .expect("lock poisoned")
        .get(&(space.to_owned(), id.to_owned()))?
        .clone();
    let intact = saved.files.len() == stream.files.len()
        && saved
            .files
            .iter()
            .zip(&stream.files)
            .all(|(path, file)| std::fs::metadata(path).is_ok_and(|m| m.len() == file.size));
    intact.then_some(saved.tops)
}

/// Remembers where clip `id`'s big files were saved, and puts them on the
/// clipboard.
async fn keep_and_copy(
    app: &AppHandle,
    space: &str,
    id: &str,
    saved: transfers::Saved,
) -> CmdResult<()> {
    let tops = saved.tops.clone();
    app.state::<AppState>()
        .downloaded
        .lock()
        .expect("lock poisoned")
        .insert((space.to_owned(), id.to_owned()), saved);
    tauri::async_runtime::spawn_blocking(move || clipboard::write_files(&tops))
        .await
        .map_err(|e| e.to_string())?
}

/// For the space `client` is for, even if Spotlight switches meanwhile.
/// With `ahead`, the clip is being fetched ahead already: its progress is
/// this download's, and its files are copied once it's done (downloaded
/// as usual if it failed).
fn download(
    app: &AppHandle,
    client: SpaceClient,
    id: String,
    stream: Stream,
    empty: Vec<String>,
    dir: PathBuf,
    ahead: Option<Arc<prefetch::Job>>,
) -> CmdResult<Transfer> {
    let label = transfers::label(stream.files.iter().map(|f| f.name.as_str()));
    let them = if transfers::roots(stream.files.iter().map(|f| f.name.as_str())).len() == 1 {
        "it"
    } else {
        "them"
    };
    let handle = app.clone();
    transfers::start(
        app,
        &client.space.clone(),
        Direction::Download,
        label.clone(),
        stream.total(),
        move |reporter, cancel| async move {
            let done = format!("Saved {label} to Downloads and copied {them}.");
            if let Some(job) = ahead {
                let total = stream.total();
                let finished = job.finished();
                let mut finished = std::pin::pin!(finished);
                let mut tick = tokio::time::interval(Duration::from_millis(250));
                loop {
                    tokio::select! {
                        () = &mut finished => break,
                        () = cancel.notified() => {
                            job.cancel();
                            return Err("Download cancelled.".into());
                        }
                        _ = tick.tick() => reporter.report(job.done(), total),
                    }
                }
                if let Some(saved) = prefetch::take(&handle, &client.space, &id, &dir).await {
                    keep_and_copy(&handle, &client.space, &id, saved).await?;
                    return Ok(done);
                }
            }
            let mut sink = FolderSink::new(&dir, &stream.files)?;
            let progress = |done, total| reporter.report(done, total);
            let fetched = tokio::select! {
                fetched = client.client.fetch_stream(&id, &stream, &mut sink, &progress) => {
                    fetched.map_err(|e| format!("Downloading {label} failed: {e}"))
                }
                () = cancel.notified() => Err("Download cancelled.".into()),
            };
            if let Err(e) = fetched {
                sink.discard();
                return Err(e);
            }
            let saved = sink.finish(&empty)?;
            keep_and_copy(&handle, &client.space, &id, saved).await?;
            Ok(done)
        },
    )
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Sent {
    /// Sent already.
    clip: Option<ClipView>,
    /// Big files: uploading in the background (see `transfers`).
    upload: Option<Transfer>,
    /// What wasn't sent, e.g. symbolic links in a copied folder.
    note: Option<String>,
}

/// Encrypt and upload what's on the clipboard right now.
#[tauri::command]
pub async fn send_clipboard(
    app: AppHandle,
    state: State<'_, AppState>,
    space: String,
    ttl_secs: u64,
    on_progress: Channel<SendProgress>,
) -> CmdResult<Sent> {
    let client = client_in(&state, &space)?;
    let config = client.client.config().await.map_err(|e| e.to_string())?;
    let copied = tauri::async_runtime::spawn_blocking(clipboard::read)
        .await
        .map_err(|e| e.to_string())??;
    let device_name = state.settings().device_name.clone();
    let ttl = Duration::from_secs(ttl_secs.max(1));
    let (items, note) = match copied {
        Copied::Items(items) => (items, None),
        Copied::Files(copied) => {
            let note = copied.note();
            let extra = copied.extra_items();
            let CopiedFiles { files, .. } = copied;
            let total: u64 = files.iter().map(|f| f.size).sum();
            if config.accounts.is_some() {
                let limits = client.client.limits().await.map_err(|e| e.to_string())?;
                if let Some(max) = limits.and_then(|l| l.max_clip_bytes)
                    && total > max
                {
                    return Err(clipboard::files_over_plan(&files, max));
                }
            }
            let limit = config.inline_file_limit();
            if total > limit {
                let Some(chunked) = &config.chunked else {
                    return Err(clipboard::files_too_big(&files, limit));
                };
                let mut stream = Stream::new(stream_files(&files)).map_err(|e| e.to_string())?;
                stream.chunk_size = chunked.chunk_size();
                let clip = Clip {
                    created_at_ms: clips::now_ms(),
                    device_name,
                    items: std::iter::once(ClipItem::Stream(stream))
                        .chain(extra)
                        .collect(),
                };
                let upload = upload(&app, client, clip, files, ttl, note.clone())?;
                return Ok(Sent {
                    clip: None,
                    upload: Some(upload),
                    note,
                });
            }
            let mut items =
                tauri::async_runtime::spawn_blocking(move || clipboard::read_files(files))
                    .await
                    .map_err(|e| e.to_string())??;
            items.extend(extra);
            (items, note)
        }
    };
    let progress = reporter(on_progress);
    let entry = clips::send(
        &client.client,
        &state.clips,
        &client.space,
        device_name,
        items,
        ttl,
        Some(progress),
    )
    .await?;
    Ok(Sent {
        clip: Some(ClipView::from(&*entry)),
        upload: None,
        note,
    })
}

#[derive(Clone, Serialize)]
pub struct SendProgress {
    done: u64,
    total: u64,
}

/// Progress to Spotlight, ten times a second at most (and when it's done).
fn reporter(channel: Channel<SendProgress>) -> Arc<dyn Fn(u64, u64) + Send + Sync> {
    let last = std::sync::Mutex::new(None::<std::time::Instant>);
    Arc::new(move |done, total| {
        let mut last = last.lock().expect("lock poisoned");
        if done < total && last.is_some_and(|t| t.elapsed() < Duration::from_millis(100)) {
            return;
        }
        *last = Some(std::time::Instant::now());
        let _ = channel.send(SendProgress { done, total });
    })
}

fn stream_files(files: &[LocalFile]) -> Vec<StreamFile> {
    files
        .iter()
        .map(|f| StreamFile {
            name: f.name.clone(),
            mime: f.mime.clone(),
            size: f.size,
        })
        .collect()
}

/// To the space `client` is for, even if Spotlight switches meanwhile.
fn upload(
    app: &AppHandle,
    client: SpaceClient,
    clip: Clip,
    files: Vec<LocalFile>,
    ttl: Duration,
    note: Option<String>,
) -> CmdResult<Transfer> {
    let label = transfers::label(files.iter().map(|f| f.name.as_str()));
    let total = files.iter().map(|f| f.size).sum();
    let sources = LocalFiles::new(files.into_iter().map(|f| (f.path, f.size)).collect());
    let handle = app.clone();
    transfers::start(
        app,
        &client.space.clone(),
        Direction::Upload,
        label.clone(),
        total,
        move |reporter, cancel| async move {
            let progress = |done, total| reporter.report(done, total);
            let sent = client
                .client
                .push_stream(&clip, sources, Some(ttl), &progress, cancel.notified())
                .await;
            let meta = sent.map_err(|e| match e {
                yacs_client::Error::Cancelled => "Upload cancelled.".to_owned(),
                e => format!("Sending {label} failed: {e}"),
            })?;
            // Its files are on this computer: never fetched ahead.
            prefetch::sent(&handle, &client.space, &meta.id);
            let state = handle.state::<AppState>();
            state
                .clips
                .lock()
                .expect("clip cache lock poisoned")
                .insert(&client.space, Entry { meta, clip });
            Ok(match note {
                Some(note) => format!("Sent {label}. {note}"),
                None => format!("Sent {label}."),
            })
        },
    )
}

/// What a tray action did, for the menu bar.
pub enum Done {
    Sent,
    Copied,
    /// Big files: they move in the background (see `transfers`).
    Transferring,
}

/// Tray: send the clipboard with the default expiry, without Spotlight.
pub async fn send_from_tray(app: &AppHandle) -> CmdResult<Done> {
    let state = app.state::<AppState>();
    let ttl = state.settings().default_ttl_secs;
    let space = client(&state)?.space;
    let sent = send_clipboard(
        app.clone(),
        app.state(),
        space,
        ttl,
        Channel::new(|_| Ok(())),
    )
    .await?;
    Ok(match sent.clip {
        Some(_) => Done::Sent,
        None => Done::Transferring,
    })
}

/// Tray: copy the newest clip, as the relay lists it right now.
pub async fn copy_newest_from_tray(app: &AppHandle) -> CmdResult<Done> {
    let space = client(&app.state::<AppState>())?.space;
    let newest = list_clips(app.clone(), app.state(), space.clone())
        .await?
        .clips
        .into_iter()
        .next()
        .ok_or("There are no clips yet.")?;
    Ok(
        match copy_clip(app.clone(), app.state(), space, newest.id, None).await? {
            true => Done::Copied,
            false => Done::Transferring,
        },
    )
}

/// The big upload or download in progress, if any.
#[tauri::command]
pub fn transfer_status(app: AppHandle) -> Option<Transfer> {
    app.state::<Transfers>().current()
}

#[tauri::command]
pub fn cancel_transfer(app: AppHandle) {
    app.state::<Transfers>().cancel();
}

/// Deletes the clip on the relay, for every device.
#[tauri::command]
pub async fn delete_clip(state: State<'_, AppState>, space: String, id: String) -> CmdResult<()> {
    let client = client_in(&state, &space)?;
    client.client.delete(&id).await.map_err(|e| e.to_string())?;
    state
        .clips
        .lock()
        .expect("clip cache lock poisoned")
        .remove(&client.space, &id);
    Ok(())
}

/// Spotlight's expiry dropdown: the last choice becomes the default.
#[tauri::command]
pub fn set_default_ttl(app: AppHandle, state: State<'_, AppState>, ttl_secs: u64) -> CmdResult<()> {
    if ttl_secs == 0 {
        return Err("expiry must be greater than zero".into());
    }
    {
        let mut settings = state.settings();
        settings.default_ttl_secs = ttl_secs;
        state
            .settings_file
            .save(&settings)
            .map_err(|e| e.to_string())?;
    }
    // Only Settings needs to know; Spotlight made the change.
    let _ = app.emit_to(windows::SETTINGS, windows::EVENT_STATUS_CHANGED, ());
    Ok(())
}

/// Puts `yacs` on the PATH, in this computer's space (see `reread_spaces`).
/// May wait for macOS's admin password prompt.
#[tauri::command]
pub async fn install_cli(app: AppHandle) -> CmdResult<()> {
    let result = tauri::async_runtime::spawn_blocking(cli::install)
        .await
        .map_err(|e| e.to_string())?;
    let _ = app.emit(windows::EVENT_STATUS_CHANGED, ());
    result
}

#[tauri::command]
pub async fn uninstall_cli(app: AppHandle) -> CmdResult<()> {
    let result = tauri::async_runtime::spawn_blocking(cli::uninstall)
        .await
        .map_err(|e| e.to_string())?;
    let _ = app.emit(windows::EVENT_STATUS_CHANGED, ());
    result
}

/// Returns the new version, if there is one.
#[tauri::command]
pub async fn check_update(app: AppHandle) -> CmdResult<Option<String>> {
    update::check(&app).await
}

/// Restarts the app on success, so it only ever returns an error.
#[tauri::command]
pub async fn install_update(app: AppHandle) -> CmdResult<()> {
    update::install(&app).await
}

#[tauri::command]
pub fn hide_spotlight(app: AppHandle) {
    windows::hide_spotlight(&app);
}

#[tauri::command]
pub fn open_settings(app: AppHandle) {
    windows::show_settings(&app);
}

#[tauri::command]
pub fn hide_settings(app: AppHandle) {
    windows::hide_settings(&app);
}

/// While Settings records a shortcut (see `hotkey::pause`).
#[tauri::command]
pub fn pause_hotkey(app: AppHandle, state: State<'_, AppState>) {
    hotkey::pause(&app, &state.settings().hotkey);
}

#[tauri::command]
pub fn resume_hotkey(app: AppHandle, state: State<'_, AppState>) {
    let hotkey = state.settings().hotkey.clone();
    if let Err(e) = hotkey::resume(&app, &hotkey) {
        tracing::warn!(error = %e, "hotkey not registered again");
        *state.hotkey_error.lock().expect("lock poisoned") = Some(e);
        let _ = app.emit(windows::EVENT_STATUS_CHANGED, ());
    }
}
