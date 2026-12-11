//! Which spaces the relay knows, and on which plan.
//!
//! A space (channel) is registered by its first request: with the relay's
//! account key it gets the owner's account, and on a public relay anyone
//! may register one on the free plan. After that its members need no key.
//! Registrations live in `{data dir}/accounts.json`, since joiners depend on
//! them; the per-IP and per-day counters are in memory only. The owner's
//! spaces are saved at once; free ones with the next reap, at most a minute
//! later, since a free space lost in a crash just registers again.
//!
//! Free spaces unused for [`FORGET_FREE_AFTER_DAYS`] are forgotten: their
//! clips are long gone, and their next request just registers them again.
//!
//! A free space a live premium key upgrades ([`crate::keys`]) gets the
//! premium plan instead, and isn't forgotten.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use yacs_core::ChannelId;
use yacs_core::api::{DropLimits, Plan, SpaceCount, SpaceLimits};

use crate::clients::{Client, DailyQuota};
use crate::config::{Config, Drops};
use crate::keys::Keys;
use crate::persist;

const FILE: &str = "accounts.json";
pub const FORGET_FREE_AFTER_DAYS: u64 = 30;
const DAY_MS: u64 = 24 * 3600 * 1000;
/// Links a space of the owner's may have open at once.
pub const OWNER_DROPS_OPEN: u32 = 20;
/// Links a free space may have open at once, and their downloads.
pub const FREE_DROPS_OPEN: u32 = 3;
pub const FREE_DROP_DOWNLOADS: u32 = 2;
/// Premium links: their largest clip, longest life, most downloads, and how
/// many a space may have open at once.
pub const PREMIUM_DROP_BYTES: u64 = 1_000_000_000;
pub const PREMIUM_DROP_TTL_SECS: u64 = 3 * 24 * 3600;
pub const PREMIUM_DROP_DOWNLOADS: u32 = 5;
pub const PREMIUM_DROPS_OPEN: u32 = 10;

/// Whose space it is. The owner holds the relay's account key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Account {
    Owner,
    Free,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Registration {
    account: Account,
    /// Days since 1970 (UTC) the space was last used.
    used_day: u64,
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    /// By hex channel id.
    #[serde(default)]
    spaces: HashMap<String, Registration>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// No key, or the wrong one.
    Unauthorized,
    /// This address created its share of spaces today.
    TooManySpaces,
}

/// What a request was its space's first of, for the stats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seen {
    /// The space was used today already.
    Before,
    FirstToday,
    /// It just registered.
    New,
}

/// A space's limits, resolved for one request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub plan: Plan,
    pub default_ttl_ms: u64,
    pub max_ttl_ms: u64,
    /// Chunks included; `None` means only the disk quota.
    pub max_clip_bytes: Option<u64>,
    pub daily_transfer: Option<u64>,
    pub max_clips: usize,
    /// New clips are refused once the store holds this much, all spaces'
    /// together; `None` means only the disk quota.
    pub disk_share: Option<u64>,
    /// `None`: the space may not send links.
    pub drops: Option<DropLimits>,
}

impl Limits {
    pub fn unlimited(config: &Config) -> Self {
        Self {
            plan: Plan::Unlimited,
            default_ttl_ms: config.default_ttl.as_millis() as u64,
            max_ttl_ms: config.max_ttl.as_millis() as u64,
            max_clip_bytes: None,
            daily_transfer: None,
            max_clips: config.max_clips_per_channel,
            disk_share: None,
            drops: (config.drops != Drops::Off).then(|| DropLimits {
                max_bytes: None,
                max_ttl_secs: config.drop_ttl().as_secs(),
                max_downloads: config.drop_max_downloads,
                max_open: OWNER_DROPS_OPEN,
            }),
        }
    }

