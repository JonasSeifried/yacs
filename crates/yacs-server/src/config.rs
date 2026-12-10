use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use bytesize::ByteSize;
use clap::Parser;

/// Every setting can be given as a flag or as the `YACS_*` environment variable.
#[derive(Debug, Clone, Parser)]
#[command(name = "yacs-server", version, about = "Self-hosted YACS relay")]
pub struct Config {
    /// Address to listen on.
    #[arg(long, env = "YACS_BIND", default_value = "0.0.0.0:8080")]
    pub bind: SocketAddr,

    /// Where encrypted clips are stored.
    #[arg(long, env = "YACS_DATA_DIR", default_value = "./data")]
    pub data_dir: PathBuf,

    /// TTL for clips whose sender didn't ask for one.
    #[arg(long, env = "YACS_DEFAULT_TTL", default_value = "15m", value_parser = humantime::parse_duration)]
    pub default_ttl: Duration,

    /// Longest TTL a sender may ask for; longer requests are clamped.
    #[arg(long, env = "YACS_MAX_TTL", default_value = "24h", value_parser = humantime::parse_duration)]
    pub max_ttl: Duration,

    /// Largest clip sent in one piece (encrypted size). Big files go as
    /// chunks, which only the disk quota limits.
    #[arg(long, env = "YACS_MAX_SIZE", default_value = "20MB")]
    pub max_size: ByteSize,

    /// History length per channel; the oldest clip is evicted beyond this.
    #[arg(long, env = "YACS_MAX_CLIPS_PER_CHANNEL", default_value_t = 50)]
    pub max_clips_per_channel: usize,

    /// Total disk space for all channels, uploads in progress included. New
    /// clips are refused when it's full.
    #[arg(long, env = "YACS_MAX_DISK", default_value = "25GB")]
    pub max_disk: ByteSize,

    /// The relay owner's account key. Creating a space needs it (unless the
    /// relay is public); joining one doesn't. Spaces created with it get only
    /// the limits above.
    #[arg(long, env = "YACS_ACCESS_TOKEN", hide_env_values = true)]
    pub access_token: Option<String>,

    /// A key that only reads the relay's usage totals (`GET /api/v1/stats`),
    /// for a monitor like Uptime Kuma. The account key reads them too.
    #[arg(long, env = "YACS_STATS_TOKEN", hide_env_values = true)]
    pub stats_token: Option<String>,

    /// Let anyone create spaces, on the free plan below. Run it behind a
    /// reverse proxy that sets `X-Forwarded-For` to the client's address.
    #[arg(long, env = "YACS_PUBLIC", value_parser = clap::builder::BoolishValueParser::new())]
    pub public: bool,

    /// Free plan: largest clip, chunks included.
    #[arg(long, env = "YACS_FREE_MAX_SIZE", default_value = "10MB")]
    pub free_max_size: ByteSize,

    /// Free plan: longest TTL.
    #[arg(long, env = "YACS_FREE_MAX_TTL", default_value = "1h", value_parser = humantime::parse_duration)]
    pub free_max_ttl: Duration,

    /// Free plan: disk space all free spaces may fill together, so they leave
    /// the rest to the owner's. Half of the max disk if not set.
    // A string, so the compose files can pass it on empty.
    #[arg(long, env = "YACS_FREE_MAX_DISK")]
    pub free_max_disk: Option<String>,

    /// `free_max_disk` in bytes, set by `validate`.
    #[arg(skip)]
    free_disk: u64,

    /// Free plan: bytes a space may upload and download per day.
    #[arg(long, env = "YACS_FREE_DAILY_TRANSFER", default_value = "500MB")]
    pub free_daily_transfer: ByteSize,

    /// Premium plan (spaces upgraded with a premium key, on a public relay
    /// with an account key): largest clip, chunks included.
    #[arg(long, env = "YACS_PREMIUM_MAX_SIZE", default_value = "5GB")]
    pub premium_max_size: ByteSize,

    /// Premium plan: longest TTL, at most `YACS_MAX_TTL`.
    #[arg(long, env = "YACS_PREMIUM_MAX_TTL", default_value = "7d", value_parser = humantime::parse_duration)]
    pub premium_max_ttl: Duration,

