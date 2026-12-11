//! Premium keys, and the spaces each one upgrades.
//!
//! The relay's owner makes and revokes keys (`/api/v1/admin/keys`);
//! whoever holds one attaches it to spaces (`/api/v1/premium`), up to its
//! number of spaces. A space attached to a live key (not revoked, not past
//! its end) is on the premium plan; everything else stays in
//! [`crate::accounts`]. Nothing is swept: a key that ends just stops
//! counting, and its spaces are free again on their next request.
//!
//! Kept in `{data dir}/keys.json`, apart from `accounts.json`, so a relay
//! rolled back to a version without premium neither trips over nor
//! rewrites it. Every change is saved before it's answered, and taken back
//! if that fails: a key shown once and then lost in a crash would be gone.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use yacs_core::api::{MAX_PREMIUM_NOTE, MAX_PREMIUM_SPACES, PremiumKeyInfo, PremiumStatus};
use yacs_core::{ChannelId, new_premium_key};

use crate::accounts::day;
use crate::persist;

const FILE: &str = "keys.json";
/// Attaches a key may make a day beyond its number of spaces: each move
/// starts the space it moves to on a fresh day's transfer.
pub const EXTRA_ATTACHES_PER_DAY: u32 = 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Key {
    /// Public: `k_` and 8 random bytes in hex.
    id: String,
    /// SHA-256 of the key, hex.
    hash: String,
    spaces: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    created_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    until_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revoked_ms: Option<u64>,
    /// Oldest first; only the first `spaces` count.
    #[serde(default)]
    attached: Vec<Attached>,
    /// Attaches on `attach_day` (days since 1970, UTC).
    #[serde(default)]
    attach_day: u64,
    #[serde(default)]
    attaches: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Attached {
    /// Hex channel id.
    channel: String,
    since_ms: u64,
}

impl Key {
    fn live(&self, now_ms: u64) -> bool {
        self.revoked_ms.is_none() && self.until_ms.is_none_or(|until| now_ms < until)
    }

    /// The channels it upgrades while it's live.
    fn counted(&self) -> impl Iterator<Item = &Attached> {
        self.attached.iter().take(self.spaces as usize)
    }

    fn info(&self) -> PremiumKeyInfo {
        PremiumKeyInfo {
            id: self.id.clone(),
            spaces: self.spaces,
            used: self.counted().count() as u32,
            note: self.note.clone(),
            created_ms: self.created_ms,
            until_ms: self.until_ms,
            revoked_ms: self.revoked_ms,
        }
    }

    fn status(&self, now_ms: u64) -> PremiumStatus {
        PremiumStatus {
            id: self.id.clone(),
            spaces: self.spaces,
            until_ms: self.until_ms,
            ended: !self.live(now_ms),
            attached: self
                .attached
                .iter()
                .filter_map(|a| channel_of(&a.channel))
                .map(|c| c.space_id())
                .collect(),
        }
    }

    fn attaches_today(&self, today: u64) -> u32 {
        if self.attach_day == today {
            self.attaches
        } else {
            0
        }
    }

    fn count_attach(&mut self, today: u64) {
        self.attaches = self.attaches_today(today) + 1;
        self.attach_day = today;
    }

    fn position(&self, channel: &ChannelId) -> Option<usize> {
        let hex = hex::encode(channel.as_bytes());
        self.attached.iter().position(|a| a.channel == hex)
    }
}

fn channel_of(hex: &str) -> Option<ChannelId> {
    let bytes: [u8; 32] = hex::decode(hex).ok()?.try_into().ok()?;
    Some(ChannelId::from_bytes(bytes))
}

fn hash(key: &str) -> String {
    hex::encode(Sha256::digest(key.trim().as_bytes()))
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct File {
    #[serde(default)]
    keys: Vec<Key>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum KeyError {
    /// No such key on this relay.
    Unknown,
    /// Revoked, or past its end.
    Ended,
    /// It upgrades as many spaces as it may.
    NoSlot,
    /// The space is premium with another key.
    TakenByOther,
    /// No space of this key has that space id.
    NoSuchSpace,
    /// Too many attaches today.
    TooManyMoves,
    BadRequest(&'static str),
    Save(String),
}

pub struct Keys {
    path: PathBuf,
    file: Mutex<File>,
    /// Serializes changes and their saves, so a change taken back after a
    /// failed save can't undo another one.
    changing: tokio::sync::Mutex<()>,
}

impl Keys {
    /// See [`persist::open`]: without a good backup, a damaged file stops
    /// the relay, since starting empty would end every key.
    pub async fn open(data_dir: &Path) -> io::Result<Self> {
        let path = data_dir.join(FILE);
        let file: File = persist::open(&path, "premium keys").await?;
        Ok(Self {
            path,
            file: Mutex::new(file),
            changing: tokio::sync::Mutex::new(()),
        })
    }

    fn file(&self) -> std::sync::MutexGuard<'_, File> {
        self.file.lock().expect("keys lock poisoned")
    }

    /// Changes the keys with `change`, saves, and answers with what it
    /// returned; nothing changes if it fails or the save does.
    async fn change<T>(
        &self,
        change: impl FnOnce(&mut File) -> Result<T, KeyError>,
    ) -> Result<T, KeyError> {
        let _changing = self.changing.lock().await;
        let (before, after, answer) = {
            let mut file = self.file();
            let before = file.clone();
            match change(&mut file) {
                Ok(answer) => (before, file.clone(), answer),
                // A refusal may come after part of the change was made.
                Err(e) => {
                    *file = before;
                    return Err(e);
                }
            }
        };
        if let Err(e) = persist::save(&self.path, &after, "premium keys").await {
            tracing::error!(error = %e, "can't save the premium keys");
            *self.file() = before;
            return Err(KeyError::Save(e.to_string()));
        }
        Ok(answer)
    }

    /// A new key for `spaces` spaces: the key itself (shown only now) and
    /// what the owner sees of it.
    pub async fn make(
        &self,
        spaces: u32,
        note: Option<String>,
        until_ms: Option<u64>,
        now_ms: u64,
    ) -> Result<(String, PremiumKeyInfo), KeyError> {
        if !(1..=MAX_PREMIUM_SPACES).contains(&spaces) {
            return Err(KeyError::BadRequest(
                "a premium key upgrades 1 to 100 spaces",
            ));
        }
        if until_ms.is_some_and(|until| until <= now_ms) {
            return Err(KeyError::BadRequest("that end date has passed"));
        }
        let note = note
            .map(|n| cut(n.trim(), MAX_PREMIUM_NOTE))
            .filter(|n| !n.is_empty());
        let secret = new_premium_key().map_err(|e| KeyError::Save(e.to_string()))?;
        let mut id = [0u8; 8];
        getrandom::fill(&mut id).map_err(|e| KeyError::Save(e.to_string()))?;
        let key = Key {
            id: format!("k_{}", hex::encode(id)),
            hash: hash(&secret),
            spaces,
            note,
            created_ms: now_ms,
            until_ms,
            revoked_ms: None,
            attached: Vec::new(),
            attach_day: 0,
            attaches: 0,
        };
        let info = key.info();
        self.change(|file| {
            file.keys.push(key);
            Ok(())
        })
        .await?;
        Ok((secret, info))
    }

    /// Every key, newest first.
    pub fn list(&self) -> Vec<PremiumKeyInfo> {
        let file = self.file();
        file.keys.iter().rev().map(Key::info).collect()
    }

    /// Ends a key for good. Its spaces keep their attachments, so nothing
    /// is lost if it's given back later, but they're free from now on.
    pub async fn revoke(&self, id: &str, now_ms: u64) -> Result<PremiumKeyInfo, KeyError> {
        self.change(|file| {
            let key = file
                .keys
                .iter_mut()
                .find(|k| k.id == id)
                .ok_or(KeyError::Unknown)?;
            key.revoked_ms.get_or_insert(now_ms);
            Ok(key.info())
        })
        .await
    }

    /// What `secret`'s holder sees of it.
    pub fn status(&self, secret: &str, now_ms: u64) -> Result<PremiumStatus, KeyError> {
        let file = self.file();
        let key = find(&file, secret).ok_or(KeyError::Unknown)?;
        Ok(file.keys[key].status(now_ms))
    }

    /// Upgrades `channel` with `secret`, taking the slot of the space
    /// with the space id `from` if given. Already upgraded by this key: nothing to do.
    pub async fn attach(
        &self,
        secret: &str,
        channel: &ChannelId,
        from: Option<&str>,
        now_ms: u64,
    ) -> Result<PremiumStatus, KeyError> {
        let today = day(now_ms);
        self.change(|file| {
            let index = find(file, secret).ok_or(KeyError::Unknown)?;
            let others = file
                .keys
                .iter()
                .enumerate()
                .any(|(i, k)| i != index && k.live(now_ms) && k.position(channel).is_some());
            let key = &mut file.keys[index];
            if !key.live(now_ms) {
                return Err(KeyError::Ended);
            }
            if key.position(channel).is_some() {
                return Ok(key.status(now_ms));
            }
            if others {
                return Err(KeyError::TakenByOther);
            }
            if key.attaches_today(today) >= key.spaces + EXTRA_ATTACHES_PER_DAY {
                return Err(KeyError::TooManyMoves);
            }
            if let Some(from) = from {
                let at = with_space_id(key, from).ok_or(KeyError::NoSuchSpace)?;
                key.attached.remove(at);
            }
            if key.attached.len() >= key.spaces as usize {
                return Err(KeyError::NoSlot);
            }
            key.attached.push(Attached {
                channel: hex::encode(channel.as_bytes()),
                since_ms: now_ms,
            });
            key.count_attach(today);
            let status = key.status(now_ms);
            // An ended key doesn't hold on to it.
            let hex = hex::encode(channel.as_bytes());
            for (i, other) in file.keys.iter_mut().enumerate() {
                if i != index {
                    other.attached.retain(|a| a.channel != hex);
                }
            }
            Ok(status)
        })
        .await
    }

    /// Takes premium from the space of `secret` with the space id `space_id`.
    pub async fn detach(
        &self,
        secret: &str,
        space_id: &str,
        now_ms: u64,
    ) -> Result<PremiumStatus, KeyError> {
        self.change(|file| {
            let index = find(file, secret).ok_or(KeyError::Unknown)?;
            let key = &mut file.keys[index];
            let at = with_space_id(key, space_id).ok_or(KeyError::NoSuchSpace)?;
            key.attached.remove(at);
            Ok(key.status(now_ms))
        })
        .await
    }

    /// A reset space: `to` takes `from`'s place with its key, if it has a
    /// live one, as a move. `Ok(false)`: `from` isn't premium.
    pub async fn carry(
        &self,
        from: &ChannelId,
        to: &ChannelId,
        now_ms: u64,
    ) -> Result<bool, KeyError> {
        let today = day(now_ms);
        self.change(|file| {
            let Some(index) = file
                .keys
                .iter()
                .position(|k| k.live(now_ms) && k.position(from).is_some())
            else {
                return Ok(false);
            };
            if file
                .keys
                .iter()
                .any(|k| k.live(now_ms) && k.position(to).is_some())
            {
                return Err(KeyError::TakenByOther);
            }
            let key = &mut file.keys[index];
            if key.attaches_today(today) >= key.spaces + EXTRA_ATTACHES_PER_DAY {
                return Err(KeyError::TooManyMoves);
            }
            let at = key.position(from).expect("found above");
            key.attached[at].channel = hex::encode(to.as_bytes());
            key.count_attach(today);
            Ok(true)
        })
        .await
    }

    /// The owner's key took `channel` over: it needs no slot any more.
    pub async fn release(&self, channel: &ChannelId) {
        let hex = hex::encode(channel.as_bytes());
        if !self
            .file()
            .keys
            .iter()
            .any(|k| k.position(channel).is_some())
        {
            return;
        }
        let released = self
            .change(|file| {
                for key in &mut file.keys {
                    key.attached.retain(|a| a.channel != hex);
                }
                Ok(())
            })
            .await;
        if let Err(e) = released {
            tracing::error!(error = ?e, "can't free an owner's space's premium slot");
        }
    }

    /// Whether a live key upgrades `channel` now.
    pub fn premium(&self, channel: &ChannelId, now_ms: u64) -> bool {
        self.file()
            .keys
            .iter()
            .any(|k| k.live(now_ms) && k.counted().any(|a| same(&a.channel, channel)))
    }

    /// Every channel a live key upgrades now.
    pub fn premium_channels(&self, now_ms: u64) -> HashSet<ChannelId> {
        self.file()
            .keys
            .iter()
            .filter(|k| k.live(now_ms))
            .flat_map(|k| k.counted())
            .filter_map(|a| channel_of(&a.channel))
            .collect()
    }
}

fn same(hex: &str, channel: &ChannelId) -> bool {
    channel_of(hex).is_some_and(|c| c == *channel)
}

/// The key `secret` is, compared in constant time per key.
fn find(file: &File, secret: &str) -> Option<usize> {
    let given = hash(secret);
    let mut found = None;
    for (i, key) in file.keys.iter().enumerate() {
        if bool::from(key.hash.as_bytes().ct_eq(given.as_bytes())) {
            found = Some(i);
        }
    }
    found
}

fn with_space_id(key: &Key, id: &str) -> Option<usize> {
    let id = id.trim().to_ascii_lowercase();
    key.attached
        .iter()
        .position(|a| channel_of(&a.channel).is_some_and(|c| c.space_id() == id))
}

fn cut(text: &str, max: usize) -> String {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// Keys by hash, for tests.
#[cfg(test)]
impl Keys {
    fn by_hash(&self) -> std::collections::HashMap<String, String> {
        self.file()
            .keys
            .iter()
            .map(|k| (k.hash.clone(), k.id.clone()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 24 * 3600 * 1000;
    const NOW: u64 = 100 * DAY;

    fn channel(byte: u8) -> ChannelId {
        ChannelId::from_bytes([byte; 32])
    }

    async fn keys() -> (tempfile::TempDir, Keys) {
        let dir = tempfile::tempdir().unwrap();
        let keys = Keys::open(dir.path()).await.unwrap();
        (dir, keys)
    }

    #[tokio::test]
    async fn a_key_is_kept_only_as_its_hash_and_survives_a_restart() {
        let (dir, keys) = keys().await;
        let (secret, info) = keys
            .make(2, Some("  for Anna ".into()), None, NOW)
            .await
            .unwrap();
        assert!(yacs_core::is_premium_key(&secret));
        assert_eq!(info.note.as_deref(), Some("for Anna"));
        assert_eq!((info.spaces, info.used), (2, 0));
        assert!(info.id.starts_with("k_"));
        let saved = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(!saved.contains(&secret));
        assert!(keys.by_hash().contains_key(&hash(&secret)));

        keys.attach(&secret, &channel(1), None, NOW).await.unwrap();
        let reopened = Keys::open(dir.path()).await.unwrap();
        assert!(reopened.premium(&channel(1), NOW));
        assert_eq!(reopened.status(&secret, NOW).unwrap().attached.len(), 1);
    }

    #[tokio::test]
    async fn a_key_upgrades_as_many_spaces_as_it_is_worth() {
        let (_dir, keys) = keys().await;
        let (secret, _) = keys.make(2, None, None, NOW).await.unwrap();
        keys.attach(&secret, &channel(1), None, NOW).await.unwrap();
        // Again: nothing to do, and no slot used.
        keys.attach(&secret, &channel(1), None, NOW).await.unwrap();
        let status = keys.attach(&secret, &channel(2), None, NOW).await.unwrap();
        assert_eq!(
            status.attached,
            vec![channel(1).space_id(), channel(2).space_id()]
        );
        assert_eq!(
            keys.attach(&secret, &channel(3), None, NOW).await,
            Err(KeyError::NoSlot)
        );
        assert!(!keys.premium(&channel(3), NOW));
        assert_eq!(keys.list()[0].used, 2);
    }

    #[tokio::test]
    async fn two_upgrades_at_once_never_share_the_last_slot() {
        let (_dir, keys) = keys().await;
        let keys = std::sync::Arc::new(keys);
        let (secret, _) = keys.make(1, None, None, NOW).await.unwrap();
        let tasks: Vec<_> = (1..=8)
            .map(|byte| {
                let (keys, secret) = (keys.clone(), secret.clone());
                tokio::spawn(async move { keys.attach(&secret, &channel(byte), None, NOW).await })
            })
            .collect();
        let mut upgraded = 0;
        for task in tasks {
            match task.await.unwrap() {
                Ok(_) => upgraded += 1,
                Err(e) => assert_eq!(e, KeyError::NoSlot),
            }
        }
        assert_eq!(upgraded, 1);
        assert_eq!(keys.premium_channels(NOW).len(), 1);
    }

    #[tokio::test]
    async fn moving_frees_the_old_space_in_the_same_step() {
        let (_dir, keys) = keys().await;
        let (secret, _) = keys.make(1, None, None, NOW).await.unwrap();
        keys.attach(&secret, &channel(1), None, NOW).await.unwrap();
        let from = channel(1).space_id();
        assert_eq!(
            keys.attach(&secret, &channel(2), Some("0000000000000000"), NOW)
                .await,
            Err(KeyError::NoSuchSpace)
        );
        let status = keys
            .attach(&secret, &channel(2), Some(&from.to_uppercase()), NOW)
            .await
            .unwrap();
        assert_eq!(status.attached, vec![channel(2).space_id()]);
        assert!(!keys.premium(&channel(1), NOW));
        assert!(keys.premium(&channel(2), NOW));

        let status = keys
            .detach(&secret, &channel(2).space_id(), NOW)
            .await
            .unwrap();
        assert!(status.attached.is_empty());
        assert!(!keys.premium(&channel(2), NOW));
        assert_eq!(
            keys.detach(&secret, &channel(2).space_id(), NOW).await,
            Err(KeyError::NoSuchSpace)
        );
    }

    #[tokio::test]
    async fn moves_are_limited_per_day() {
        let (_dir, keys) = keys().await;
        let (secret, _) = keys.make(1, None, None, NOW).await.unwrap();
        let mut at = channel(0);
        keys.attach(&secret, &at, None, NOW).await.unwrap();
        for byte in 1..=EXTRA_ATTACHES_PER_DAY as u8 {
            let next = channel(byte);
            keys.attach(&secret, &next, Some(&at.space_id()), NOW)
                .await
                .unwrap();
            at = next;
        }
        assert_eq!(
            keys.attach(&secret, &channel(9), Some(&at.space_id()), NOW)
                .await,
            Err(KeyError::TooManyMoves)
        );
        // The refused move changed nothing.
        assert!(keys.premium(&at, NOW));
        keys.attach(&secret, &channel(9), Some(&at.space_id()), NOW + DAY)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_revoked_or_ended_key_upgrades_nothing_but_keeps_its_spaces() {
        let (_dir, keys) = keys().await;
        let (secret, info) = keys.make(2, None, Some(NOW + DAY), NOW).await.unwrap();
        keys.attach(&secret, &channel(1), None, NOW).await.unwrap();
        assert!(keys.premium(&channel(1), NOW + DAY - 1));
        // Past its end.
        assert!(!keys.premium(&channel(1), NOW + DAY));
        let status = keys.status(&secret, NOW + DAY).unwrap();
        assert!(status.ended);
        assert_eq!(status.attached.len(), 1);
        assert_eq!(
            keys.attach(&secret, &channel(2), None, NOW + DAY).await,
            Err(KeyError::Ended)
        );

        let (other, _) = keys.make(1, None, None, NOW).await.unwrap();
        keys.attach(&other, &channel(3), None, NOW).await.unwrap();
        let revoked = keys.revoke(&keys.list()[0].id, NOW + 5).await.unwrap();
        assert_eq!(revoked.revoked_ms, Some(NOW + 5));
        assert!(!keys.premium(&channel(3), NOW + 5));
        assert_eq!(keys.revoke("k_nope", NOW).await, Err(KeyError::Unknown));
        // A space of an ended key can take another one.
        keys.attach(&other, &channel(1), None, NOW + DAY)
            .await
            .unwrap_err();
        let (third, _) = keys.make(1, None, None, NOW).await.unwrap();
        keys.attach(&third, &channel(1), None, NOW + DAY)
            .await
            .unwrap();
        assert!(keys.premium(&channel(1), NOW + DAY));
        assert!(keys.status(&secret, NOW + DAY).unwrap().attached.is_empty());
        assert_eq!(info.until_ms, Some(NOW + DAY));
    }

    #[tokio::test]
    async fn a_space_is_premium_with_one_key_at_a_time() {
        let (_dir, keys) = keys().await;
        let (a, _) = keys.make(1, None, None, NOW).await.unwrap();
        let (b, _) = keys.make(1, None, None, NOW).await.unwrap();
        keys.attach(&a, &channel(1), None, NOW).await.unwrap();
        assert_eq!(
            keys.attach(&b, &channel(1), None, NOW).await,
            Err(KeyError::TakenByOther)
        );
        assert_eq!(
            keys.attach("yacs_acct_nope", &channel(2), None, NOW).await,
            Err(KeyError::Unknown)
        );
    }

    #[tokio::test]
    async fn a_reset_space_carries_premium_and_the_owner_frees_a_slot() {
        let (_dir, keys) = keys().await;
        let (secret, _) = keys.make(1, None, None, NOW).await.unwrap();
        assert!(!keys.carry(&channel(1), &channel(2), NOW).await.unwrap());
        keys.attach(&secret, &channel(1), None, NOW).await.unwrap();
        assert!(keys.carry(&channel(1), &channel(2), NOW).await.unwrap());
        assert!(!keys.premium(&channel(1), NOW));
        assert!(keys.premium(&channel(2), NOW));

        keys.release(&channel(2)).await;
        assert!(!keys.premium(&channel(2), NOW));
        assert_eq!(keys.list()[0].used, 0);
    }

    #[tokio::test]
    async fn bad_keys_are_refused() {
        let (_dir, keys) = keys().await;
        assert!(matches!(
            keys.make(0, None, None, NOW).await,
            Err(KeyError::BadRequest(_))
        ));
        assert!(matches!(
            keys.make(101, None, None, NOW).await,
            Err(KeyError::BadRequest(_))
        ));
        assert!(matches!(
            keys.make(1, None, Some(NOW), NOW).await,
            Err(KeyError::BadRequest(_))
        ));
        let (_, info) = keys
            .make(1, Some("é".repeat(150)), None, NOW)
            .await
            .unwrap();
        assert!(info.note.unwrap().len() <= MAX_PREMIUM_NOTE);
        assert!(keys.list().len() == 1);
    }

    #[tokio::test]
    async fn a_refused_move_takes_back_what_it_had_done() {
        let (_dir, keys) = keys().await;
        let (secret, _) = keys.make(2, None, None, NOW).await.unwrap();
        keys.attach(&secret, &channel(1), None, NOW).await.unwrap();
        keys.attach(&secret, &channel(2), None, NOW).await.unwrap();
        // Worth fewer spaces than it upgrades (as after lowering N): moving
        // one still leaves no slot, and the space moved from keeps premium.
        keys.file().keys[0].spaces = 1;
        let from = channel(1).space_id();
        assert_eq!(
            keys.attach(&secret, &channel(3), Some(&from), NOW).await,
            Err(KeyError::NoSlot)
        );
        assert!(keys.premium(&channel(1), NOW));
        assert_eq!(keys.status(&secret, NOW).unwrap().attached.len(), 2);
    }

    #[tokio::test]
    async fn a_failed_save_takes_the_change_back() {
        let (dir, keys) = keys().await;
        let (secret, _) = keys.make(1, None, None, NOW).await.unwrap();
        // A directory where the file goes: every save fails.
        let path = dir.path().join(FILE);
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(matches!(
            keys.attach(&secret, &channel(1), None, NOW).await,
            Err(KeyError::Save(_))
        ));
        assert!(!keys.premium(&channel(1), NOW));
        assert!(matches!(
            keys.make(1, None, None, NOW).await,
            Err(KeyError::Save(_))
        ));
        assert_eq!(keys.list().len(), 1);
    }
}