    pub fn free(config: &Config) -> Self {
        let max_ttl = config.max_ttl.min(config.free_max_ttl);
        Self {
            plan: Plan::Free,
            default_ttl_ms: config.default_ttl.min(max_ttl).as_millis() as u64,
            max_ttl_ms: max_ttl.as_millis() as u64,
            max_clip_bytes: Some(config.free_max_size.as_u64()),
            daily_transfer: Some(config.free_daily_transfer.as_u64()),
            max_clips: config.max_clips_per_channel,
            disk_share: Some(config.free_disk()),
            drops: (config.drops == Drops::All).then(|| DropLimits {
                max_bytes: Some(config.free_drop_max_size.as_u64()),
                max_ttl_secs: config.free_drop_max_ttl.min(max_ttl).as_secs(),
                max_downloads: FREE_DROP_DOWNLOADS,
                max_open: FREE_DROPS_OPEN,
            }),
        }
    }

    pub fn premium(config: &Config) -> Self {
        let max_ttl = config.max_ttl.min(config.premium_max_ttl);
        let max_clip = config.premium_max_size.as_u64();
        Self {
            plan: Plan::Premium,
            default_ttl_ms: config.default_ttl.min(max_ttl).as_millis() as u64,
            max_ttl_ms: max_ttl.as_millis() as u64,
            max_clip_bytes: Some(max_clip),
            daily_transfer: Some(config.premium_daily_transfer.as_u64()),
            max_clips: config.max_clips_per_channel,
            disk_share: Some(config.premium_disk()),
            drops: (config.drops != Drops::Off).then(|| DropLimits {
                max_bytes: Some(PREMIUM_DROP_BYTES.min(max_clip)),
                max_ttl_secs: PREMIUM_DROP_TTL_SECS
                    .min(max_ttl.as_secs())
                    .min(config.drop_ttl().as_secs()),
                max_downloads: PREMIUM_DROP_DOWNLOADS.min(config.drop_max_downloads),
                max_open: PREMIUM_DROPS_OPEN,
            }),
        }
    }

    /// `premium`: a live premium key upgrades the space.
    pub fn of(account: Account, premium: bool, config: &Config) -> Self {
        match (account, premium) {
            (Account::Owner, _) => Self::unlimited(config),
            (Account::Free, true) => Self::premium(config),
            (Account::Free, false) => Self::free(config),
        }
    }

    pub fn report(&self, transfer_used_bytes: u64) -> SpaceLimits {
        SpaceLimits {
            plan: self.plan,
            default_ttl_secs: self.default_ttl_ms / 1000,
            max_ttl_secs: self.max_ttl_ms / 1000,
            max_clip_bytes: self.max_clip_bytes,
            daily_transfer_bytes: self.daily_transfer,
            transfer_used_bytes: match self.daily_transfer {
                Some(_) => transfer_used_bytes,
                None => 0,
            },
            max_clips: self.max_clips,
            drops: self.drops,
        }
    }
}

/// A count that starts over each day.
#[derive(Clone, Copy, Default)]
struct Daily {
    day: u64,
    count: u64,
}

impl Daily {
    fn get(&self, today: u64) -> u64 {
        if self.day == today { self.count } else { 0 }
    }

    fn set(&mut self, today: u64, count: u64) {
        *self = Self { day: today, count };
    }
}

pub struct Accounts {
    path: PathBuf,
    /// Premium keys and the spaces they upgrade.
    pub keys: Keys,
    spaces: Mutex<HashMap<ChannelId, Registration>>,
    /// Used days changed since the last save.
    dirty: AtomicBool,
    /// Serializes saves, so an older snapshot never replaces a newer one.
    saving: tokio::sync::Mutex<()>,
    new_spaces: DailyQuota,
    /// Bytes each address uploaded to free spaces today.
    free_uploads: DailyQuota,
    transfer: Mutex<HashMap<ChannelId, Daily>>,
}

pub fn day(now_ms: u64) -> u64 {
    now_ms / DAY_MS
}