    /// Premium plan: bytes a space may upload and download per day.
    #[arg(long, env = "YACS_PREMIUM_DAILY_TRANSFER", default_value = "20GB")]
    pub premium_daily_transfer: ByteSize,

    /// Premium plan: disk space premium and free spaces may fill together,
    /// so they leave the rest to the owner's. Three quarters of the max disk
    /// if not set.
    // A string, so the compose files can pass it on empty.
    #[arg(long, env = "YACS_PREMIUM_MAX_DISK")]
    pub premium_max_disk: Option<String>,

    /// `premium_max_disk` in bytes, set by `validate`.
    #[arg(skip)]
    premium_disk: u64,

    /// Public relay: bytes one IP address may upload to free spaces per day,
    /// all its spaces together. Clips are stored until they expire, so this
    /// bounds the disk one address can fill.
    #[arg(long, env = "YACS_FREE_DAILY_UPLOAD_PER_IP", default_value = "1GB")]
    pub free_daily_upload_per_ip: ByteSize,

    /// Public relay: new spaces one IP address may create per day.
    #[arg(long, env = "YACS_NEW_SPACES_PER_IP", default_value_t = 10)]
    pub new_spaces_per_ip: u32,

    /// Public relay: API requests per minute from one IP address, in bursts
    /// of up to a fifth of it.
    #[arg(long, env = "YACS_REQUESTS_PER_MINUTE", default_value_t = 600)]
    pub requests_per_minute: u32,

    /// Your privacy policy; `/privacy` redirects to it and the apps link it.
    #[arg(long, env = "YACS_PRIVACY_URL")]
    pub privacy_url: Option<String>,

    /// Your imprint (Impressum); `/imprint` redirects to it and the apps link it.
    #[arg(long, env = "YACS_IMPRINT_URL")]
    pub imprint_url: Option<String>,

    /// Which spaces may send links ("Send as link"): the owner's and
    /// premium ones (on a relay without accounts, every space), all (free
    /// ones too), or none.
    #[arg(long, env = "YACS_DROPS", value_enum, default_value_t = Drops::Owner)]
    pub drops: Drops,

    /// Longest a link of the owner's may work. The max TTL if not set.
    // A string, so the compose files can pass it on empty.
    #[arg(long, env = "YACS_DROP_MAX_TTL")]
    pub drop_max_ttl: Option<String>,

    /// `drop_max_ttl` parsed, set by `validate`.
    #[arg(skip)]
    drop_ttl: Duration,

    /// Most downloads a link of the owner's may allow (at most 1000).
    #[arg(long, env = "YACS_DROP_MAX_DOWNLOADS", default_value_t = 10)]
    pub drop_max_downloads: u32,

    /// Free plan (with `YACS_DROPS=all`): largest link, chunks included.
    #[arg(long, env = "YACS_FREE_DROP_MAX_SIZE", default_value = "10MB")]
    pub free_drop_max_size: ByteSize,

    /// Free plan (with `YACS_DROPS=all`): longest a link may work.
    #[arg(long, env = "YACS_FREE_DROP_MAX_TTL", default_value = "1h", value_parser = humantime::parse_duration)]
    pub free_drop_max_ttl: Duration,

    /// Public relay: links one IP address may make for free spaces per day.
    #[arg(long, env = "YACS_NEW_DROPS_PER_IP", default_value_t = 10)]
    pub new_drops_per_ip: u32,

    /// Where to report a link that carries something it shouldn't; `/abuse`
    /// redirects to it and the page that opens links shows it.
    #[arg(long, env = "YACS_ABUSE_URL")]
    pub abuse_url: Option<String>,
}

/// Most downloads `YACS_DROP_MAX_DOWNLOADS` may allow: the relay counts
/// each piece's downloads in 16 bits, with room for retries.
const MAX_DROP_DOWNLOADS: u32 = 1000;

/// See [`Config::drops`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Drops {
    Owner,
    All,
    Off,
}

impl Config {
    /// Longest a link of the owner's may work (see `drop_max_ttl`).
    pub fn drop_ttl(&self) -> Duration {
        self.drop_ttl
    }

    /// Disk space free spaces may fill together (see `free_max_disk`).
    pub fn free_disk(&self) -> u64 {
        self.free_disk
    }

    /// Disk space premium and free spaces may fill together (see
    /// `premium_max_disk`).
    pub fn premium_disk(&self) -> u64 {
        self.premium_disk
    }

