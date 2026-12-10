//! Links ("Send as link", see `yacs_core::api::CreateDrop`): throwaway
//! channels a space registers, uploads one clip to, and the relay then
//! serves read-only, a few times, under `/api/v1/drops/{channel}`.
//!
//! A drop is never a space: [`crate::api`]'s `authorize` looks here first,
//! lets only the one upload through while the drop is open, from whoever
//! has its write token (the sender), and never registers its channel. Its
//! transfer counts against the space that made it, its *parent*.
//!
//! The relay counts what it serves per piece (the clip's envelope is piece
//! 0, chunk `i` is piece `i + 1`): a download is done once every piece went
//! out, and the drop is used up once every piece went out `downloads`
//! times. So that requests for parts of it can't add up to more, it also
//! stops once `downloads` × its size went out, plus a quarter of it (or its
//! biggest piece) for retries. Used up, it still serves pieces asked for
//! again for [`RETRY_GRACE_MS`], within those bytes, for a connection lost
//! on the last piece. Then, and once it expires or is stopped, it's *gone*:
//! its clip is deleted and it's remembered for [`KEEP_GONE_MS`], so its
//! link says so instead of "doesn't exist".
//!
//! Drops live in `{data dir}/drops.json`, written at once when one is made,
//! sealed or gone (a gone drop's clip is deleted only once that's saved),
//! and with the next reap when only its counts changed, so a crash forgets
//! at most a minute of downloads.
//!
//! Each entry is read on its own: one this relay can't read (a newer relay
//! wrote a state or reason it doesn't know, and was then downgraded) is
//! kept as it was and written back unchanged, so upgrading again still has
//! it, and its channel is never handed out again meanwhile. So only add to
//! entries (new states, reasons, fields with defaults), and bump
//! [`FORMAT`] for a change older relays mustn't simply skip.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use yacs_core::ChannelId;
use yacs_core::api::{DropInfo, DropStatus};

use crate::accounts::day;
use crate::clients::{Client, DailyQuota};
use crate::persist;

const FILE: &str = "drops.json";
/// `drops.json`'s format, written as its `format`.
const FORMAT: u32 = 1;
/// Live drops on the whole relay.
pub const MAX_OPEN: usize = 10_000;
/// Of [`MAX_OPEN`], those free spaces may have, so the owner's always have room.
pub const MAX_OPEN_FREE: usize = 8_000;
/// How long a gone drop's link still says it's gone.
pub const KEEP_GONE_MS: u64 = 7 * 24 * 3600 * 1000;
/// Gone drops remembered at most; the oldest are forgotten first.
pub const MAX_GONE: usize = 20_000;
/// How long a used-up drop still serves pieces asked for again.
pub const RETRY_GRACE_MS: u64 = 10 * 60 * 1000;
/// How long a used-up drop stays in its space's list, to say it was opened.
pub const LIST_USED_UP_MS: u64 = 24 * 3600 * 1000;
/// An open drop nobody sends anything to for this long ends: its sender
/// gave up. Also how long a drop's upload may get nothing.
pub const OPEN_IDLE_MS: u64 = 15 * 60 * 1000;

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
        /// When a write last ended without the clip (0: never).
        #[serde(default)]
        idle_since_ms: u64,
    },
    Sealed {
        size: u64,
        /// How often each piece went out.
        served: Vec<u16>,
        bytes_out: u64,
        /// The biggest piece that went out.
        #[serde(default)]
        largest: u64,
        /// When the last download finished, if it did: retries only from then.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        used_up_ms: Option<u64>,
    },
    Gone {
        at_ms: u64,
        reason: Gone,
        /// Its clip is deleted.
        #[serde(default)]
        cleared: bool,
        /// Downloads that finished before it ended. Missing (as in early
        /// files): all of them if it was used up, else none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        downloaded: Option<u32>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preview: Option<String>,
    /// SHA-256 of the write token, hex; until it's gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    write_hash: Option<String>,
    /// Made by a free space.
    #[serde(default)]
    free: bool,
    #[serde(flatten)]
    state: State,
}

impl Entry {
    fn live(&self) -> bool {
        !matches!(self.state, State::Gone { .. })
    }