/// What a request's key says about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyGiven {
    /// None, a premium key (which only `/api/v1/premium` takes), or any key
    /// on a relay without an account key to check it against.
    Nothing,
    Owner,
    Wrong,
}

/// Checks `key` against the relay's account key, comparing digests in
/// constant time, so neither the key nor its length leaks.
pub fn check_key(config: &Config, key: Option<&str>) -> KeyGiven {
    match (key, &config.access_token) {
        (Some(given), Some(_)) if yacs_core::is_premium_key(given) => KeyGiven::Nothing,
        (Some(given), Some(expected)) => {
            let (given, expected) = (Sha256::digest(given), Sha256::digest(expected));
            match bool::from(given.ct_eq(&expected)) {
                true => KeyGiven::Owner,
                false => KeyGiven::Wrong,
            }
        }
        // Nothing to check a key against: an open relay, or a public one
        // without an owner. Ignore it, as relays before 0.5 did.
        (Some(_), None) | (None, _) => KeyGiven::Nothing,
    }
}

impl Accounts {
    /// A damaged file is replaced by the previous save (`accounts.json.bak`),
    /// and kept as `accounts.json.damaged`. Without a good backup the relay
    /// won't start: starting empty would drop the owner's spaces to free.
    pub async fn open(data_dir: &Path) -> io::Result<Self> {
        let path = data_dir.join(FILE);
        let file: File = persist::open(&path, "registrations").await?;
        let keys = Keys::open(data_dir).await?;
        let spaces = file
            .spaces
            .into_iter()
            .filter_map(|(hex, r)| {
                let bytes: [u8; 32] = hex::decode(hex).ok()?.try_into().ok()?;
                Some((ChannelId::from_bytes(bytes), r))
            })
            .collect();
        Ok(Self {
            path,
            keys,
            spaces: Mutex::new(spaces),
            dirty: AtomicBool::new(false),
            saving: tokio::sync::Mutex::new(()),
            new_spaces: DailyQuota::default(),
            free_uploads: DailyQuota::default(),
            transfer: Mutex::new(HashMap::new()),
        })
    }

    /// The account of `channel` for a request carrying `key`, from `client`,
    /// and whether the space is new or wasn't used yet today. Registers the
    /// space if it's new and may be. `Ok(None)`: a relay
    /// without accounts, where every space is unlimited.
    pub async fn authorize(
        &self,
        config: &Config,
        channel: &ChannelId,
        key: Option<&str>,
        client: Client,
        now_ms: u64,
    ) -> Result<Option<(Account, Seen)>, Refusal> {
        let today = day(now_ms);
        let owner = match check_key(config, key) {
            KeyGiven::Owner => true,
            KeyGiven::Nothing => false,
            KeyGiven::Wrong => return Err(Refusal::Unauthorized),
        };
        if !config.public && config.access_token.is_none() {
            return Ok(None);
        }

        let registered = {
            let mut spaces = self.spaces();
            match spaces.get_mut(channel) {
                Some(r) if owner && r.account != Account::Owner => None,
                Some(r) => {
                    let mut seen = Seen::Before;
                    if r.used_day != today {
                        r.used_day = today;
                        self.dirty.store(true, Ordering::SeqCst);
                        seen = Seen::FirstToday;
                    }
                    Some((r.account, seen))
                }
                None => None,
            }
        };
        if let Some(registered) = registered {
            return Ok(Some(registered));
        }

        let account = match (owner, config.public) {
            (true, _) => {
                // The owner's now: it needs no premium slot.
                self.keys.release(channel).await;
                Account::Owner
            }
            (false, true) => {
                let limit = u64::from(config.new_spaces_per_ip);
                if !self.new_spaces.take(&client, 1, limit, today) {
                    return Err(Refusal::TooManySpaces);
                }
                Account::Free
            }
            (false, false) => return Err(Refusal::Unauthorized),
        };
        self.spaces().insert(
            *channel,
            Registration {
                account,
                used_day: today,
            },
        );
        if account == Account::Free {
            // Saved with the next reap: anyone can register free spaces, and
            // saving each one would rewrite the whole file every time.
            self.dirty.store(true, Ordering::SeqCst);
        } else if let Err(e) = self.save().await {
            // Still registered in memory; the next save writes it.
            self.dirty.store(true, Ordering::SeqCst);
            tracing::error!(error = %e, "can't save the registered spaces");
        }
        Ok(Some((account, Seen::New)))
    }