    /// The relay takes premium keys: it's public, and has an owner to make them.
    pub fn premium(&self) -> bool {
        self.public && self.access_token.is_some()
    }

    /// Reject settings that parse but make no sense together.
    pub fn validate(mut self) -> Result<Self, String> {
        if self.default_ttl.is_zero() || self.max_ttl.is_zero() {
            return Err("TTLs must be greater than zero".into());
        }
        if self.default_ttl > self.max_ttl {
            return Err(format!(
                "default TTL ({}) is longer than max TTL ({})",
                humantime::format_duration(self.default_ttl),
                humantime::format_duration(self.max_ttl)
            ));
        }
        if self.max_clips_per_channel == 0 {
            return Err("max clips per channel must be at least 1".into());
        }
        if self.max_size > self.max_disk {
            return Err("max size is larger than max disk".into());
        }
        for token in [&mut self.access_token, &mut self.stats_token] {
            if token.as_deref().is_some_and(|t| t.trim().is_empty()) {
                *token = None;
            }
        }
        if self
            .access_token
            .as_deref()
            .is_some_and(yacs_core::is_premium_key)
        {
            return Err(format!(
                "the account key can't be a premium key (starting with {})",
                yacs_core::PREMIUM_KEY_PREFIX
            ));
        }
        if self.drop_max_downloads == 0 {
            return Err("a link must allow at least one download".into());
        }
        if self.drop_max_downloads > MAX_DROP_DOWNLOADS {
            return Err(format!(
                "a link may allow at most {MAX_DROP_DOWNLOADS} downloads"
            ));
        }
        self.drop_ttl = match self.drop_max_ttl.as_deref().map(str::trim) {
            None | Some("") => self.max_ttl,
            Some(ttl) => {
                humantime::parse_duration(ttl).map_err(|e| format!("drop max TTL {ttl:?}: {e}"))?
            }
        };
        if self.drop_ttl.is_zero() || self.free_drop_max_ttl.is_zero() {
            return Err("links' TTLs must be greater than zero".into());
        }
        for url in [
            &mut self.privacy_url,
            &mut self.imprint_url,
            &mut self.abuse_url,
        ] {
            if url.as_deref().is_some_and(|u| u.trim().is_empty()) {
                *url = None;
            }
            if let Some(u) = url.as_deref()
                && !u.starts_with("https://")
                && !u.starts_with("http://")
            {
                return Err(format!("{u} isn't a web address (http:// or https://)"));
            }
        }
        let max = self.max_disk.as_u64();
        self.free_disk = match self.free_max_disk.as_deref().map(str::trim) {
            None | Some("") => max / 2,
            Some(size) => size
                .parse::<ByteSize>()
                .map_err(|e| format!("free max disk {size:?}: {e}"))?
                .as_u64()
                .min(max),
        };
        self.premium_disk = match self.premium_max_disk.as_deref().map(str::trim) {
            None | Some("") => max / 4 * 3,
            Some(size) => size
                .parse::<ByteSize>()
                .map_err(|e| format!("premium max disk {size:?}: {e}"))?
                .as_u64()
                .min(max),
        };
        if self.public {
            if self.premium_max_ttl.is_zero() {
                return Err("the premium plan's TTL must be greater than zero".into());
            }
            if self.free_max_ttl.is_zero() {
                return Err("the free plan's TTL must be greater than zero".into());
            }
            if self.requests_per_minute == 0 {
                return Err("requests per minute must be at least 1".into());
            }
        }
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Config, String> {
        let argv = std::iter::once("yacs-server").chain(args.iter().copied());
        Config::try_parse_from(argv).unwrap().validate()
    }

    #[test]
    fn defaults_match_the_plan() {
        let c = parse(&[]).unwrap();
        assert_eq!(c.default_ttl, Duration::from_secs(15 * 60));
        assert_eq!(c.max_ttl, Duration::from_secs(24 * 3600));
        assert_eq!(c.max_size, ByteSize::mb(20));
        assert_eq!(c.max_clips_per_channel, 50);
        assert_eq!(c.max_disk, ByteSize::gb(25));
        assert_eq!(c.access_token, None);
        assert!(!c.public);
        assert_eq!(c.free_max_size, ByteSize::mb(10));
        assert_eq!(c.free_max_ttl, Duration::from_secs(3600));
        assert_eq!(c.free_daily_transfer, ByteSize::mb(500));
        assert_eq!(c.free_daily_upload_per_ip, ByteSize::gb(1));
        assert_eq!(c.free_disk(), ByteSize::gb(25).as_u64() / 2);
        assert_eq!(c.drops, Drops::Owner);
        assert_eq!(c.drop_ttl(), c.max_ttl);
        assert_eq!(c.drop_max_downloads, 10);
        assert_eq!(c.free_drop_max_size, ByteSize::mb(10));
        assert_eq!(c.free_drop_max_ttl, Duration::from_secs(3600));
        assert_eq!(c.new_drops_per_ip, 10);
        assert_eq!(c.abuse_url, None);
        assert_eq!(c.premium_max_size, ByteSize::gb(5));
        assert_eq!(c.premium_max_ttl, Duration::from_secs(7 * 24 * 3600));
        assert_eq!(c.premium_daily_transfer, ByteSize::gb(20));
        assert_eq!(c.premium_disk(), ByteSize::gb(25).as_u64() / 4 * 3);
        assert!(!c.premium());
    }

    #[test]
    fn premium_needs_a_public_relay_with_an_owner() {
        assert!(!parse(&["--public"]).unwrap().premium());
        assert!(!parse(&["--access-token", "s3cret"]).unwrap().premium());
        assert!(
            parse(&["--public", "--access-token", "s3cret"])
                .unwrap()
                .premium()
        );
        let c = parse(&["--max-disk", "1GB", "--premium-max-disk", "300MB"]).unwrap();
        assert_eq!(c.premium_disk(), ByteSize::mb(300).as_u64());
    }

    #[test]
    fn a_premium_key_is_no_account_key() {
        let key = yacs_core::new_premium_key().unwrap();
        assert!(parse(&["--access-token", &key]).is_err());
    }

    #[test]
    fn drop_settings_parse_and_make_sense() {
        assert_eq!(parse(&["--drops", "all"]).unwrap().drops, Drops::All);
        assert_eq!(parse(&["--drops", "off"]).unwrap().drops, Drops::Off);
        assert!(Config::try_parse_from(["yacs-server", "--drops", "some"]).is_err());
        assert!(parse(&["--drop-max-downloads", "0"]).is_err());
        assert!(parse(&["--drop-max-downloads", "1000"]).is_ok());
        assert!(parse(&["--drop-max-downloads", "1001"]).is_err());
        assert!(parse(&["--drop-max-ttl", "0s"]).is_err());
        assert!(parse(&["--drop-max-ttl", "soon"]).is_err());
        let week = parse(&["--drop-max-ttl", "7d"]).unwrap();
        assert_eq!(week.drop_ttl(), Duration::from_secs(7 * 24 * 3600));
        let blank = parse(&["--drop-max-ttl", "", "--max-ttl", "2h"]).unwrap();
        assert_eq!(blank.drop_ttl(), Duration::from_secs(2 * 3600));
        assert!(parse(&["--abuse-url", "mailto:me"]).is_err());
        assert_eq!(parse(&["--abuse-url", " "]).unwrap().abuse_url, None);
    }

    #[test]
    fn free_disk_is_at_most_the_disk() {
        let c = parse(&["--max-disk", "1GB", "--free-max-disk", "5GB"]).unwrap();
        assert_eq!(c.free_disk(), ByteSize::gb(1).as_u64());
        let c = parse(&["--max-disk", "1GB", "--free-max-disk", "100MB"]).unwrap();
        assert_eq!(c.free_disk(), ByteSize::mb(100).as_u64());
        let c = parse(&["--max-disk", "1GB", "--free-max-disk", " "]).unwrap();
        assert_eq!(c.free_disk(), ByteSize::mb(500).as_u64());
        assert!(parse(&["--free-max-disk", "lots"]).is_err());
    }

    #[test]
    fn rejects_default_above_max() {
        assert!(parse(&["--default-ttl", "2h", "--max-ttl", "1h"]).is_err());
    }

    #[test]
    fn blank_token_means_no_token() {
        assert_eq!(parse(&["--access-token", "  "]).unwrap().access_token, None);
        assert_eq!(parse(&["--stats-token", ""]).unwrap().stats_token, None);
    }
}
