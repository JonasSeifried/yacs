use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use yacs_client::Client;
use yacs_client::spaces::{Space, Spaces};
use yacs_core::api::ClipMeta;

use crate::clips::{CACHE_BYTES, ClipCache};
use crate::settings::{Settings, SettingsFile};
use crate::spaces::SpacesFile;

pub struct AppState {
    pub settings_file: SettingsFile,
    pub spaces_file: SpacesFile,
    settings: Mutex<Settings>,
    spaces: Mutex<Spaces>,
    /// A client for each space, by `Space::id`, and which space Spotlight
    /// shows (and the tray uses).
    clients: Mutex<Clients>,
    /// Decrypted clips, by space (see `ClipCache`).
    pub clips: Mutex<ClipCache>,
    /// Where big files were downloaded to, by space and clip id, so copying
    /// the clip again doesn't download them again, even after switching
    /// spaces and back. Kept while the space's relay lists the clip
    /// (`retain_downloaded`).
    pub downloaded: Mutex<HashMap<(String, String), crate::transfers::Saved>>,
    /// Why the saved hotkey couldn't be registered, shown in Settings.
    pub hotkey_error: Mutex<Option<String>>,
    /// The space Settings shows an Invite panel for, which live updates
    /// listen to as well (to hear that its link was used).
    pub invite_space: Mutex<Option<String>>,
    /// The newest clip id each space's relay listed, and when: for the dots
    /// on spaces with new clips (`commands::unseen_spaces`).
    pub newest: Mutex<HashMap<String, (Instant, Option<String>)>>,
}

#[derive(Default)]
struct Clients {
    by_space: HashMap<String, SpaceClient>,
    active: Option<String>,
}

impl AppState {
    /// Reads settings and spaces. Broken spaces are logged and treated as
    /// none, so the user can simply join again (which keeps the file aside,
    /// see `SpacesFile::save`).
    pub fn load(config_dir: &Path) -> Self {
        let settings_file = SettingsFile::new(config_dir);
        let settings = settings_file.load();
        let spaces_file = SpacesFile::new(config_dir);
        let spaces = spaces_file.load().unwrap_or_else(|e| {
            tracing::warn!(error = %e, "can't read the spaces");
            Spaces::default()
        });
        let clients = Clients {
            by_space: clients_for(&spaces),
            active: resolve_active(&spaces, settings.active_space.as_deref()),
        };

        Self {
            settings_file,
            spaces_file,
            settings: Mutex::new(settings),
            spaces: Mutex::new(spaces),
            clients: Mutex::new(clients),
            clips: Mutex::new(ClipCache::new(CACHE_BYTES)),
            downloaded: Mutex::default(),
            hotkey_error: Mutex::new(None),
            invite_space: Mutex::new(None),
            newest: Mutex::default(),
        }
    }

    pub fn settings(&self) -> MutexGuard<'_, Settings> {
        self.settings.lock().expect("settings lock poisoned")
    }

    pub fn spaces(&self) -> MutexGuard<'_, Spaces> {
        self.spaces.lock().expect("spaces lock poisoned")
    }

    fn clients(&self) -> MutexGuard<'_, Clients> {
        self.clients.lock().expect("client lock poisoned")
    }

    /// For the active space, if there is one.
    pub fn client(&self) -> Option<SpaceClient> {
        let clients = self.clients();
        clients
            .active
            .as_ref()
            .and_then(|id| clients.by_space.get(id))
            .cloned()
    }

    /// For the space with this `Space::id`, if this computer is in it.
    pub fn client_in(&self, space: &str) -> Option<SpaceClient> {
        self.clients().by_space.get(space).cloned()
    }

    /// The active space's `Space::id`.
    pub fn active(&self) -> Option<String> {
        self.clients().active.clone()
    }

    /// The spaces changed (`guard` holds them, as saved): new clients, and
    /// the active space stays if it's still there. Returns the active space
    /// as it is now.
    pub fn spaces_changed(&self, spaces: &Spaces) -> Option<String> {
        let active = {
            let mut clients = self.clients();
            clients.by_space = clients_for(spaces);
            clients.active = resolve_active(spaces, clients.active.as_deref());
            clients.active.clone()
        };
        let ids: Vec<String> = spaces.spaces.iter().map(Space::id).collect();
        self.downloaded
            .lock()
            .expect("lock poisoned")
            .retain(|(space, _), _| ids.contains(space));
        active
    }

    /// Makes `space` the active one (after `resolve_active`) and forgets the
    /// other spaces' clips. Where their big files were saved stays (a few
    /// paths), so switching back doesn't download them again.
    pub fn set_active(&self, space: Option<String>) {
        self.clients().active.clone_from(&space);
        self.clips
            .lock()
            .expect("clip cache lock poisoned")
            .retain_space(space.as_deref());
    }

    /// `space`'s relay just listed `listed`: where clips it no longer lists
    /// (expired, deleted) were saved is forgotten.
    pub fn retain_downloaded(&self, space: &str, listed: &[ClipMeta]) {
        self.downloaded
            .lock()
            .expect("lock poisoned")
            .retain(|(s, id), _| s != space || listed.iter().any(|m| &m.id == id));
    }
}