    /// Its last download finished more than [`RETRY_GRACE_MS`] ago.
    fn grace_over(&self, now_ms: u64) -> bool {
        matches!(self.state, State::Sealed { used_up_ms: Some(at), .. } if at + RETRY_GRACE_MS <= now_ms)
    }

    fn downloaded(&self) -> u32 {
        match &self.state {
            State::Sealed { served, .. } => served
                .iter()
                .copied()
                .min()
                .map_or(0, u32::from)
                .min(self.downloads),
            State::Gone {
                downloaded: Some(n),
                ..
            } => *n,
            State::Gone {
                reason: Gone::UsedUp,
                ..
            } => self.downloads,
            _ => 0,
        }
    }

    /// When it was used up, if it was.
    fn used_up_ms(&self) -> Option<u64> {
        match self.state {
            State::Sealed { used_up_ms, .. } => used_up_ms,
            State::Gone {
                at_ms,
                reason: Gone::UsedUp,
                ..
            } => Some(at_ms),
            _ => None,
        }
    }

    /// Ends it: what only a live drop needs goes, its note too unless it's
    /// used up (its space still lists it for a while).
    fn end(&mut self, at_ms: u64, reason: Gone) {
        let downloaded = self.downloaded();
        self.state = State::Gone {
            at_ms,
            reason,
            cleared: false,
            downloaded: Some(downloaded),
        };
        self.preview = None;
        self.write_hash = None;
        if reason != Gone::UsedUp {
            self.note = None;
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
            used_up_at_ms: self.used_up_ms(),
        }
    }
}

/// `drops.json`. Entries are parsed one by one, see the module docs.
#[derive(Default, Serialize, Deserialize)]
struct File {
    /// [`FORMAT`]; missing in files from before it was written.
    #[serde(default)]
    format: u32,
    /// By hex channel id.
    #[serde(default)]
    drops: HashMap<String, serde_json::Value>,
}

/// What a request to a drop's channel may do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Access {
    /// Its one clip may be uploaded.
    Open(Writable),
    /// Its clip is in; nothing may be written anymore (but an upload that
    /// just finished may be asked about again).
    Sealed(Writable),
    Gone(Gone),
    /// A newer relay wrote it in a way this one can't read.
    Unknown,
}

/// A live drop, as its writes see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Writable {
    pub parent: ChannelId,
    /// Until it expires.
    pub remaining_ms: u64,
    pub max_bytes: Option<u64>,
    write_hash: Option<String>,
}

impl Writable {
    /// Whether `token` is the drop's write token.
    pub fn may_write(&self, token: &str) -> bool {
        self.write_hash
            .as_deref()
            .is_some_and(|hash| bool::from(hash.as_bytes().ct_eq(hash_token(token).as_bytes())))
    }
}

/// A new random write token, and its hash to keep.
pub fn new_write_token() -> io::Result<(String, String)> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    let token = hex::encode(bytes);
    let hash = hash_token(&token);
    Ok((token, hash))
}

