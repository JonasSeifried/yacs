//! Premium in a space's Settings: upgrading, moving and removing it with a
//! premium key pasted there. The key is never stored; it's only sent to the
//! relay's premium routes (see `yacs_client::premium`).

use serde::Serialize;
use tauri::State;
use yacs_client::spaces::Spaces;
use yacs_core::api::PremiumStatus;

use super::{CmdResult, client_in};
use crate::state::AppState;

/// What a premium key upgrades, as Settings shows it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PremiumView {
    id: String,
    spaces: u32,
    until_ms: Option<u64>,
    /// Revoked or past its end: its spaces are free.
    ended: bool,
    /// Oldest first.
    attached: Vec<PremiumSpace>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PremiumSpace {
    /// [`yacs_core::ChannelId::space_id`].
    id: String,
    /// This computer's name for it, if it's in it.
    name: Option<String>,
    /// The space whose Settings asked.
    this: bool,
}

/// `status` with the names of the spaces this computer is in on `relay`.
fn view(status: PremiumStatus, spaces: &Spaces, relay: &str, this: &str) -> PremiumView {
    let named: Vec<(String, String)> = spaces
        .spaces
        .iter()
        .filter(|s| s.relay == relay)
        .filter_map(|s| Some((s.pairing().ok()?.channel_id.space_id(), s.name.clone())))
        .collect();
    PremiumView {
        id: status.id,
        spaces: status.spaces,
        until_ms: status.until_ms,
        ended: status.ended,
        attached: status
            .attached
            .into_iter()
            .map(|id| PremiumSpace {
                name: named.iter().find(|(i, _)| *i == id).map(|(_, n)| n.clone()),
                this: id == this,
                id,
            })
            .collect(),
    }
}

/// The space's relay, space id and channel id.
fn space_of(state: &AppState, space: &str) -> CmdResult<(String, String, yacs_core::ChannelId)> {
    let client = client_in(state, space)?.client;
    let channel = client.pairing().channel_id;
    Ok((client.relay().to_owned(), channel.space_id(), channel))
}

fn shown(state: &AppState, status: PremiumStatus, relay: &str, this: &str) -> PremiumView {
    view(status, &state.spaces(), relay, this)
}

/// What `key` upgrades, asked from the space `space`'s relay.
#[tauri::command]
pub async fn premium_status(
    state: State<'_, AppState>,
    space: String,
    key: String,
) -> CmdResult<PremiumView> {
    let (relay, this, _) = space_of(&state, &space)?;
    let status = yacs_client::premium_status(&relay, &key)
        .await
        .map_err(|e| e.to_string())?;
    Ok(shown(&state, status, &relay, &this))
}

/// Upgrades the space with `key`, moving premium from the key's space
/// with the space id `from` if given.
#[tauri::command]
pub async fn upgrade_space(
    state: State<'_, AppState>,
    space: String,
    key: String,
    from: Option<String>,
) -> CmdResult<PremiumView> {
    let (relay, this, channel) = space_of(&state, &space)?;
    let status = yacs_client::upgrade(&relay, &key, &channel, from.as_deref())
        .await
        .map_err(|e| e.to_string())?;
    Ok(shown(&state, status, &relay, &this))
}

/// Takes premium from the key's space with the space id `target`, or else
/// this one.
#[tauri::command]
pub async fn downgrade_space(
    state: State<'_, AppState>,
    space: String,
    key: String,
    target: Option<String>,
) -> CmdResult<PremiumView> {
    let (relay, this, _) = space_of(&state, &space)?;
    let target = target.unwrap_or_else(|| this.clone());
    let status = yacs_client::downgrade(&relay, &key, &target)
        .await
        .map_err(|e| e.to_string())?;
    Ok(shown(&state, status, &relay, &this))
}

#[cfg(test)]
mod tests {
    use yacs_client::spaces::Space;
    use yacs_core::Pairing;

    use super::*;

    #[test]
    fn names_the_spaces_this_computer_is_in_on_that_relay() {
        let relay = "https://relay.example";
        let (a, b) = (Pairing::generate().unwrap(), Pairing::generate().unwrap());
        let mut spaces = Spaces::default();
        spaces.add(Space::new("Home", relay, &a), None);
        // The same channel on another relay is another space.
        spaces.add(Space::new("Elsewhere", "https://other.example", &b), None);
        let (ta, tb) = (a.channel_id.space_id(), b.channel_id.space_id());
        let status = PremiumStatus {
            id: "k_1".into(),
            spaces: 2,
            until_ms: None,
            ended: false,
            attached: vec![ta.clone(), tb.clone()],
        };
        let view = view(status, &spaces, relay, &ta);
        assert_eq!(view.attached[0].name.as_deref(), Some("Home"));
        assert!(view.attached[0].this);
        assert_eq!(view.attached[1].name, None);
        assert!(!view.attached[1].this);
    }
}