    /// Counts `bytes` against the space's daily transfer, unless they'd go
    /// over `limit`.
    pub fn charge(&self, channel: &ChannelId, bytes: u64, limit: Option<u64>, now_ms: u64) -> bool {
        let Some(limit) = limit else { return true };
        let today = day(now_ms);
        let mut transfer = self.transfer.lock().expect("transfer lock poisoned");
        let used = transfer.entry(*channel).or_default();
        let total = used.get(today).saturating_add(bytes);
        if total > limit {
            return false;
        }
        used.set(today, total);
        true
    }

    /// Gives back `bytes` charged earlier today, for an upload that failed.
    pub fn refund(&self, channel: &ChannelId, bytes: u64, now_ms: u64) {
        let today = day(now_ms);
        let mut transfer = self.transfer.lock().expect("transfer lock poisoned");
        if let Some(used) = transfer.get_mut(channel) {
            let left = used.get(today).saturating_sub(bytes);
            used.set(today, left);
        }
    }

    /// Counts `bytes` uploaded to a free space against `client`'s daily
    /// `limit`, unless they'd go over.
    pub fn charge_upload(&self, client: &Client, bytes: u64, limit: u64, now_ms: u64) -> bool {
        self.free_uploads.take(client, bytes, limit, day(now_ms))
    }

    /// Gives back what [`charge_upload`](Self::charge_upload) took today.
    pub fn refund_upload(&self, client: &Client, bytes: u64, now_ms: u64) {
        self.free_uploads.give_back(client, bytes, day(now_ms));
    }

    /// Bytes the space moved today.
    pub fn transferred(&self, channel: &ChannelId, now_ms: u64) -> u64 {
        let transfer = self.transfer.lock().expect("transfer lock poisoned");
        transfer.get(channel).map_or(0, |d| d.get(day(now_ms)))
    }

    /// The limits of a request to `channel`, which is `account`'s.
    pub fn limits_of(
        &self,
        account: Account,
        channel: &ChannelId,
        config: &Config,
        now_ms: u64,
    ) -> Limits {
        // Only while the relay takes premium keys: one gone private, or without
        // its account key, has no admin API left to revoke them with.
        let premium =
            account == Account::Free && config.premium() && self.keys.premium(channel, now_ms);
        Limits::of(account, premium, config)
    }

    /// Drops yesterday's counters and long-unused free spaces, and saves
    /// what changed. Premium spaces aren't forgotten.
    pub async fn prune(&self, now_ms: u64) -> io::Result<()> {
        let today = day(now_ms);
        let premium = self.keys.premium_channels(now_ms);
        self.new_spaces.prune(today);
        self.free_uploads.prune(today);
        self.transfer
            .lock()
            .expect("transfer lock poisoned")
            .retain(|_, d| d.day == today);
        {
            let mut spaces = self.spaces();
            let before = spaces.len();
            spaces.retain(|channel, r| {
                r.account != Account::Free
                    || r.used_day + FORGET_FREE_AFTER_DAYS > today
                    || premium.contains(channel)
            });
            if spaces.len() != before {
                self.dirty.store(true, Ordering::SeqCst);
            }
        }
        if self.dirty.load(Ordering::SeqCst) {
            self.save().await?;
        }
        Ok(())
    }

