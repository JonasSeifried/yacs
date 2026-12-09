//! Everything the webviews can ask the Rust side to do. Errors are plain
//! strings because they're shown to the user as-is.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::ipc::{Channel, Response};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_autostart::ManagerExt;
use yacs_client::spaces::{Accepted, DEFAULT_SPACE_NAME, Link, Space, Spaces, clean_name};
use yacs_client::{Client, LocalFiles, PUBLIC_RELAY, stream_of};
use yacs_core::api::{ClipMeta, ServerConfig, SpaceLimits};
use yacs_core::{Clip, ClipItem, Pairing, Stream, StreamFile};

use crate::clipboard::{Copied, CopiedFiles, LocalFile};
use crate::clips::{self, ClipView, Entry};
use crate::state::{AppState, client_for};
use crate::transfers::{self, Direction, FolderSink, Transfer, Transfers};
use crate::update::{self, Updates};
use crate::{cli, clipboard, codes, hotkey, live, pairing, windows};

pub type CmdResult<T> = Result<T, String>;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// The space in use; `None` until this computer starts or joins one.
    space: Option<SpaceStatus>,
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

#[derive(Serialize)]
pub struct SpaceStatus {
    name: String,
    relay: String,
}

#[tauri::command]
pub fn status(app: AppHandle, state: State<'_, AppState>) -> Status {
    let settings = state.settings().clone();
    let space = state
        .client()
        .and(state.spaces().current().map(|s| SpaceStatus {
            name: s.name.clone(),
            relay: s.relay.clone(),
        }));
    Status {
        space,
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

/// Start a new space with a random key on `server_url`, once the relay
/// accepts it. Nothing is saved if that fails.
#[tauri::command]
pub async fn create_space(
    app: AppHandle,
    state: State<'_, AppState>,
    server_url: String,
    token: Option<String>,
    name: Option<String>,
) -> CmdResult<()> {
    let pairing = Pairing::generate().map_err(|e| e.to_string())?;
    let connected = pairing::connect(&server_url, token.as_deref(), pairing.clone()).await?;
    let name = name.as_deref().unwrap_or(DEFAULT_SPACE_NAME);
    let space = Space::new(name, &connected.relay, &pairing);
    use_space(&app, &state, space, connected)
}

/// Join the space in an invite link, or behind a code (on `relay`, the free
/// relay if none), from another device, once its relay accepts it. Nothing
/// is saved if that fails.
#[tauri::command]
pub async fn join_space(
    app: AppHandle,
    state: State<'_, AppState>,
    link: String,
    relay: Option<String>,
) -> CmdResult<()> {
    let joining = if yacs_core::looks_like_code(&link) {
        let code: yacs_core::Code = link.parse().map_err(|e: yacs_core::Error| e.to_string())?;
        let relay = relay
            .map(|r| r.trim().to_owned())
            .filter(|r| !r.is_empty())
            .unwrap_or_else(|| PUBLIC_RELAY.to_owned());
        let device_name = state.settings().device_name.clone();
        let invite = yacs_client::join_with_code(&relay, &code, &device_name)
            .await
            .map_err(|e| e.to_string())?;
        Accepted {
            relay,
            pairing: invite.pairing(),
            token: invite.token.clone(),
            name: clean_name(&invite.space_name),
            inviter: clean_name(&invite.inviter),
        }
    } else {
        let link = Link::parse(&link).map_err(|e| {
            format!("{e}. Copy one on a computer in the space from Settings → Invite a device…")
        })?;
        link.accept().await.map_err(|e| e.to_string())?
    };
    let connected = pairing::connect(
        &joining.relay,
        joining.token.as_deref(),
        joining.pairing.clone(),
    )
    .await?;
    let name = joining.name.as_deref().unwrap_or(DEFAULT_SPACE_NAME);
    let space = Space::new(name, &connected.relay, &joining.pairing);
    use_space(&app, &state, space, connected)
}

fn use_space(
    app: &AppHandle,
    state: &AppState,
    space: Space,
    connected: pairing::Connected,
) -> CmdResult<()> {
    app.state::<Transfers>().cancel();
    codes::stop(app);
    {
        let mut spaces = state.spaces();
        let mut next = spaces.clone();
        next.set_current(space, connected.token);
        state.spaces_file.save(&next).map_err(|e| e.to_string())?;
        *spaces = next;
    }
    state.set_client(Some(connected.client));
    live::restart(app);
    let _ = app.emit(windows::EVENT_STATUS_CHANGED, ());
    Ok(())
}

/// This computer's own name for the space in use. Returns the name as saved.
#[tauri::command]
pub fn rename_space(app: AppHandle, state: State<'_, AppState>, name: String) -> CmdResult<String> {
    let name = {
        let mut spaces = state.spaces();
        let (next, name) = state.spaces_file.update(&spaces, |next| {
            next.rename_current(&name)
                .ok_or_else(|| "the name can't be empty".to_owned())
        })?;
        *spaces = next;
        name
    };
    let _ = app.emit(windows::EVENT_STATUS_CHANGED, ());
    Ok(name)
}

/// Forget the space in use on this computer. Its clips stay on the relay for
/// its other devices.
#[tauri::command]
pub fn leave_space(app: AppHandle, state: State<'_, AppState>) -> CmdResult<()> {
    let client = {
        let mut spaces = state.spaces();
        let mut next = spaces.clone();
        next.leave_current();
        state.spaces_file.save(&next).map_err(|e| e.to_string())?;
        *spaces = next;
        client_for(&spaces)
    };
    app.state::<Transfers>().cancel();
    codes::stop(&app);
    state.set_client(client);
    live::restart(&app);
    let _ = app.emit(windows::EVENT_STATUS_CHANGED, ());
    Ok(())
}

/// The `yacs` command on this computer saves its spaces in this app's file,
/// so a space joined, left or renamed there is here too. Called when
/// Spotlight or Settings opens, rather than watching the file: until then,
/// the app may still listen to the space it was in.
pub fn reread_spaces(app: &AppHandle) {
    let state = app.state::<AppState>();
    let known = state.spaces().clone();
    if let Some(spaces) = state.spaces_file.reread(&known) {
        adopt_spaces(app, spaces);
    }
}

/// Switches to the space in use in `next` if that's another one (or the
/// relay's token changed); a new name only needs the windows told.
fn adopt_spaces(app: &AppHandle, next: Spaces) {
    let state = app.state::<AppState>();
    let in_use = |spaces: &Spaces| {
        spaces.current().map(|space| {
            let token = spaces.token(&space.relay).map(str::to_owned);
            (space.pairing().ok(), space.relay.clone(), token)
        })
    };
    let switched = {
        let mut spaces = state.spaces();
        if *spaces == next {
            return;
        }
        let switched = in_use(&spaces) != in_use(&next);
        *spaces = next;
        switched.then(|| client_for(&spaces))
    };
    if let Some(client) = switched {
        tracing::info!("the yacs command changed the space in use");
        app.state::<Transfers>().cancel();
        codes::stop(app);
        state.set_client(client);
        live::restart(app);
    }
    let _ = app.emit(windows::EVENT_STATUS_CHANGED, ());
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

fn client(state: &AppState) -> CmdResult<Arc<Client>> {
    state
        .client()
        .ok_or_else(|| "this computer isn't in a space yet".into())
}

#[tauri::command]
pub async fn server_config(state: State<'_, AppState>) -> CmdResult<ServerConfig> {
    client(&state)?.config().await.map_err(|e| e.to_string())
}

/// What the space may do; `None` from relays before 0.5.0.
#[tauri::command]
pub async fn space_limits(state: State<'_, AppState>) -> CmdResult<Option<SpaceLimits>> {
    client(&state)?.limits().await.map_err(|e| e.to_string())
}

/// Newest first. Also forgets cached clips that expired or were deleted.
#[tauri::command]
pub async fn list_clips(state: State<'_, AppState>) -> CmdResult<Vec<ClipMeta>> {
    let listed = client(&state)?.list().await.map_err(|e| e.to_string())?;
    state
        .clips
        .lock()
        .expect("clip cache lock poisoned")
        .retain_listed(&listed);
    Ok(listed)
}

async fn load(state: &AppState, id: &str) -> CmdResult<Arc<Entry>> {
    clips::load(&*client(state)?, &state.clips, id)
        .await?
        .ok_or_else(|| "this clip expired or was deleted".into())
}

/// Decrypted, for the preview. `None` if it's gone from the relay.
#[tauri::command]
pub async fn get_clip(state: State<'_, AppState>, id: String) -> CmdResult<Option<ClipView>> {
    let entry = clips::load(&*client(&state)?, &state.clips, &id).await?;
    Ok(entry.as_deref().map(ClipView::from))
}

/// The clip's image as raw bytes, which reach the webview as an `ArrayBuffer`.
#[tauri::command]
pub async fn clip_image(state: State<'_, AppState>, id: String) -> CmdResult<Response> {
    let entry = load(&state, &id).await?;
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
    id: String,
    plain: Option<bool>,
) -> CmdResult<bool> {
    let entry = load(&state, &id).await?;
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
        if let Some(tops) = downloaded(&state, &id, stream) {
            tauri::async_runtime::spawn_blocking(move || clipboard::write_files(&tops))
                .await
                .map_err(|e| e.to_string())??;
            return Ok(true);
        }
        let empty = entry.clip.empty_folders();
        download(
            &app,
            client(&state)?,
            id,
            stream.clone(),
            empty,
            dir.clone(),
        )?;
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
    id: String,
) -> CmdResult<String> {
    let entry = load(&state, &id).await?;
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
    ids: Vec<String>,
) -> CmdResult<()> {
    let mut entries = Vec::with_capacity(ids.len());
    for id in &ids {
        entries.push(load(&state, id).await?);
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
fn downloaded(state: &AppState, id: &str, stream: &Stream) -> Option<Vec<PathBuf>> {
    let saved = state
        .downloaded
        .lock()
        .expect("lock poisoned")
        .get(id)?
        .clone();
    let intact = saved.files.len() == stream.files.len()
        && saved
            .files
            .iter()
            .zip(&stream.files)
            .all(|(path, file)| std::fs::metadata(path).is_ok_and(|m| m.len() == file.size));
    intact.then_some(saved.tops)
}

fn download(
    app: &AppHandle,
    client: Arc<Client>,
    id: String,
    stream: Stream,
    empty: Vec<String>,
    dir: PathBuf,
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
        Direction::Download,
        label.clone(),
        stream.total(),
        move |reporter, cancel| async move {
            let mut sink = FolderSink::new(&dir, &stream.files)?;
            let progress = |done, total| reporter.report(done, total);
            let fetched = tokio::select! {
                fetched = client.fetch_stream(&id, &stream, &mut sink, &progress) => {
                    fetched.map_err(|e| format!("Downloading {label} failed: {e}"))
                }
                () = cancel.notified() => Err("Download cancelled.".into()),
            };
            if let Err(e) = fetched {
                sink.discard();
                return Err(e);
            }
            let saved = sink.finish(&empty)?;
            let tops = saved.tops.clone();
            let state = handle.state::<AppState>();
            state
                .downloaded
                .lock()
                .expect("lock poisoned")
                .insert(id, saved);
            tauri::async_runtime::spawn_blocking(move || clipboard::write_files(&tops))
                .await
                .map_err(|e| e.to_string())??;
            Ok(format!("Saved {label} to Downloads and copied {them}."))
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
    ttl_secs: u64,
    on_progress: Channel<SendProgress>,
) -> CmdResult<Sent> {
    let client = client(&state)?;
    let config = client.config().await.map_err(|e| e.to_string())?;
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
                let limits = client.limits().await.map_err(|e| e.to_string())?;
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
        &client,
        &state.clips,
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

fn upload(
    app: &AppHandle,
    client: Arc<Client>,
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
        Direction::Upload,
        label.clone(),
        total,
        move |reporter, cancel| async move {
            let progress = |done, total| reporter.report(done, total);
            let sent = client
                .push_stream(&clip, sources, Some(ttl), &progress, cancel.notified())
                .await;
            let meta = sent.map_err(|e| match e {
                yacs_client::Error::Cancelled => "Upload cancelled.".to_owned(),
                e => format!("Sending {label} failed: {e}"),
            })?;
            let state = handle.state::<AppState>();
            state
                .clips
                .lock()
                .expect("clip cache lock poisoned")
                .insert(Entry { meta, clip });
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
    let ttl = app.state::<AppState>().settings().default_ttl_secs;
    let sent = send_clipboard(app.clone(), app.state(), ttl, Channel::new(|_| Ok(()))).await?;
    Ok(match sent.clip {
        Some(_) => Done::Sent,
        None => Done::Transferring,
    })
}

/// Tray: copy the newest clip, as the relay lists it right now.
pub async fn copy_newest_from_tray(app: &AppHandle) -> CmdResult<Done> {
    let newest = list_clips(app.state())
        .await?
        .into_iter()
        .next()
        .ok_or("There are no clips yet.")?;
    Ok(
        match copy_clip(app.clone(), app.state(), newest.id, None).await? {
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
pub async fn delete_clip(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    client(&state)?
        .delete(&id)
        .await
        .map_err(|e| e.to_string())?;
    state
        .clips
        .lock()
        .expect("clip cache lock poisoned")
        .remove(&id);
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

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Invite {
    url: String,
    /// `data:image/svg+xml` URL of the QR code.
    qr: String,
    warning: Option<String>,
    /// Where the relay keeps it: `invite-used` events name it.
    slot: String,
}

/// For "Invite a device" (QR code and link): a new one-time invite on the
/// relay, for a day. Only made on request.
#[tauri::command]
pub async fn invite(state: State<'_, AppState>) -> CmdResult<Invite> {
    let client = client(&state)?;
    let (relay, name) = {
        let spaces = state.spaces();
        let space = spaces
            .current()
            .ok_or("this computer isn't in a space yet")?;
        (space.relay.clone(), space.name.clone())
    };
    let device_name = state.settings().device_name.clone();
    let secret = client
        .invite(&name, &device_name)
        .await
        .map_err(|e| e.to_string())?;
    let link = pairing::invite(&relay, &secret);
    let svg = qrcode::QrCode::new(&link.url)
        .map_err(|e| e.to_string())?
        .render::<qrcode::render::svg::Color>()
        .min_dimensions(240, 240)
        .quiet_zone(true)
        .build();
    let qr = format!(
        "data:image/svg+xml,{}",
        url::form_urlencoded::byte_serialize(svg.as_bytes())
            .collect::<String>()
            .replace('+', "%20")
    );
    Ok(Invite {
        url: link.url,
        qr,
        warning: link.warning,
        slot: secret.slot().to_string(),
    })
}

/// Takes back an invite nobody got the link of, e.g. when the panel closes.
#[tauri::command]
pub async fn revoke_invite(state: State<'_, AppState>, slot: String) -> CmdResult<()> {
    let slot: yacs_core::InviteSlot = slot.parse().map_err(|e: yacs_core::Error| e.to_string())?;
    client(&state)?
        .revoke_invite(&slot)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Shows codes in the Invite panel until one is used or `stop_code`; they
/// arrive as `invite-code` events.
#[tauri::command]
pub fn start_code(app: AppHandle) -> CmdResult<()> {
    codes::start(&app)
}

#[tauri::command]
pub fn stop_code(app: AppHandle) {
    codes::stop(&app);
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
