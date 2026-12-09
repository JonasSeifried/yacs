//! Listens to the relay's event stream while Spotlight or Settings is open,
//! so Spotlight shows new clips as they come and Settings hears that an
//! invite was used: for the active space, and for the space Settings' Invite
//! panel shows if that's another one. Nothing is kept open while the app sits in the tray, and
//! clips are only downloaded when Spotlight shows them.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::async_runtime::JoinHandle;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::Notify;
use yacs_client::Error;
use yacs_core::api::ChannelEvent;

use crate::state::{AppState, SpaceClient};
use crate::windows;

const RETRY_MIN: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(60);
/// Relays before 0.2.0 have no event stream; look again now and then, in
/// case the relay was updated (and whenever Spotlight opens, see `wake`).
const OLD_RELAY_RETRY: Duration = Duration::from_secs(10 * 60);

#[derive(Default)]
pub struct Live {
    /// One listener per space listened to, by `Space::id`.
    tasks: Mutex<HashMap<String, JoinHandle<()>>>,
    wake: Arc<Notify>,
}

/// The spaces to listen to: the active one while a window is open, and the
/// one Settings' Invite panel shows while Settings is open. At most two
/// streams, whatever the number of spaces.
pub fn wanted_streams(
    active: Option<&str>,
    any_open: bool,
    invite_space: Option<&str>,
    settings_open: bool,
) -> BTreeSet<String> {
    let mut wanted = BTreeSet::new();
    if let (Some(active), true) = (active, any_open) {
        wanted.insert(active.to_owned());
    }
    if let (Some(invite), true) = (invite_space, settings_open) {
        wanted.insert(invite.to_owned());
    }
    wanted
}

/// The spaces changed (one may have a new token or relay): listen afresh.
pub fn restart(app: &AppHandle) {
    reconcile(app, true);
}

/// The active space or the Invite panel's space changed.
pub fn follow(app: &AppHandle) {
    reconcile(app, false);
}

/// A window opened: listen, or retry now if a listener is waiting to
/// reconnect (the relay was down or too old a moment ago).
pub fn resume(app: &AppHandle) {
    reconcile(app, false);
    app.state::<Live>().wake.notify_waiters();
}

/// A window closed: stop listening to what's no longer shown.
pub fn pause_if_hidden(app: &AppHandle) {
    reconcile(app, false);
}

fn reconcile(app: &AppHandle, replace: bool) {
    let state = app.state::<AppState>();
    let invite = state.invite_space.lock().expect("lock poisoned").clone();
    let wanted = wanted_streams(
        state.active().as_deref(),
        windows::any_open(app),
        invite.as_deref(),
        windows::settings_open(app),
    );
    let live = app.state::<Live>();
    let mut tasks = live.tasks.lock().expect("live lock poisoned");
    tasks.retain(|space, task| {
        let keep = !replace && wanted.contains(space);
        if !keep {
            task.abort();
        }
        keep
    });
    for space in wanted {
        if tasks.contains_key(&space) {
            continue;
        }
        let Some(client) = state.client_in(&space) else {
            continue;
        };
        let task = tauri::async_runtime::spawn(listen(app.clone(), client, live.wake.clone()));
        tasks.insert(space, task);
    }
}

/// Sleep for `duration`, or until `wake`.
async fn pause(wake: &Notify, duration: Duration) {
    let _ = tokio::time::timeout(duration, wake.notified()).await;
}

async fn listen(app: AppHandle, client: SpaceClient, wake: Arc<Notify>) {
    let mut retry = RETRY_MIN;
    loop {
        match client.client.events().await {
            Ok(mut events) => {
                let connected = Instant::now();
                // Anything could have changed while we weren't listening.
                changed(&app, &client.space);
                loop {
                    match events.next().await {
                        Ok(Some(event)) => handle(&app, &client.space, event),
                        Ok(None) => break,
                        Err(e) => {
                            tracing::info!(error = %e, "live updates interrupted");
                            break;
                        }
                    }
                }
                // A stream that stays up is healthy; one that keeps dropping
                // right away backs off like a failed connect.
                if connected.elapsed() > RETRY_MAX {
                    retry = RETRY_MIN;
                }
            }
            Err(Error::Server { status: 404, .. }) => {
                tracing::info!("relay has no live updates (older than 0.2.0)");
                pause(&wake, OLD_RELAY_RETRY).await;
                retry = RETRY_MIN;
                continue;
            }
            Err(e) => tracing::info!(error = %e, "can't connect for live updates"),
        }
        pause(&wake, retry).await;
        retry = (retry * 2).min(RETRY_MAX);
    }
}

fn handle(app: &AppHandle, space: &str, event: ChannelEvent) {
    let state = app.state::<AppState>();
    match event {
        ChannelEvent::Deleted { id } => state
            .clips
            .lock()
            .expect("clip cache lock poisoned")
            .remove(space, &id),
        ChannelEvent::Cleared => state
            .clips
            .lock()
            .expect("clip cache lock poisoned")
            .clear_space(space),
        ChannelEvent::InviteUsed { slot } => {
            let used = InviteUsed {
                space: space.to_owned(),
                slot,
            };
            let _ = app.emit_to(windows::SETTINGS, windows::EVENT_INVITE_USED, used);
            return;
        }
        // The clips didn't change; Settings lists the links.
        ChannelEvent::DropChanged { .. } => {
            let changed = ClipsChanged {
                space: space.to_owned(),
            };
            let _ = app.emit_to(windows::SETTINGS, windows::EVENT_LINKS_CHANGED, changed);
            return;
        }
        ChannelEvent::Added { .. } | ChannelEvent::Other => {}
    }
    changed(app, space);
}

/// `clips-changed` and `links-changed`: which space's clips or links changed.
#[derive(Clone, Serialize)]
struct ClipsChanged {
    space: String,
}

/// `invite-used`: which space's invite, by its slot.
#[derive(Clone, Serialize)]
struct InviteUsed {
    space: String,
    slot: String,
}

/// Spotlight re-lists when it's shown anyway, so only an open one is told.
fn changed(app: &AppHandle, space: &str) {
    if windows::spotlight_open(app) {
        let changed = ClipsChanged {
            space: space.to_owned(),
        };
        let _ = app.emit_to(windows::SPOTLIGHT, windows::EVENT_CLIPS_CHANGED, changed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listens_to_at_most_the_shown_space_and_the_invited_one() {
        let ids = |w: BTreeSet<String>| w.into_iter().collect::<Vec<_>>();
        assert!(wanted_streams(Some("a"), false, Some("b"), false).is_empty());
        assert_eq!(ids(wanted_streams(Some("a"), true, None, true)), ["a"]);
        assert_eq!(
            ids(wanted_streams(Some("a"), true, Some("b"), true)),
            ["a", "b"]
        );
        assert_eq!(ids(wanted_streams(Some("a"), true, Some("a"), true)), ["a"]);
        // The Invite panel only listens while Settings shows it.
        assert_eq!(
            ids(wanted_streams(Some("a"), true, Some("b"), false)),
            ["a"]
        );
        assert_eq!(ids(wanted_streams(None, true, Some("b"), true)), ["b"]);
    }
}