    /// Writes all registrations, replacing the file in one step.
    pub async fn save(&self) -> io::Result<()> {
        let _saving = self.saving.lock().await;
        self.dirty.store(false, Ordering::SeqCst);
        // Encoded without the lock, which every request takes.
        let spaces = self.spaces().clone();
        let file = File {
            spaces: spaces
                .iter()
                .map(|(c, r)| (hex::encode(c.as_bytes()), r.clone()))
                .collect(),
        };
        let written = persist::save(&self.path, &file, "registrations");
        if let Err(e) = written.await {
            self.dirty.store(true, Ordering::SeqCst);
            return Err(e);
        }
        Ok(())
    }

    /// How many spaces there are, and how many were used lately.
    pub fn census(&self, now_ms: u64) -> SpaceCount {
        let today = day(now_ms);
        let premium = self.keys.premium_channels(now_ms);
        let mut count = SpaceCount {
            owner: 0,
            free: 0,
            premium: 0,
            active_today: 0,
            active_week: 0,
        };
        for (channel, r) in self.spaces().iter() {
            match r.account {
                Account::Owner => count.owner += 1,
                Account::Free if premium.contains(channel) => count.premium += 1,
                Account::Free => count.free += 1,
            }
            count.active_today += u64::from(r.used_day == today);
            count.active_week += u64::from(r.used_day + 7 > today);
        }
        count
    }

    /// The limits `channel` has now, without registering or touching it.
    /// A space the relay forgot (or never knew) gets the free plan's.
    pub fn limits(&self, config: &Config, channel: &ChannelId, now_ms: u64) -> Limits {
        if !config.public && config.access_token.is_none() {
            return Limits::unlimited(config);
        }
        match self.account(channel) {
            Some(account) => self.limits_of(account, channel, config, now_ms),
            None => Limits::free(config),
        }
    }

    pub fn account(&self, channel: &ChannelId) -> Option<Account> {
        self.spaces().get(channel).map(|r| r.account)
    }

    fn spaces(&self) -> std::sync::MutexGuard<'_, HashMap<ChannelId, Registration>> {
        self.spaces.lock().expect("spaces lock poisoned")
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;

    fn register(accounts: &Accounts, byte: u8) -> ChannelId {
        let channel = ChannelId::from_bytes([byte; 32]);
        let registration = Registration {
            account: Account::Owner,
            used_day: 1,
        };
        accounts.spaces().insert(channel, registration);
        channel
    }

    #[tokio::test]
    async fn a_damaged_file_falls_back_to_the_previous_save() {
        let dir = tempfile::tempdir().unwrap();
        let accounts = Accounts::open(dir.path()).await.unwrap();
        let first = register(&accounts, 1);
        accounts.save().await.unwrap();
        let second = register(&accounts, 2);
        accounts.save().await.unwrap();
        std::fs::write(dir.path().join(FILE), b"{\"spa").unwrap();

        let reopened = Accounts::open(dir.path()).await.unwrap();
        assert_eq!(reopened.account(&first), Some(Account::Owner));
        // Registered after the save the backup holds.
        assert_eq!(reopened.account(&second), None);
        // The damaged file is kept for a look, and replaced by the backup,
        // so the next save doesn't back up the damage.
        let damaged = std::fs::read(dir.path().join("accounts.json.damaged")).unwrap();
        assert_eq!(damaged, b"{\"spa");
        drop(reopened);
        let again = Accounts::open(dir.path()).await.unwrap();
        again.save().await.unwrap();
        std::fs::write(dir.path().join(FILE), b"").unwrap();
        let last = Accounts::open(dir.path()).await.unwrap();
        assert_eq!(last.account(&first), Some(Account::Owner));
    }

