//! Joining, starting, renaming and leaving spaces, and inviting to them.

use serde::Serialize;
use std::collections::BTreeMap;
use tauri::{AppHandle, Emitter, Manager, State};
use yacs_client::PUBLIC_RELAY;

use yacs_client::spaces::{
    Accepted, DEFAULT_SPACE_NAME, Link, LinkError, NEW_SPACE_NAME, Space, Spaces, clean_name,
};
use yacs_core::Pairing;

use super::{CmdResult, client_in};
use crate::settings::seen_after_showing;
use crate::state::{AppState, resolve_active};
use crate::transfers::Transfers;
use crate::{codes, live, pairing, unseen, windows};

/// Start a new space with a random key on `server_url`, once the relay
/// accepts it, and show it. Nothing is saved if that fails. Resolves to its
/// `Space::id`.
#[tauri::command]
pub async fn create_space(
    app: AppHandle,
    state: State<'_, AppState>,
    server_url: String,
    token: Option<String>,
    name: Option<String>,
) -> CmdResult<String> {
    let pairing = Pairing::generate().map_err(|e| e.to_string())?;
    let connected = pairing::connect(&server_url, token.as_deref(), pairing.clone()).await?;
    let first = state.spaces().spaces.is_empty();
    let name = name.as_deref().unwrap_or(if first {
        DEFAULT_SPACE_NAME
    } else {
        NEW_SPACE_NAME
    });
    let space = Space::new(name, &connected.relay, &pairing);
    add_space(&app, &state, space, connected)
}

