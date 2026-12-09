//! Links ("Send as link", see `yacs_core::api::CreateDrop`): throwaway
//! channels a space registers, uploads one clip to, and the relay then
//! serves read-only, a few times, under `/api/v1/drops/{channel}`.
//!
//! A drop is never a space: [`crate::api`]'s `authorize` looks here first,
//! lets only the one upload through while the drop is open, and never
//! registers its channel. Its transfer counts against the space that made
//! it, its *parent*.
//!
//! The relay counts what it serves per piece (the clip's envelope is piece
//! 0, chunk `i` is piece `i + 1`): a download is done once every piece went
//! out, and the drop is used up once every piece went out `downloads`
//! times. So that requests for parts of it can't add up to more, it also
//! stops once `downloads` × its size, plus a quarter of it for retries, went
//! out. Then, and once it expires or is revoked, it's *gone*: its clip is
//! deleted and it's remembered for [`KEEP_GONE_MS`], so its link says so
//! instead of "doesn't exist".
//!
//! Drops live in `{data dir}/drops.json`, written at once when one is made,
//! sealed or gone, and with the next reap when only its counts changed, so
//! a crash forgets at most a minute of downloads.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use yacs_core::ChannelId;
use yacs_core::api::DropInfo;

use crate::accounts::day;
use crate::clients::{Client, DailyQuota};
use crate::persist;

const FILE: &str = "drops.json";
/// Open drops on the whole relay.
pub const MAX_OPEN: usize = 10_000;
/// How long a gone drop's link still says it's gone.
pub const KEEP_GONE_MS: u64 = 7 * 24 * 3600 * 1000;