    #[tokio::test]
    async fn premium_spaces_are_not_forgotten_while_their_key_lives() {
        let dir = tempfile::tempdir().unwrap();
        let accounts = Accounts::open(dir.path()).await.unwrap();
        let (premium, free) = (
            ChannelId::from_bytes([1; 32]),
            ChannelId::from_bytes([2; 32]),
        );
        for channel in [premium, free] {
            let registration = Registration {
                account: Account::Free,
                used_day: 1,
            };
            accounts.spaces().insert(channel, registration);
        }
        let (key, info) = accounts.keys.make(1, None, None, DAY_MS).await.unwrap();
        accounts
            .keys
            .attach(&key, &premium, None, DAY_MS)
            .await
            .unwrap();

        let later = (1 + FORGET_FREE_AFTER_DAYS) * DAY_MS;
        accounts.prune(later).await.unwrap();
        assert_eq!(accounts.account(&premium), Some(Account::Free));
        assert_eq!(accounts.account(&free), None);
        let config = Config::try_parse_from(["yacs-server", "--public", "--access-token", "k"])
            .unwrap()
            .validate()
            .unwrap();
        assert_eq!(
            accounts.limits(&config, &premium, later).plan,
            Plan::Premium
        );
        let census = accounts.census(later);
        assert_eq!((census.free, census.premium), (0, 1));
        // A relay that stopped taking premium keys has no admin API left to
        // revoke them with: its premium spaces are free.
        let private = Config::try_parse_from(["yacs-server", "--access-token", "k"])
            .unwrap()
            .validate()
            .unwrap();
        assert_eq!(accounts.limits(&private, &premium, later).plan, Plan::Free);

        // Revoked: a free space like any other.
        accounts.keys.revoke(&info.id, later).await.unwrap();
        assert_eq!(accounts.limits(&config, &premium, later).plan, Plan::Free);
        accounts.prune(later).await.unwrap();
        assert_eq!(accounts.account(&premium), None);
    }

    #[test]
    fn premium_links_last_no_longer_than_the_owners() {
        let parse = |args: &[&str]| {
            let argv = [
                "yacs-server",
                "--public",
                "--access-token",
                "k",
                "--max-ttl",
                "7d",
            ];
            Config::try_parse_from(argv.iter().chain(args))
                .unwrap()
                .validate()
                .unwrap()
        };
        let ttl = |config: &Config| Limits::premium(config).drops.unwrap().max_ttl_secs;
        assert_eq!(ttl(&parse(&[])), PREMIUM_DROP_TTL_SECS);
        assert_eq!(ttl(&parse(&["--drop-max-ttl", "1h"])), 3600);
    }

    #[test]
    fn the_account_key_is_checked_and_a_premium_key_ignored() {
        let config = Config::try_parse_from(["yacs-server", "--access-token", "s3cret"])
            .unwrap()
            .validate()
            .unwrap();
        assert_eq!(check_key(&config, Some("s3cret")), KeyGiven::Owner);
        assert_eq!(check_key(&config, Some("s3cre")), KeyGiven::Wrong);
        assert_eq!(check_key(&config, Some("yacs_acct_x")), KeyGiven::Nothing);
        assert_eq!(check_key(&config, None), KeyGiven::Nothing);
    }

    /// Starting empty would quietly drop the owner's spaces to the free plan.
    #[tokio::test]
    async fn without_a_good_backup_a_damaged_file_stops_the_relay() {
        let dir = tempfile::tempdir().unwrap();
        let accounts = Accounts::open(dir.path()).await.unwrap();
        register(&accounts, 1);
        // The first save has nothing to back up.
        accounts.save().await.unwrap();
        std::fs::write(dir.path().join(FILE), b"{\"spa").unwrap();
        let opened = Accounts::open(dir.path()).await;
        assert_eq!(opened.err().unwrap().kind(), io::ErrorKind::InvalidData);

        std::fs::write(dir.path().join("accounts.json.bak"), b"nope").unwrap();
        let opened = Accounts::open(dir.path()).await;
        assert_eq!(opened.err().unwrap().kind(), io::ErrorKind::InvalidData);
    }
}