fn hash_token(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

/// A drop to register, see [`Drops::create`].
pub struct NewDrop {
    pub parent: ChannelId,
    pub channel: ChannelId,
    pub downloads: u32,
    pub expires_ms: u64,
    pub max_bytes: Option<u64>,
    pub note: Option<String>,
    pub preview: Option<String>,
    pub write_hash: String,
    /// The parent's plan's limit of open drops.
    pub max_open: u32,
    /// Made by a free space.
    pub free: bool,
    /// The address's daily limit, for free spaces on a public relay.
    pub per_client: Option<(Client, u32)>,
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
    /// It's used up now: this piece would have gone past its bytes.
    Exhausted,
}

/// A piece that may go out.
#[derive(Debug, PartialEq, Eq)]
pub struct Served {
    pub parent: ChannelId,
    /// Every download is done now (pieces may still be asked for again for
    /// a while).
    pub used_up: bool,
    /// A download finished with this piece.
    pub downloaded: bool,
}

pub struct Drops {
    path: PathBuf,
    drops: Mutex<HashMap<ChannelId, Entry>>,
    /// Entries this relay can't read, by hex channel id, as they were.
    unknown: HashMap<String, serde_json::Value>,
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
        if file.format > FORMAT {
            tracing::warn!(
                format = file.format,
                "the links were saved by a newer relay; keeping what this one can't read"
            );
        }
        let (drops, unknown) = parse_entries(file.drops);
        Ok(Self {
            path,
            drops: Mutex::new(drops),
            unknown,
            dirty: AtomicBool::new(false),
            saving: tokio::sync::Mutex::new(()),
            new_drops: DailyQuota::default(),
        })
    }

    /// What `channel` may do, if it's a drop. One past its expiry, or used
    /// up and past its retries, is gone, even before the reaper gets to it.
    pub fn access(&self, channel: &ChannelId, now_ms: u64) -> Option<Access> {
        if self.is_unknown(channel) {
            return Some(Access::Unknown);
        }
        let drops = self.lock();
        let entry = drops.get(channel)?;
        let writable = || Writable {
            parent: entry.parent,
            remaining_ms: entry.expires_ms.saturating_sub(now_ms),
            max_bytes: entry.max_bytes,
            write_hash: entry.write_hash.clone(),
        };
        Some(match entry.state {
            State::Gone { reason, .. } => Access::Gone(reason),
            _ if entry.expires_ms <= now_ms => Access::Gone(Gone::Expired),
            _ if entry.grace_over(now_ms) => Access::Gone(Gone::UsedUp),
            State::Open { .. } => Access::Open(writable()),
            State::Sealed { .. } => Access::Sealed(writable()),
        })
    }

    fn is_unknown(&self, channel: &ChannelId) -> bool {
        !self.unknown.is_empty() && self.unknown.contains_key(&hex::encode(channel.as_bytes()))
    }

    /// The space that made `channel`, if it's a drop.
    pub fn parent(&self, channel: &ChannelId) -> Option<ChannelId> {
        self.lock().get(channel).map(|e| e.parent)
    }

    /// What anyone with the link may know before downloading: `None` unless
    /// it's live.
    pub fn status(&self, channel: &ChannelId, now_ms: u64) -> Option<DropStatus> {
        let drops = self.lock();
        let entry = drops.get(channel)?;
        let live = entry.live() && entry.expires_ms > now_ms && !entry.grace_over(now_ms);
        live.then(|| DropStatus {
            expires_at_ms: entry.expires_ms,
            downloads: entry.downloads,
            downloaded: entry.downloaded(),
            ready: matches!(entry.state, State::Sealed { .. }),
            preview: entry.preview.clone(),
        })
    }

    /// Registers a new drop.
    pub async fn create(&self, new: NewDrop, now_ms: u64) -> Result<(), CreateError> {
        {
            let mut drops = self.lock();
            if drops.contains_key(&new.channel) || self.is_unknown(&new.channel) {
                return Err(CreateError::Exists);
            }
            let free = new.free;
            let (mine, frees, all) =
                drops
                    .values()
                    .filter(|e| e.live())
                    .fold((0, 0, 0), |(mine, frees, all), e| {
                        (
                            mine + usize::from(e.parent == new.parent),
                            frees + usize::from(e.free),
                            all + 1,
                        )
                    });
            if mine >= new.max_open as usize || all >= MAX_OPEN || (free && frees >= MAX_OPEN_FREE)
            {
                return Err(CreateError::TooMany);
            }
            if let Some((client, limit)) = &new.per_client
                && !self
                    .new_drops
                    .take(client, 1, u64::from(*limit), day(now_ms))
            {
                return Err(CreateError::TooManyToday);
            }
            let entry = Entry {
                parent: new.parent,
                created_ms: now_ms,
                expires_ms: new.expires_ms,
                downloads: new.downloads,
                max_bytes: new.max_bytes,
                note: new.note,
                preview: new.preview,
                write_hash: Some(new.write_hash),
                free,
                state: State::Open {
                    writing: None,
                    idle_since_ms: now_ms,
                },
            };
            drops.insert(new.channel, entry);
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
            State::Open {
                writing: Some(_), ..
            } => Err(WriteError::Busy),
            State::Open { writing, .. } => {
                *writing = Some(pieces);
                Ok(())
            }
            State::Sealed { .. } => Err(WriteError::ReadOnly),
            State::Gone { reason, .. } => Err(WriteError::Gone(*reason)),
        }
    }

    /// A write that failed, was aborted or abandoned: the clip may be sent
    /// again, for [`OPEN_IDLE_MS`].
    pub fn release(&self, channel: &ChannelId, now_ms: u64) {
        if let Some(Entry {
            state:
                State::Open {
                    writing,
                    idle_since_ms,
                },
            ..
        }) = self.lock().get_mut(channel)
            && writing.is_some()
        {
            *writing = None;
            *idle_since_ms = now_ms;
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
                ..
            } = entry.state
            else {
                return;
            };
            let pieces = usize::try_from(pieces).unwrap_or(usize::MAX);
            entry.state = State::Sealed {
                size,
                served: vec![0; pieces],
                bytes_out: 0,
                largest: 0,
                used_up_ms: None,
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
        if entry.grace_over(now_ms) {
            return Err(ServeError::Gone(Gone::UsedUp));
        }
        let downloads = entry.downloads;
        let before = entry.downloaded();
        let parent = entry.parent;
        let State::Sealed {
            size,
            served,
            bytes_out,
            largest,
            used_up_ms,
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
        let slack = (*size / 4).max(*largest).max(len.min(*size));
        let budget = size
            .saturating_mul(u64::from(downloads))
            .saturating_add(slack);
        let total = bytes_out.saturating_add(len);
        if total > budget {
            let at = used_up_ms.unwrap_or(now_ms);
            entry.end(at, Gone::UsedUp);
            self.dirty.store(true, Ordering::SeqCst);
            return Err(ServeError::Exhausted);
        }
        *bytes_out = total;
        *largest = (*largest).max(len);
        served[index] = served[index].saturating_add(1);
        let first_time = used_up_ms.is_none();
        let after = entry.downloaded();
        let used_up = first_time && after >= downloads;
        if used_up && let State::Sealed { used_up_ms, .. } = &mut entry.state {
            *used_up_ms = Some(now_ms);
        }
        self.dirty.store(true, Ordering::SeqCst);
        Ok(Served {
            parent,
            used_up,
            downloaded: after > before,
        })
    }

    /// Ends a live drop, if `parent` made it (any drop if `None`), and saves
    /// that. Returns its parent, to tell, and whether it's saved (only then
    /// may its clip go).
    pub async fn end(
        &self,
        channel: &ChannelId,
        parent: Option<&ChannelId>,
        reason: Gone,
        now_ms: u64,
    ) -> Option<(ChannelId, bool)> {
        let ended = {
            let mut drops = self.lock();
            let entry = drops
                .get_mut(channel)
                .filter(|e| e.live() && parent.is_none_or(|p| e.parent == *p))?;
            entry.end(now_ms, reason);
            entry.parent
        };
        self.dirty.store(true, Ordering::SeqCst);
        let saved = match self.save().await {
            Ok(()) => true,
            Err(e) => {
                tracing::error!(error = %e, "can't save the links");
                false
            }
        };
        Some((ended, saved))
    }

    /// Whether `channel` is a gone drop whose clip is still there.
    pub fn uncleared(&self, channel: &ChannelId) -> bool {
        matches!(
            self.lock().get(channel).map(|e| &e.state),
            Some(State::Gone { cleared: false, .. })
        )
    }

    /// A gone drop's clip is deleted.
    pub fn cleared(&self, channel: &ChannelId) {
        if let Some(Entry {
            state: State::Gone { cleared, .. },
            ..
        }) = self.lock().get_mut(channel)
        {
            *cleared = true;
            self.dirty.store(true, Ordering::SeqCst);
        }
    }

    /// `parent`'s live drops, and those used up in the last
    /// [`LIST_USED_UP_MS`], newest first.
    pub fn list(&self, parent: &ChannelId, now_ms: u64) -> Vec<DropInfo> {
        let drops = self.lock();
        let listed = |e: &Entry| match e.used_up_ms() {
            Some(at) => at + LIST_USED_UP_MS > now_ms,
            None => e.live() && e.expires_ms > now_ms,
        };
        let mut list: Vec<DropInfo> = drops
            .iter()
            .filter(|(_, e)| e.parent == *parent && listed(e))
            .map(|(c, e)| e.info(c))
            .collect();
        list.sort_unstable_by_key(|d| std::cmp::Reverse(d.created_at_ms));
        list
    }

    /// Ends drops that expired, were used up and past their retries, or
    /// were left open with nothing sent for [`OPEN_IDLE_MS`]; forgets notes
    /// nobody lists anymore, and drops gone for [`KEEP_GONE_MS`] (or the
    /// oldest, past [`MAX_GONE`]); and saves. Returns what ended now, and
    /// the gone drops whose clips are still to be deleted (a deletion that
    /// failed is tried again this way); nothing if it can't save.
    pub async fn reap(&self, now_ms: u64) -> io::Result<Reaped> {
        let mut reaped = Reaped::default();
        {
            let mut drops = self.lock();
            let before = drops.len();
            drops.retain(|_, e| match e.state {
                State::Gone { at_ms, .. } => at_ms + KEEP_GONE_MS > now_ms,
                _ => true,
            });
            let mut gone: Vec<(u64, ChannelId)> = drops
                .iter()
                .filter_map(|(c, e)| match e.state {
                    State::Gone { at_ms, .. } => Some((at_ms, *c)),
                    _ => None,
                })
                .collect();
            if gone.len() > MAX_GONE {
                gone.sort_unstable_by_key(|(at, _)| *at);
                for (_, channel) in &gone[..gone.len() - MAX_GONE] {
                    drops.remove(channel);
                }
            }
            let mut changed = drops.len() != before;
            for (channel, entry) in drops.iter_mut() {
                let abandoned = matches!(
                    entry.state,
                    State::Open { writing: None, idle_since_ms }
                        if idle_since_ms.max(entry.created_ms) + OPEN_IDLE_MS <= now_ms
                );
                if entry.live() && (entry.expires_ms <= now_ms || abandoned) {
                    entry.end(now_ms, Gone::Expired);
                    reaped.ended.push((*channel, entry.parent));
                    changed = true;
                } else if let State::Sealed {
                    used_up_ms: Some(at),
                    ..
                } = entry.state
                    && entry.grace_over(now_ms)
                {
                    entry.end(at, Gone::UsedUp);
                    reaped.ended.push((*channel, entry.parent));
                    changed = true;
                }
                if !entry.live()
                    && entry.note.is_some()
                    && entry
                        .used_up_ms()
                        .is_none_or(|at| at + LIST_USED_UP_MS <= now_ms)
                {
                    entry.note = None;
                    changed = true;
                }
                if let State::Gone { cleared: false, .. } = entry.state {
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
        let file = self.snapshot();
        let saved = match file {
            Ok(file) => persist::save(&self.path, &file, "links").await,
            Err(e) => Err(e),
        };
        if let Err(e) = saved {
            self.dirty.store(true, Ordering::SeqCst);
            return Err(e);
        }
        Ok(())
    }

    /// What [`save`](Self::save) writes: every entry, those this relay
    /// can't read as they were.
    fn snapshot(&self) -> io::Result<File> {
        let mut drops = self.unknown.clone();
        for (c, e) in self.lock().iter() {
            let value = serde_json::to_value(e).map_err(io::Error::other)?;
            drops.insert(hex::encode(c.as_bytes()), value);
        }
        Ok(File {
            format: FORMAT,
            drops,
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<ChannelId, Entry>> {
        self.drops.lock().expect("drops lock poisoned")
    }
}

/// The entries this relay can read, and those it can't, kept as they were.
fn parse_entries(
    raw: HashMap<String, serde_json::Value>,
) -> (
    HashMap<ChannelId, Entry>,
    HashMap<String, serde_json::Value>,
) {
    let mut drops = HashMap::new();
    let mut unknown = HashMap::new();
    for (hex, value) in raw {
        let Some(channel) = hex_id::parse(&hex) else {
            tracing::warn!(key = %hex, "skipping a link that isn't a channel id");
            continue;
        };
        match Entry::deserialize(&value) {
            Ok(entry) => {
                drops.insert(channel, entry);
            }
            Err(e) => {
                tracing::warn!(error = %e, "keeping a link this relay can't read as it is");
                unknown.insert(hex::encode(channel.as_bytes()), value);
            }
        }
    }
    (drops, unknown)
}

/// What [`Drops::reap`] found.
#[derive(Debug, Default)]
pub struct Reaped {
    /// Drops that ended now, and their parents.
    pub ended: Vec<(ChannelId, ChannelId)>,
    /// Gone drops whose clips are still to be deleted.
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

    fn new(parent: u8, channel: u8, downloads: u32, expires_ms: u64, max_open: u32) -> NewDrop {
        NewDrop {
            parent: id(parent),
            channel: id(channel),
            downloads,
            expires_ms,
            max_bytes: None,
            note: Some("note".into()),
            preview: Some("preview".into()),
            write_hash: hash_token("token"),
            max_open,
            free: false,
            per_client: None,
        }
    }

    async fn drops_with(downloads: u32, pieces: u64, size: u64) -> (tempfile::TempDir, Drops) {
        let dir = tempfile::tempdir().unwrap();
        let drops = Drops::open(dir.path()).await.unwrap();
        let expires = NOW + 3_600_000;
        drops
            .create(new(1, 2, downloads, expires, 5), NOW)
            .await
            .unwrap();
        drops.claim(&id(2), pieces, NOW).unwrap();
        drops.seal(&id(2), size).await;
        (dir, drops)
    }

    #[tokio::test]
    async fn a_download_is_every_piece_once() {
        // A quarter of 320 for retries, or one piece: one more piece of 100.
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
        assert_eq!(serve(0), Err(ServeError::Exhausted));
        assert_eq!(serve(0), Err(ServeError::Gone(Gone::UsedUp)));
        // Still listed, as used up.
        let listed = drops.list(&id(1), NOW);
        assert_eq!(listed[0].used_up_at_ms, Some(NOW));
        assert_eq!(listed[0].downloaded, 2);
    }

    #[tokio::test]
    async fn the_last_piece_may_be_asked_for_again_for_a_while() {
        let (_dir, drops) = drops_with(1, 1, 100).await;
        let done = drops.serve(&id(2), 0, 100, NOW).unwrap();
        assert!(done.used_up && done.downloaded);
        assert!(matches!(drops.access(&id(2), NOW), Some(Access::Sealed(_))));
        // The connection broke: asked again, it goes out again, but not a third time.
        let again = drops.serve(&id(2), 0, 100, NOW + 1000).unwrap();
        assert!(!again.used_up && !again.downloaded);
        assert_eq!(
            drops.serve(&id(2), 0, 100, NOW + 2000),
            Err(ServeError::Exhausted)
        );
        assert_eq!(drops.list(&id(1), NOW)[0].downloaded, 1);

        let (_dir, drops) = drops_with(1, 1, 100).await;
        drops.serve(&id(2), 0, 100, NOW).unwrap();
        let later = NOW + RETRY_GRACE_MS;
        assert_eq!(
            drops.access(&id(2), later),
            Some(Access::Gone(Gone::UsedUp))
        );
        assert_eq!(
            drops.serve(&id(2), 0, 100, later),
            Err(ServeError::Gone(Gone::UsedUp))
        );
        let reaped = drops.reap(later).await.unwrap();
        assert_eq!(reaped.ended, [(id(2), id(1))]);
        assert_eq!(reaped.gone, [id(2)]);
        drops.cleared(&id(2));
        assert!(drops.reap(later).await.unwrap().gone.is_empty());
        // Listed as opened for a day, with its note; then forgotten.
        let listed = drops.list(&id(1), later);
        assert_eq!(listed[0].used_up_at_ms, Some(NOW));
        assert!(listed[0].note.is_some());
        let tomorrow = NOW + LIST_USED_UP_MS;
        drops.reap(tomorrow).await.unwrap();
        assert!(drops.list(&id(1), tomorrow).is_empty());
        assert_eq!(drops.lock()[&id(2)].note, None);
    }

    #[tokio::test]
    async fn bytes_beyond_the_downloads_and_slack_are_refused() {
        let (_dir, drops) = drops_with(1, 2, 400).await;
        // 400 for the download, 100 of slack: five pieces of 100.
        for _ in 0..5 {
            drops.serve(&id(2), 0, 100, NOW).unwrap();
        }
        assert_eq!(drops.serve(&id(2), 0, 100, NOW), Err(ServeError::Exhausted));
        assert_eq!(
            drops.serve(&id(2), 0, 100, NOW),
            Err(ServeError::Gone(Gone::UsedUp))
        );
        assert_eq!(drops.access(&id(2), NOW), Some(Access::Gone(Gone::UsedUp)));
        assert!(drops.uncleared(&id(2)));
        assert_eq!(drops.status(&id(2), NOW), None);
        // Piece 1 never went out: nobody has it all, and its sender sees so.
        let listed = drops.list(&id(1), NOW);
        assert_eq!(listed[0].downloaded, 0);
        assert_eq!(listed[0].used_up_at_ms, Some(NOW));
        drops.save().await.unwrap();
        let reopened = Drops::open(drops.path.parent().unwrap()).await.unwrap();
        assert_eq!(reopened.list(&id(1), NOW)[0].downloaded, 0);
    }

    #[tokio::test]
    async fn entries_a_newer_relay_wrote_are_kept_as_they_were() {
        let dir = tempfile::tempdir().unwrap();
        let known = hex::encode([2u8; 32]);
        let newer = hex::encode([3u8; 32]);
        let odd_reason = hex::encode([4u8; 32]);
        let parent = hex::encode([1u8; 32]);
        let file = serde_json::json!({
            "format": 7,
            "drops": {
                known.clone(): {
                    "parent": parent, "created_ms": NOW, "expires_ms": NOW + 1000,
                    "downloads": 1, "state": "open", "idle_since_ms": NOW,
                },
                newer.clone(): {
                    "parent": parent, "created_ms": NOW, "expires_ms": NOW + 1000,
                    "downloads": 1, "state": "two_way", "future": [1, 2, 3],
                },
                odd_reason.clone(): {
                    "parent": parent, "created_ms": NOW, "expires_ms": NOW + 1000,
                    "downloads": 1, "state": "gone", "at_ms": NOW, "reason": "melted",
                },
            },
        });
        let path = dir.path().join(FILE);
        std::fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();

        let drops = Drops::open(dir.path()).await.unwrap();
        assert!(matches!(drops.access(&id(2), NOW), Some(Access::Open(_))));
        assert_eq!(drops.access(&id(3), NOW), Some(Access::Unknown));
        assert_eq!(drops.access(&id(4), NOW), Some(Access::Unknown));
        // Their channels aren't handed out again.
        assert_eq!(
            drops.create(new(1, 3, 1, NOW + 1000, 5), NOW).await,
            Err(CreateError::Exists)
        );
        // A save and a reap keep them, unchanged, for a later upgrade.
        drops.reap(NOW + 10 * KEEP_GONE_MS).await.unwrap();
        drops.save().await.unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["format"], FORMAT);
        assert_eq!(saved["drops"][&newer], file["drops"][&newer]);
        assert_eq!(saved["drops"][&odd_reason], file["drops"][&odd_reason]);
        assert_eq!(saved["drops"][&known]["state"], "gone");
    }

    #[tokio::test]
    async fn one_write_at_a_time_and_none_after_sealing() {
        let dir = tempfile::tempdir().unwrap();
        let drops = Drops::open(dir.path()).await.unwrap();
        let expires = NOW + 1000;
        drops.create(new(1, 2, 1, expires, 1), NOW).await.unwrap();
        assert_eq!(
            drops.create(new(1, 3, 1, expires, 1), NOW).await,
            Err(CreateError::TooMany)
        );
        assert_eq!(
            drops.create(new(4, 2, 1, expires, 1), NOW).await,
            Err(CreateError::Exists)
        );
        let Some(Access::Open(open)) = drops.access(&id(2), NOW) else {
            panic!("open");
        };
        assert!(open.may_write("token"));
        assert!(!open.may_write("tokem"));
        drops.claim(&id(2), 1, NOW).unwrap();
        assert_eq!(drops.claim(&id(2), 1, NOW), Err(WriteError::Busy));
        drops.release(&id(2), NOW);
        drops.claim(&id(2), 1, NOW).unwrap();
        // Not ready yet.
        assert_eq!(drops.serve(&id(2), 0, 1, NOW), Err(ServeError::NotFound));
        assert!(!drops.status(&id(2), NOW).unwrap().ready);
        drops.seal(&id(2), 10).await;
        let status = drops.status(&id(2), NOW).unwrap();
        assert!(status.ready);
        assert_eq!(status.preview.as_deref(), Some("preview"));
        assert_eq!(drops.claim(&id(2), 1, NOW), Err(WriteError::ReadOnly));
        assert_eq!(
            drops.claim(&id(2), 1, expires),
            Err(WriteError::Gone(Gone::Expired))
        );
    }

    #[tokio::test]
    async fn free_spaces_leave_room_for_the_owners() {
        let dir = tempfile::tempdir().unwrap();
        let drops = Drops::open(dir.path()).await.unwrap();
        let expires = NOW + 1000;
        let free = |parent, channel| NewDrop {
            free: true,
            ..new(parent, channel, 1, expires, 5)
        };
        drops.create(free(10, 20), NOW).await.unwrap();
        // Free spaces' drops, up to their share of the relay.
        let entry = drops.lock()[&id(20)].clone();
        drops.lock().extend((1..MAX_OPEN_FREE).map(|i| {
            let mut bytes = [0xee; 32];
            bytes[..8].copy_from_slice(&(i as u64).to_le_bytes());
            (ChannelId::from_bytes(bytes), entry.clone())
        }));
        assert_eq!(
            drops.create(free(11, 21), NOW).await,
            Err(CreateError::TooMany)
        );
        drops.create(new(1, 30, 1, expires, 5), NOW).await.unwrap();
        assert!(!drops.lock()[&id(30)].free);
    }

    #[tokio::test]
    async fn open_drops_nobody_sends_to_end() {
        let dir = tempfile::tempdir().unwrap();
        let drops = Drops::open(dir.path()).await.unwrap();
        let expires = NOW + 24 * 3_600_000;
        drops.create(new(1, 2, 1, expires, 5), NOW).await.unwrap();
        drops.claim(&id(2), 3, NOW).unwrap();
        // Being written: it stays, however long.
        assert!(
            drops
                .reap(NOW + 2 * OPEN_IDLE_MS)
                .await
                .unwrap()
                .ended
                .is_empty()
        );
        // The upload was given up: sendable again for a while, then it ends.
        let released = NOW + 2 * OPEN_IDLE_MS;
        drops.release(&id(2), released);
        assert!(matches!(
            drops.access(&id(2), released),
            Some(Access::Open(_))
        ));
        let reaped = drops.reap(released + OPEN_IDLE_MS).await.unwrap();
        assert_eq!(reaped.ended, [(id(2), id(1))]);
        let entry = &drops.lock()[&id(2)];
        assert_eq!(
            (entry.note.as_deref(), entry.preview.as_deref()),
            (None, None)
        );
        assert_eq!(entry.write_hash, None);
    }

    #[tokio::test]
    async fn the_oldest_gone_drops_are_forgotten_first() {
        let dir = tempfile::tempdir().unwrap();
        let drops = Drops::open(dir.path()).await.unwrap();
        for n in 0..3u8 {
            drops
                .create(new(1, 2 + n, 1, NOW + 1000, 5), NOW)
                .await
                .unwrap();
            drops
                .end(&id(2 + n), None, Gone::Revoked, NOW + u64::from(n))
                .await
                .unwrap();
        }
        let mut entries = drops.lock().clone();
        // As if MAX_GONE were exceeded by one: the oldest goes.
        let filler: Vec<_> = (0..MAX_GONE - 2)
            .map(|i| {
                let mut bytes = [0xee; 32];
                bytes[..8].copy_from_slice(&(i as u64).to_le_bytes());
                let mut e = entries[&id(2)].clone();
                e.state = State::Gone {
                    at_ms: NOW + 10,
                    reason: Gone::Revoked,
                    cleared: true,
                    downloaded: None,
                };
                (ChannelId::from_bytes(bytes), e)
            })
            .collect();
        entries.extend(filler);
        *drops.lock() = entries;
        drops.reap(NOW + 20).await.unwrap();
        let kept = drops.lock();
        assert_eq!(kept.len(), MAX_GONE);
        assert!(!kept.contains_key(&id(2)));
        assert!(kept.contains_key(&id(3)));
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
        assert_eq!(reaped.ended, [(id(2), id(1))]);
        assert_eq!(reaped.gone, [id(2)]);
        assert_eq!(
            drops.access(&id(2), later),
            Some(Access::Gone(Gone::Expired))
        );
        assert!(drops.list(&id(1), later).is_empty());
        let reaped = drops.reap(later + KEEP_GONE_MS).await.unwrap();
        assert!(reaped.gone.is_empty());
        assert_eq!(drops.access(&id(2), later + KEEP_GONE_MS), None);
    }
}