/// Join the space in an invite link, or behind a code (on `relay`, the free
/// relay if none), from another device, once its relay accepts it. Nothing
/// is saved if that fails. It's added to the others and shown; resolves to
/// its `Space::id`.
#[tauri::command]
pub async fn join_space(
    app: AppHandle,
    state: State<'_, AppState>,
    link: String,
    relay: Option<String>,
) -> CmdResult<String> {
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
        let link = Link::parse(&link).map_err(|e| match e {
            LinkError::ShareLink => format!("{e}. Open it in a browser to download what it holds."),
            e => {
                format!("{e}. Copy one on a computer in the space from Settings → Invite a device…")
            }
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
    add_space(&app, &state, space, connected)
}

/// Adds the space after the others (or updates it, if this computer is in
/// it already) and shows it.
fn add_space(
    app: &AppHandle,
    state: &AppState,
    space: Space,
    connected: pairing::Connected,
) -> CmdResult<String> {
    let id = space.id();
    {
        let mut spaces = state.spaces();
        let (next, _) = state.spaces_file.update(&spaces, |next| {
            Ok::<_, String>(next.add(space, connected.token))
        })?;
        *spaces = next;
        state.spaces_changed(&spaces);
    }
    live::restart(app);
    show_space(app, Some(id.clone()));
    Ok(id)
}

/// Shows the space with this `Space::id` in Spotlight (the tray uses it too),
/// or the first one if it's gone. Transfers and codes for other spaces keep
/// running; live updates follow.
fn show_space(app: &AppHandle, space: Option<String>) {
    let state = app.state::<AppState>();
    let space = resolve_active(&state.spaces(), space.as_deref());
    state.set_active(space.clone());
    {
        let mut settings = state.settings();
        if settings.active_space != space {
            settings.active_space = space;
            if let Err(e) = state.settings_file.save(&settings) {
                tracing::warn!(error = %e, "can't save the space shown");
            }
        }
    }
    live::follow(app);
    let _ = app.emit(windows::EVENT_STATUS_CHANGED, ());
}

/// Spotlight's switcher (⌘1–⌘9) and Settings: show this space.
#[tauri::command]
pub fn switch_space(app: AppHandle, state: State<'_, AppState>, space: String) -> CmdResult<()> {
    if state.spaces().index_of(&space).is_none() {
        return Err("this computer isn't in that space anymore".into());
    }
    show_space(&app, Some(space));
    Ok(())
}

/// This computer's own name for a space. Returns the name as saved.
#[tauri::command]
pub fn rename_space(
    app: AppHandle,
    state: State<'_, AppState>,
    space: String,
    name: String,
) -> CmdResult<String> {
    let name = {
        let mut spaces = state.spaces();
        let (next, name) = state.spaces_file.update(&spaces, |next| {
            let i = next
                .index_of(&space)
                .ok_or("this computer isn't in that space anymore")?;
            next.rename(i, &name)
                .ok_or_else(|| "the name can't be empty".to_owned())
        })?;
        *spaces = next;
        name
    };
    let _ = app.emit(windows::EVENT_STATUS_CHANGED, ());
    Ok(name)
}

/// Forget a space on this computer. Its clips stay on the relay for its
/// other devices. A transfer or codes for it stop; if it was shown, the
/// first space is shown instead.
#[tauri::command]
pub fn leave_space(app: AppHandle, state: State<'_, AppState>, space: String) -> CmdResult<()> {
    {
        let mut spaces = state.spaces();
        let (next, _) = state.spaces_file.update(&spaces, |next| {
            let i = next
                .index_of(&space)
                .ok_or("this computer isn't in that space anymore")?;
            Ok::<_, String>(next.remove(i))
        })?;
        *spaces = next;
        state.spaces_changed(&spaces);
    }
    forget(&app, &space);
    live::restart(&app);
    show_space(&app, state.active());
    Ok(())
}

/// Gives the space a new key and channel on its relay, in its place and
/// under its name, and clears the old channel: everyone has to be invited
/// again, which is how someone is taken out of a space. Resolves to the new
/// space's `Space::id`.
#[tauri::command]
pub async fn reset_space(
    app: AppHandle,
    state: State<'_, AppState>,
    space: String,
) -> CmdResult<String> {
    let (old, token) = {
        let spaces = state.spaces();
        let i = spaces
            .index_of(&space)
            .ok_or("this computer isn't in that space anymore")?;
        let old = spaces.spaces[i].clone();
        let token = spaces.token(&old.relay).map(str::to_owned);
        (old, token)
    };
    let (new, connected) = pairing::reset(&old, token.as_deref()).await?;
    pairing::carry_premium(&old, &new, token.as_deref()).await;
    let id = new.id();
    let shown = state.active().as_deref() == Some(space.as_str());
    {
        let mut spaces = state.spaces();
        let (next, _) = state.spaces_file.update(&spaces, |next| {
            let i = next
                .index_of(&space)
                .ok_or("this computer left that space meanwhile")?;
            next.replace(i, new);
            if let Some(token) = connected.token {
                next.tokens.insert(next.spaces[i].relay.clone(), token);
            }
            Ok::<_, String>(())
        })?;
        *spaces = next;
        state.spaces_changed(&spaces);
    }
    forget(&app, &space);
    tauri::async_runtime::spawn(async move {
        if let Err(e) = pairing::clear_old(&old, token).await {
            tracing::warn!(error = %e, "can't clear the space that was reset");
        }
    });
    live::restart(&app);
    show_space(
        &app,
        if shown {
            Some(id.clone())
        } else {
            state.active()
        },
    );
    Ok(id)
}

/// What ran for a space this computer is no longer in.
fn forget(app: &AppHandle, space: &str) {
    app.state::<Transfers>().cancel_for(space);
    codes::stop_for(app, space);
    let state = app.state::<AppState>();
    let mut invite = state.invite_space.lock().expect("lock poisoned");
    if invite.as_deref() == Some(space) {
        *invite = None;
    }
    state.newest.lock().expect("lock poisoned").remove(space);
}

/// Settings opened or closed the Invite panel of a space: while it's open,
/// live updates listen to that space too, to hear that its link was used.
#[tauri::command]
pub fn watch_invites(app: AppHandle, state: State<'_, AppState>, space: Option<String>) {
    *state.invite_space.lock().expect("lock poisoned") = space;
    live::follow(&app);
}

/// The spaces not shown that have clips newer than the last ones seen
/// there, for the dots in Spotlight's switcher.
#[tauri::command]
pub async fn unseen_spaces(state: State<'_, AppState>) -> CmdResult<Vec<String>> {
    let active = state.active();
    let others: Vec<_> = {
        let spaces = state.spaces();
        spaces
            .spaces
            .iter()
            .map(Space::id)
            .filter(|id| Some(id) != active.as_ref())
            .filter_map(|id| state.client_in(&id))
            .collect()
    };
    let mut seen = state.settings().seen.clone();
    let before = seen.clone();
    let dots = unseen::unseen(others, &state.newest, &mut seen).await;
    if seen != before {
        save_seen(&state, |all| {
            for (space, id) in seen {
                all.entry(space).or_insert(id);
            }
        });
    }
    Ok(dots)
}

/// The shown space listed `newest`: its clips up to there are seen.
pub(super) fn listed_shown(state: &AppState, space: &str, newest: Option<&str>) {
    let seen = state.settings().seen.get(space).cloned();
    if let Some(next) = seen_after_showing(newest, seen.as_deref()) {
        save_seen(state, |all| {
            all.insert(space.to_owned(), next);
        });
    }
}

/// Changes what was seen, without spaces this computer has left.
fn save_seen(state: &AppState, change: impl FnOnce(&mut BTreeMap<String, String>)) {
    let ids: Vec<String> = state.spaces().spaces.iter().map(Space::id).collect();
    let mut settings = state.settings();
    change(&mut settings.seen);
    settings.seen.retain(|space, _| ids.contains(space));
    if let Err(e) = state.settings_file.save(&settings) {
        tracing::warn!(error = %e, "can't save which clips were seen");
    }
}

/// The `yacs` command on this computer saves its spaces in this app's file,
/// so a space joined, left or renamed there is here too. Called when
/// Spotlight or Settings opens, rather than watching the file: until then,
/// the app may still listen to a space that was left.
pub fn reread_spaces(app: &AppHandle) {
    let state = app.state::<AppState>();
    // Held from reading the file until memory has what it read, so a space
    // joined here meanwhile (saved under this lock) isn't dropped again.
    let (changed, left) = {
        let mut spaces = state.spaces();
        let Some(next) = state.spaces_file.reread(&spaces) else {
            return;
        };
        match adopt_spaces(&state, &mut spaces, next) {
            Some(adopted) => adopted,
            None => return,
        }
    };
    if changed {
        tracing::info!("the yacs command changed the spaces");
        for space in &left {
            forget(app, space);
        }
        live::restart(app);
        show_space(app, state.active());
    } else {
        let _ = app.emit(windows::EVENT_STATUS_CHANGED, ());
    }
}

/// Takes the spaces `yacs` saved into `spaces` (the locked ones): new
/// clients if a space, relay or token changed, which the caller follows by
/// showing the first space if the shown one is gone; a new name only needs
/// the windows told. `None` if nothing changed; else whether connections
/// did, and the spaces left.
fn adopt_spaces(
    state: &AppState,
    spaces: &mut Spaces,
    next: Spaces,
) -> Option<(bool, Vec<String>)> {
    let connections = |spaces: &Spaces| {
        let mut all: Vec<_> = spaces
            .spaces
            .iter()
            .map(|space| {
                let token = spaces.token(&space.relay).map(str::to_owned);
                (space.id(), space.relay.clone(), token)
            })
            .collect();
        all.sort();
        all
    };
    if *spaces == next {
        return None;
    }
    let changed = connections(spaces) != connections(&next);
    let left: Vec<String> = spaces
        .spaces
        .iter()
        .map(Space::id)
        .filter(|id| next.index_of(id).is_none())
        .collect();
    *spaces = next;
    if changed {
        state.spaces_changed(spaces);
    }
    Some((changed, left))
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
pub async fn invite(state: State<'_, AppState>, space: String) -> CmdResult<Invite> {
    let client = client_in(&state, &space)?;
    let (relay, name) = {
        let spaces = state.spaces();
        let space = spaces
            .index_of(&space)
            .map(|i| &spaces.spaces[i])
            .ok_or("this computer isn't in that space anymore")?;
        (space.relay.clone(), space.name.clone())
    };
    let device_name = state.settings().device_name.clone();
    let secret = client
        .client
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
pub async fn revoke_invite(
    state: State<'_, AppState>,
    space: String,
    slot: String,
) -> CmdResult<()> {
    let slot: yacs_core::InviteSlot = slot.parse().map_err(|e: yacs_core::Error| e.to_string())?;
    client_in(&state, &space)?
        .client
        .revoke_invite(&slot)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Shows codes in the Invite panel until one is used or `stop_code`; they
/// arrive as `invite-code` events.
#[tauri::command]
pub fn start_code(app: AppHandle, space: String) -> CmdResult<()> {
    codes::start(&app, &space)
}

#[tauri::command]
pub fn stop_code(app: AppHandle) {
    codes::stop(&app);
}