/// A client and the space it's for, which work that outlives a switch
/// (a download, an upload) holds on to.
#[derive(Clone)]
pub struct SpaceClient {
    /// `Space::id`.
    pub space: String,
    pub client: Arc<Client>,
}

impl SpaceClient {
    pub fn new(space: &Space, client: Client) -> Self {
        Self {
            space: space.id(),
            client: Arc::new(client),
        }
    }
}

/// A client for every space whose relay URL is valid.
fn clients_for(spaces: &Spaces) -> HashMap<String, SpaceClient> {
    spaces
        .spaces
        .iter()
        .filter_map(|space| {
            let pairing = space.pairing().ok()?;
            let token = spaces.token(&space.relay).map(str::to_owned);
            let client = Client::new(&space.relay, token, pairing)
                .inspect_err(|e| tracing::warn!(error = %e, "stored relay URL is invalid"))
                .ok()?;
            Some((space.id(), SpaceClient::new(space, client)))
        })
        .collect()
}

/// The space to show: `wanted` if this computer is still in it, else the
/// first one; `None` without spaces.
pub fn resolve_active(spaces: &Spaces, wanted: Option<&str>) -> Option<String> {
    let ids: Vec<String> = spaces.spaces.iter().map(Space::id).collect();
    wanted
        .filter(|w| ids.iter().any(|id| id == w))
        .map(str::to_owned)
        .or_else(|| ids.into_iter().next())
}

#[cfg(test)]
mod tests {
    use yacs_core::{ChannelId, ChannelKey, Pairing};

    use super::*;

    fn space(n: u8) -> Space {
        let pairing = Pairing {
            channel_id: ChannelId::from_bytes([n; 32]),
            key: ChannelKey::from_bytes([n; 32]),
        };
        Space::new("S", "https://clip.example.com", &pairing)
    }

    #[test]
    fn the_active_space_stays_while_it_exists() {
        let mut spaces = Spaces::default();
        assert_eq!(resolve_active(&spaces, Some("x")), None);
        let (a, b) = (space(1), space(2));
        spaces.add(a.clone(), None);
        spaces.add(b.clone(), None);
        assert_eq!(resolve_active(&spaces, None), Some(a.id()));
        assert_eq!(resolve_active(&spaces, Some(&b.id())), Some(b.id()));
        // Left elsewhere: back to the first.
        assert_eq!(
            resolve_active(&spaces, Some("0011223344556677")),
            Some(a.id())
        );
    }

    fn saved(name: &str) -> crate::transfers::Saved {
        let path = std::path::PathBuf::from(name);
        crate::transfers::Saved {
            files: vec![path.clone()],
            tops: vec![path],
        }
    }

    fn listed(id: &str) -> ClipMeta {
        ClipMeta {
            id: id.into(),
            created_at_ms: 0,
            expires_at_ms: 0,
            size: 0,
            chunked: true,
        }
    }

    #[test]
    fn downloads_are_remembered_across_switches_while_listed() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::load(dir.path());
        let (a, b) = (space(1), space(2));
        let mut spaces = Spaces::default();
        spaces.add(a.clone(), None);
        spaces.add(b.clone(), None);
        state.spaces_changed(&spaces);
        let known = |space: &Space, id: &str| {
            state
                .downloaded
                .lock()
                .unwrap()
                .contains_key(&(space.id(), id.to_owned()))
        };
        {
            let mut downloaded = state.downloaded.lock().unwrap();
            downloaded.insert((a.id(), "1".into()), saved("one"));
            downloaded.insert((a.id(), "2".into()), saved("two"));
            downloaded.insert((b.id(), "3".into()), saved("three"));
        }

        // A → B → A: A's files aren't downloaded again.
        state.set_active(Some(b.id()));
        state.set_active(Some(a.id()));
        assert!(known(&a, "1") && known(&a, "2") && known(&b, "3"));

        // A's relay no longer lists clip 2: only A's records go.
        state.retain_downloaded(&a.id(), &[listed("1")]);
        assert!(known(&a, "1") && !known(&a, "2") && known(&b, "3"));

        // B left: its records go.
        spaces.remove(spaces.index_of(&b.id()).unwrap());
        state.spaces_changed(&spaces);
        assert!(known(&a, "1") && !known(&b, "3"));
    }
}