/// Why a drop ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Gone {
    UsedUp,
    Expired,
    /// By the space that made it.
    Revoked,
    /// By the relay's owner.
    TakenDown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum State {
    /// Waiting for its clip.
    Open {
        /// Being written now: the clip's pieces. Lost on a restart, like
        /// the upload itself.
        #[serde(skip)]
        writing: Option<u64>,
    },
    Sealed {
        size: u64,
        /// How often each piece went out.
        served: Vec<u16>,
        bytes_out: u64,
    },
    Gone {
        at_ms: u64,
        reason: Gone,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    #[serde(with = "hex_id")]
    parent: ChannelId,
    created_ms: u64,
    expires_ms: u64,
    downloads: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    #[serde(flatten)]
    state: State,
}

impl Entry {
    fn live(&self) -> bool {
        !matches!(self.state, State::Gone { .. })
    }

    fn downloaded(&self) -> u32 {
        match &self.state {
            State::Sealed { served, .. } => served.iter().copied().min().map_or(0, u32::from),
            _ => 0,
        }
    }

    fn info(&self, channel: &ChannelId) -> DropInfo {
        DropInfo {
            channel: channel.to_string(),
            created_at_ms: self.created_ms,
            expires_at_ms: self.expires_ms,
            size: match self.state {
                State::Sealed { size, .. } => Some(size),
                _ => None,
            },
            downloads: self.downloads,
            downloaded: self.downloaded(),
            note: self.note.clone(),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    /// By hex channel id.
    #[serde(default)]
    drops: HashMap<String, Entry>,
}

/// What a request to a drop's channel may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Its one clip may be uploaded.
    Open {
        parent: ChannelId,
        /// Until it expires.
        remaining_ms: u64,
        max_bytes: Option<u64>,
    },
    /// Its clip is in; nothing may be written anymore.
    Sealed {
        parent: ChannelId,
        remaining_ms: u64,
        max_bytes: Option<u64>,
    },
    Gone(Gone),
}

#[derive(Debug, PartialEq, Eq)]
pub enum CreateError {
    /// The channel is a drop already.
    Exists,
    /// The space has its share of open drops, or the relay has.
    TooMany,
    /// The address made its share of drops today.
    TooManyToday,
}

#[derive(Debug, PartialEq, Eq)]
pub enum WriteError {
    NotFound,
    /// Its clip is being uploaded already.
    Busy,
    ReadOnly,
    Gone(Gone),
}

#[derive(Debug, PartialEq, Eq)]
pub enum ServeError {
    /// No such drop, or its clip isn't in yet.
    NotFound,
    Gone(Gone),
}

/// A piece that may go out.
#[derive(Debug, PartialEq, Eq)]
pub struct Served {
    pub parent: ChannelId,
    /// Every download is done: the drop is gone now, and its clip may be deleted.
    pub used_up: bool,
    /// A download finished with this piece.
    pub downloaded: bool,
}

pub struct Drops {
    path: PathBuf,
    drops: Mutex<HashMap<ChannelId, Entry>>,
    /// Counts changed since the last save.
    dirty: AtomicBool,
    /// Serializes saves, so an older snapshot never replaces a newer one.
    saving: tokio::sync::Mutex<()>,
    /// Drops each address made for free spaces today.
    new_drops: DailyQuota,
}

impl Drops {
    /// A damaged file is handled like `accounts.json`'s.
    pub async fn open(data_dir: &Path) -> io::Result<Self> {
        let path = data_dir.join(FILE);
        let file: File = persist::open(&path, "links").await?;
        let drops = file
            .drops
            .into_iter()
            .filter_map(|(hex, e)| Some((hex_id::parse(&hex)?, e)))
            .collect();
        Ok(Self {
            path,
            drops: Mutex::new(drops),
            dirty: AtomicBool::new(false),
            saving: tokio::sync::Mutex::new(()),
            new_drops: DailyQuota::default(),
        })
    }

    /// What `channel` may do, if it's a drop. One past its expiry is gone,
    /// even before the reaper gets to it.
    pub fn access(&self, channel: &ChannelId, now_ms: u64) -> Option<Access> {
        let drops = self.lock();
        let entry = drops.get(channel)?;
        let remaining_ms = entry.expires_ms.saturating_sub(now_ms);
        let (parent, max_bytes) = (entry.parent, entry.max_bytes);
        Some(match entry.state {
            State::Gone { reason, .. } => Access::Gone(reason),
            _ if remaining_ms == 0 => Access::Gone(Gone::Expired),
            State::Open { .. } => Access::Open {
                parent,
                remaining_ms,
                max_bytes,
            },
            State::Sealed { .. } => Access::Sealed {
                parent,
                remaining_ms,
                max_bytes,
            },
        })
    }

    /// The space that made `channel`, if it's a drop.
    pub fn parent(&self, channel: &ChannelId) -> Option<ChannelId> {
        self.lock().get(channel).map(|e| e.parent)
    }

    /// Registers a new drop for `parent`. `per_client` is the address's
    /// daily limit, for free spaces on a public relay.
    #[allow(clippy::too_many_arguments)]
    pub async fn create(
        &self,
        parent: ChannelId,
        channel: ChannelId,
        downloads: u32,
        expires_ms: u64,
        max_bytes: Option<u64>,
        note: Option<String>,
        max_open: u32,
        per_client: Option<(&Client, u32)>,
        now_ms: u64,
    ) -> Result<(), CreateError> {
        {
            let mut drops = self.lock();
            if drops.contains_key(&channel) {
                return Err(CreateError::Exists);
            }
            let open = drops.values().filter(|e| e.live());
            let (mine, all) = open.fold((0, 0), |(mine, all), e| {
                (mine + usize::from(e.parent == parent), all + 1)
            });
            if mine >= max_open as usize || all >= MAX_OPEN {
                return Err(CreateError::TooMany);
            }
            if let Some((client, limit)) = per_client
                && !self
                    .new_drops
                    .take(client, 1, u64::from(limit), day(now_ms))
            {
                return Err(CreateError::TooManyToday);
            }
            let entry = Entry {
                parent,
                created_ms: now_ms,
                expires_ms,
                downloads,
                max_bytes,
                note,
                state: State::Open { writing: None },
            };
            drops.insert(channel, entry);
        }
        self.save_now().await;
        Ok(())
    }

    /// Claims the drop's one clip for a write of `pieces` pieces (1 for a
    /// clip without chunks). [`release`](Self::release) gives it back if the
    /// write fails, [`seal`](Self::seal) ends it.
    pub fn claim(&self, channel: &ChannelId, pieces: u64, now_ms: u64) -> Result<(), WriteError> {
        let mut drops = self.lock();
        let entry = drops.get_mut(channel).ok_or(WriteError::NotFound)?;
        if entry.expires_ms <= now_ms {
            return Err(WriteError::Gone(Gone::Expired));
        }
        match &mut entry.state {
            State::Open { writing: Some(_) } => Err(WriteError::Busy),
            State::Open { writing } => {
                *writing = Some(pieces);
                Ok(())
            }
            State::Sealed { .. } => Err(WriteError::ReadOnly),
            State::Gone { reason, .. } => Err(WriteError::Gone(*reason)),
        }
    }

    /// A write that failed or was aborted: the clip may be sent again.
    pub fn release(&self, channel: &ChannelId) {
        if let Some(Entry {
            state: State::Open { writing },
            ..
        }) = self.lock().get_mut(channel)
        {
            *writing = None;
        }
    }

    /// The clip is in: `size` bytes, chunks included. From now on the drop
    /// is read-only.
    pub async fn seal(&self, channel: &ChannelId, size: u64) {
        {
            let mut drops = self.lock();
            let Some(entry) = drops.get_mut(channel) else {
                return;
            };
            let State::Open {
                writing: Some(pieces),
            } = entry.state
            else {
                return;
            };
            let pieces = usize::try_from(pieces).unwrap_or(usize::MAX);
            entry.state = State::Sealed {
                size,
                served: vec![0; pieces],
                bytes_out: 0,
            };
        }
        self.save_now().await;
    }

    /// Counts piece `piece` (`len` bytes) going out, if it may.
    pub fn serve(
        &self,
        channel: &ChannelId,
        piece: u64,
        len: u64,
        now_ms: u64,
    ) -> Result<Served, ServeError> {
        let mut drops = self.lock();
        let entry = drops.get_mut(channel).ok_or(ServeError::NotFound)?;
        if entry.live() && entry.expires_ms <= now_ms {
            return Err(ServeError::Gone(Gone::Expired));
        }
        let downloads = entry.downloads;
        let before = entry.downloaded();
        let parent = entry.parent;
        let State::Sealed {
            size,
            served,
            bytes_out,
        } = &mut entry.state
        else {
            return Err(match entry.state {
                State::Gone { reason, .. } => ServeError::Gone(reason),
                _ => ServeError::NotFound,
            });
        };
        let index = usize::try_from(piece).map_err(|_| ServeError::NotFound)?;
        if index >= served.len() {
            return Err(ServeError::NotFound);
        }
        let budget = size
            .saturating_mul(u64::from(downloads))
            .saturating_add(*size / 4);
        let total = bytes_out.saturating_add(len);
        if total > budget {
            entry.state = State::Gone {
                at_ms: now_ms,
                reason: Gone::UsedUp,
            };
            self.dirty.store(true, Ordering::SeqCst);
            return Err(ServeError::Gone(Gone::UsedUp));
        }
        *bytes_out = total;
        served[index] = served[index].saturating_add(1);
        let after = entry.downloaded();
        let used_up = after >= downloads;
        if used_up {
            entry.state = State::Gone {
                at_ms: now_ms,
                reason: Gone::UsedUp,
            };
        }
        self.dirty.store(true, Ordering::SeqCst);
        Ok(Served {
            parent,
            used_up,
            downloaded: after > before,
        })
    }

    /// Ends a live drop, if `parent` made it (any drop if `None`). Returns
    /// its parent, to tell.
    pub async fn end(
        &self,
        channel: &ChannelId,
        parent: Option<&ChannelId>,
        reason: Gone,
        now_ms: u64,
    ) -> Option<ChannelId> {
        let ended = {
            let mut drops = self.lock();
            let entry = drops
                .get_mut(channel)
                .filter(|e| e.live() && parent.is_none_or(|p| e.parent == *p))?;
            entry.state = State::Gone {
                at_ms: now_ms,
                reason,
            };
            entry.parent
        };
        self.save_now().await;
        Some(ended)
    }

    /// `parent`'s live drops, newest first.
    pub fn list(&self, parent: &ChannelId, now_ms: u64) -> Vec<DropInfo> {
        let drops = self.lock();
        let mut list: Vec<DropInfo> = drops
            .iter()
            .filter(|(_, e)| e.parent == *parent && e.live() && e.expires_ms > now_ms)
            .map(|(c, e)| e.info(c))
            .collect();
        list.sort_unstable_by_key(|d| std::cmp::Reverse(d.created_at_ms));
        list
    }

    /// Ends expired drops and forgets those gone for [`KEEP_GONE_MS`], and
    /// saves. Returns the drops that expired now with their parents, and
    /// every gone one still remembered, whose clips are to be deleted (a
    /// deletion that failed is tried again this way).
    pub async fn reap(&self, now_ms: u64) -> io::Result<Reaped> {
        let mut reaped = Reaped::default();
        {
            let mut drops = self.lock();
            let before = drops.len();
            drops.retain(|_, e| match e.state {
                State::Gone { at_ms, .. } => at_ms + KEEP_GONE_MS > now_ms,
                _ => true,
            });
            let mut changed = drops.len() != before;
            for (channel, entry) in drops.iter_mut() {
                if entry.live() && entry.expires_ms <= now_ms {
                    entry.state = State::Gone {
                        at_ms: now_ms,
                        reason: Gone::Expired,
                    };
                    reaped.expired.push((*channel, entry.parent));
                    changed = true;
                }
                if !entry.live() {
                    reaped.gone.push(*channel);
                }
            }
            if changed {
                self.dirty.store(true, Ordering::SeqCst);
            }
        }
        self.new_drops.prune(day(now_ms));
        if self.dirty.load(Ordering::SeqCst) {
            self.save().await?;
        }
        Ok(reaped)
    }

    /// Saves, logging a failure: the next reap saves again.
    async fn save_now(&self) {
        self.dirty.store(true, Ordering::SeqCst);
        if let Err(e) = self.save().await {
            tracing::error!(error = %e, "can't save the links");
        }
    }

    /// Writes all drops, replacing the file in one step.
    pub async fn save(&self) -> io::Result<()> {
        let _saving = self.saving.lock().await;
        self.dirty.store(false, Ordering::SeqCst);
        let file = File {
            drops: self
                .lock()
                .iter()
                .map(|(c, e)| (hex::encode(c.as_bytes()), e.clone()))
                .collect(),
        };
        if let Err(e) = persist::save(&self.path, &file, "links").await {
            self.dirty.store(true, Ordering::SeqCst);
            return Err(e);
        }
        Ok(())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<ChannelId, Entry>> {
        self.drops.lock().expect("drops lock poisoned")
    }
}

/// What [`Drops::reap`] found.
#[derive(Debug, Default)]
pub struct Reaped {
    /// Drops that expired now, and their parents.
    pub expired: Vec<(ChannelId, ChannelId)>,
    /// Every gone drop.
    pub gone: Vec<ChannelId>,
}

/// Channel ids as hex in the file, like `accounts.json`'s.
mod hex_id {
    use serde::{Deserialize, Deserializer, Serializer};
    use yacs_core::ChannelId;

    pub fn serialize<S: Serializer>(id: &ChannelId, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&hex::encode(id.as_bytes()))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<ChannelId, D::Error> {
        let hex = String::deserialize(d)?;
        parse(&hex).ok_or_else(|| serde::de::Error::custom("invalid channel id"))
    }

    pub fn parse(hex: &str) -> Option<ChannelId> {
        let bytes: [u8; 32] = hex::decode(hex).ok()?.try_into().ok()?;
        Some(ChannelId::from_bytes(bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_758_600_000_000;

    fn id(n: u8) -> ChannelId {
        ChannelId::from_bytes([n; 32])
    }

    async fn drops_with(downloads: u32, pieces: u64, size: u64) -> (tempfile::TempDir, Drops) {
        let dir = tempfile::tempdir().unwrap();
        let drops = Drops::open(dir.path()).await.unwrap();
        let expires = NOW + 3_600_000;
        drops
            .create(id(1), id(2), downloads, expires, None, None, 5, None, NOW)
            .await
            .unwrap();
        drops.claim(&id(2), pieces, NOW).unwrap();
        drops.seal(&id(2), size).await;
        (dir, drops)
    }

    #[tokio::test]
    async fn a_download_is_every_piece_once() {
        // A quarter of 320 for retries: one more piece of 100.
        let (_dir, drops) = drops_with(2, 3, 320).await;
        let serve = |piece| drops.serve(&id(2), piece, 100, NOW);
        assert!(!serve(0).unwrap().downloaded);
        assert!(!serve(1).unwrap().downloaded);
        // A retried piece costs bytes, not a download.
        assert!(!serve(1).unwrap().downloaded);
        let last = serve(2).unwrap();
        assert!(last.downloaded && !last.used_up);
        assert_eq!(drops.list(&id(1), NOW)[0].downloaded, 1);
        serve(0).unwrap();
        serve(1).unwrap();
        let done = serve(2).unwrap();
        assert!(done.downloaded && done.used_up);
        assert_eq!(serve(0), Err(ServeError::Gone(Gone::UsedUp)));
        assert!(drops.list(&id(1), NOW).is_empty());
    }

    #[tokio::test]
    async fn bytes_beyond_the_downloads_and_slack_are_refused() {
        let (_dir, drops) = drops_with(1, 2, 400).await;
        // 400 for the download, 100 of slack: five pieces of 100.
        for _ in 0..5 {
            drops.serve(&id(2), 0, 100, NOW).unwrap();
        }
        assert_eq!(
            drops.serve(&id(2), 0, 100, NOW),
            Err(ServeError::Gone(Gone::UsedUp))
        );
        assert_eq!(drops.access(&id(2), NOW), Some(Access::Gone(Gone::UsedUp)));
    }

    #[tokio::test]
    async fn one_write_at_a_time_and_none_after_sealing() {
        let dir = tempfile::tempdir().unwrap();
        let drops = Drops::open(dir.path()).await.unwrap();
        let expires = NOW + 1000;
        drops
            .create(id(1), id(2), 1, expires, None, None, 1, None, NOW)
            .await
            .unwrap();
        assert_eq!(
            drops
                .create(id(1), id(3), 1, expires, None, None, 1, None, NOW)
                .await,
            Err(CreateError::TooMany)
        );
        assert_eq!(
            drops
                .create(id(4), id(2), 1, expires, None, None, 1, None, NOW)
                .await,
            Err(CreateError::Exists)
        );
        drops.claim(&id(2), 1, NOW).unwrap();
        assert_eq!(drops.claim(&id(2), 1, NOW), Err(WriteError::Busy));
        drops.release(&id(2));
        drops.claim(&id(2), 1, NOW).unwrap();
        // Not ready yet.
        assert_eq!(drops.serve(&id(2), 0, 1, NOW), Err(ServeError::NotFound));
        drops.seal(&id(2), 10).await;
        assert_eq!(drops.claim(&id(2), 1, NOW), Err(WriteError::ReadOnly));
        assert_eq!(
            drops.claim(&id(2), 1, expires),
            Err(WriteError::Gone(Gone::Expired))
        );
    }

    #[tokio::test]
    async fn drops_survive_a_restart_and_expire() {
        let (dir, drops) = drops_with(3, 1, 10).await;
        drops.serve(&id(2), 0, 10, NOW).unwrap();
        drops.save().await.unwrap();
        drop(drops);

        let drops = Drops::open(dir.path()).await.unwrap();
        assert_eq!(drops.list(&id(1), NOW)[0].downloaded, 1);
        assert_eq!(drops.parent(&id(2)), Some(id(1)));
        let later = NOW + 3_600_000;
        let reaped = drops.reap(later).await.unwrap();
        assert_eq!(reaped.expired, [(id(2), id(1))]);
        assert_eq!(reaped.gone, [id(2)]);
        assert_eq!(
            drops.access(&id(2), later),
            Some(Access::Gone(Gone::Expired))
        );
        let reaped = drops.reap(later + KEEP_GONE_MS).await.unwrap();
        assert!(reaped.gone.is_empty());
        assert_eq!(drops.access(&id(2), later + KEEP_GONE_MS), None);
    }
}
