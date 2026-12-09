//! Joining, starting, renaming and leaving spaces, and inviting to them.

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};
use yacs_client::PUBLIC_RELAY;
use yacs_client::spaces::{Accepted, DEFAULT_SPACE_NAME, Link, Space, Spaces, clean_name};
use yacs_core::Pairing;

use super::{CmdResult, client_in};
use crate::state::{AppState, SpaceClient, client_for};
use crate::transfers::Transfers;
use crate::{codes, live, pairing, windows};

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
    let client = SpaceClient::new(&space, connected.client);
    {
        let mut spaces = state.spaces();
        let mut next = spaces.clone();
        next.set_current(space, connected.token);
        state.spaces_file.save(&next).map_err(|e| e.to_string())?;
        *spaces = next;
    }
    switch_space(app, Some(client));
    Ok(())
}

/// Makes `client`'s space the one in use: what was running for the old one
/// stops, live updates follow, and the windows hear about it.
fn switch_space(app: &AppHandle, client: Option<SpaceClient>) {
    app.state::<Transfers>().cancel();
    codes::stop(app);
    app.state::<AppState>().set_client(client);
    live::restart(app);
    let _ = app.emit(windows::EVENT_STATUS_CHANGED, ());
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
    switch_space(&app, client);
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
    match switched {
        Some(client) => {
            tracing::info!("the yacs command changed the space in use");
            switch_space(app, client);
        }
        None => {
            let _ = app.emit(windows::EVENT_STATUS_CHANGED, ());
        }
    }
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
