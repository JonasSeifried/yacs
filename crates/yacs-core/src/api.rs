//! JSON types of the relay's REST API, shared by server and clients.
//!
//! Clip bodies are not JSON: they travel as raw [`Envelope`](crate::Envelope)
//! bytes with content type [`ENVELOPE_CONTENT_TYPE`].

use serde::{Deserialize, Serialize};

use crate::stream::{DEFAULT_CHUNK_SIZE, MIN_CHUNK_SIZE};

pub const ENVELOPE_CONTENT_TYPE: &str = "application/octet-stream";

/// Response headers that carry a clip's metadata alongside its envelope body.
pub const HEADER_CLIP_ID: &str = "x-yacs-clip-id";
pub const HEADER_CREATED_AT: &str = "x-yacs-created-at";
pub const HEADER_EXPIRES_AT: &str = "x-yacs-expires-at";
/// Everything the clip takes on the relay, chunks included. Missing from relays before 0.3.0.
pub const HEADER_SIZE: &str = "x-yacs-size";
/// `1` when the clip has chunks (see [`ClipMeta::chunked`]).
pub const HEADER_CHUNKED: &str = "x-yacs-chunked";

/// Files up to this total go into the clip itself, even when the relay takes
/// chunks: they arrive in one request and can be previewed right away.
pub const INLINE_FILE_BYTES: u64 = 8 * 1024 * 1024;
/// Room left in a clip's envelope for everything besides file contents.
const ENVELOPE_SLACK: u64 = 64 * 1024;

/// What the server knows about a stored clip. Everything else is encrypted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipMeta {
    /// Server-assigned ULID. Sorts by creation time.
    pub id: String,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
    /// Bytes stored: the envelope, plus its chunks if it has any.
    pub size: u64,
    /// The clip's files are stored as chunks next to it, fetched one by one
    /// (`GET …/clips/{id}/chunks/{i}`). The clip itself stays small.
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub chunked: bool,
}

/// `GET /api/v1/config`: limits a client needs to build its UI (e.g. which TTL options to offer).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConfig {
    pub default_ttl_secs: u64,
    pub max_ttl_secs: u64,
    pub max_size_bytes: u64,
    pub max_clips: usize,
    /// The relay's version, e.g. `0.2.0`. Missing from relays before 0.2.0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Set when the relay takes big files as chunks (0.3.0 and later).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chunked: Option<ChunkedConfig>,
    /// Set when the relay registers spaces (0.5.0 and later): joining a
    /// space then needs no account key, and each space has its limits at
    /// `GET …/channels/{channel}/limits` ([`SpaceLimits`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accounts: Option<AccountsConfig>,
    /// The relay has a privacy policy and an imprint, at `/privacy` and `/imprint`.
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub legal: bool,
    /// The relay takes reports of links carrying what they shouldn't, at
    /// `/abuse`.
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub abuse: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountsConfig {
    /// Anyone may create a space, on the free plan. Otherwise creating one
    /// takes the relay's account key.
    pub public: bool,
    /// The relay takes premium keys (`/api/v1/premium`, see
    /// [`PremiumStatus`]). False from relays before 0.10.
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub premium: bool,
}

/// Which limits a space gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Plan {
    /// The public relay's plan for everyone.
    Free,
    /// Only the relay's own limits: spaces of its owner, and every space on
    /// a relay without accounts.
    Unlimited,
    /// Upgraded with a premium key (0.10 and later; older clients read
    /// [`Plan::Other`]).
    Premium,
    /// A plan from a newer relay.
    #[serde(other)]
    Other,
}

/// `GET /api/v1/channels/{channel}/limits`: what this space may do, so apps
/// offer only TTLs and files that fit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceLimits {
    pub plan: Plan,
    pub default_ttl_secs: u64,
    pub max_ttl_secs: u64,
    /// Largest clip, chunks included. `None`: only the relay's disk limits it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_clip_bytes: Option<u64>,
    /// Bytes the space may send and receive per day (UTC), uploads and
    /// downloads together. `None`: no daily limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_transfer_bytes: Option<u64>,
    /// Of `daily_transfer_bytes`, used today.
    pub transfer_used_bytes: u64,
    pub max_clips: usize,
    /// What links ("Send as link", see [`CreateDrop`]) the space may make.
    /// `None`: none, or a relay before 0.9.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drops: Option<DropLimits>,
}

/// A space's limits for links ([`CreateDrop`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropLimits {
    /// Largest clip a link may carry, chunks included. `None`: only the
    /// relay's disk limits it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<u64>,
    /// Longest a link may work.
    pub max_ttl_secs: u64,
    /// Most downloads a link may allow.
    pub max_downloads: u32,
    /// Links the space may have open at once.
    pub max_open: u32,
}

/// Links ("Send as link"): a clip in a throwaway channel of its own (see
/// [`crate::DropSecret`]), which anyone with the link may download a few
/// times, read-only, without joining anything. The sender's space registers
/// it first, then uploads one clip to it as to any channel, inline or
/// chunked; that ends the writing. Its transfer counts against the space.
///
/// ```text
/// POST   …/channels/{space}/drops                 CreateDrop → 201 DropCreated
/// POST   …/channels/{drop}/clips                  the clip, once (or …/uploads… for a big one),
///                                                 with `Authorization: Bearer <write_token>`
/// GET    …/channels/{space}/drops                 → [DropInfo], the space's links
/// DELETE …/channels/{space}/drops/{drop}          stop it → 204
/// GET    /api/v1/drops/{drop}                     → DropStatus (free, with the sealed preview)
/// GET    /api/v1/drops/{drop}/clips               → [ClipMeta] (free, no download counted)
/// GET    /api/v1/drops/{drop}/clips/{id}          → the clip's envelope (counted)
/// GET    /api/v1/drops/{drop}/clips/{id}/chunks/{i} → sealed chunk i (counted)
/// DELETE /api/v1/drops/{drop}                     the relay owner takes a link down (account key)
/// ```
///
/// The relay serves each piece (the clip's envelope and each chunk) up to
/// `downloads` times, and the whole link up to `downloads` × its size and a
/// little slack for retries (a quarter of its size, or its biggest piece if
/// that's more). Once every download went out, pieces asked for again are
/// still served for a few minutes while that allows, for a connection lost
/// on the last one; then it's gone (410) and deleted, as it is once it
/// expires. A link that never existed is 404. The space hears of downloads
/// and links ending as [`ChannelEvent::DropChanged`].
///
/// Only the sender may upload the clip: the relay hands it a
/// [`DropCreated::write_token`] for that, which nobody with the link has.
///
/// Relays ignore request fields they don't know. So a new field that
/// changes what a link does (who may read it, how often, what it holds)
/// must come with a new [`DropKind`], which older relays refuse, or be
/// offered only where the relay says it knows it (a new [`DropLimits`]
/// entry): never as a plain optional field an older relay would silently
/// drop, making a link that does less than its sender thinks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateDrop {
    /// What kind of link: relays refuse kinds they don't know (422, saying
    /// to update the relay), rather than make a link that does something
    /// else. Missing means one-way.
    #[serde(default)]
    pub kind: DropKind,
    /// The drop's channel id, from its secret.
    pub channel: String,
    /// Clamped to the plan's [`DropLimits::max_downloads`]; at least 1.
    pub downloads: u32,
    /// Clamped to the plan's [`DropLimits::max_ttl_secs`].
    pub ttl_secs: u64,
    /// A [`crate::DropNote`] sealed for the space, at most
    /// [`crate::MAX_DROP_NOTE`] bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// A [`crate::DropPreview`] sealed for the link, at most
    /// [`crate::MAX_DROP_PREVIEW`] bytes, served with [`DropStatus`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DropKind {
    /// One clip, sent once, downloaded a few times.
    #[default]
    OneWay,
}

/// Its `Debug` leaves the write token out.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropCreated {
    pub expires_at_ms: u64,
    /// After clamping.
    pub downloads: u32,
    /// Largest clip the link takes, chunks included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<u64>,
    /// The bearer token that uploads the link's clip. Only the sender has it.
    pub write_token: String,
}

impl core::fmt::Debug for DropCreated {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("DropCreated")
            .field("expires_at_ms", &self.expires_at_ms)
            .field("downloads", &self.downloads)
            .field("max_bytes", &self.max_bytes)
            .field("write_token", &"<redacted>")
            .finish()
    }
}

/// What anyone with a link may see before downloading it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropStatus {
    pub expires_at_ms: u64,
    /// Downloads allowed.
    pub downloads: u32,
    /// Downloads finished so far.
    pub downloaded: u32,
    /// Its clip is in.
    pub ready: bool,
    /// As given in [`CreateDrop::preview`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
}

/// One of a space's open links.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropInfo {
    pub channel: String,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
    /// Bytes stored, once the clip is uploaded; `None` before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Downloads allowed.
    pub downloads: u32,
    /// Downloads finished so far.
    pub downloaded: u32,
    /// As given in [`CreateDrop::note`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// When its last download went out, for a link that's used up: it's
    /// still listed for a day after, so the sender sees it was opened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_up_at_ms: Option<u64>,
}

impl ServerConfig {
    /// The most bytes of content one clip can carry in this space, whatever
    /// its kind: the relay's limit, or the plan's if that's lower.
    pub fn inline_max(&self, limits: Option<&SpaceLimits>) -> u64 {
        let plan = limits.and_then(|l| l.max_clip_bytes);
        let max = plan.map_or(self.max_size_bytes, |plan| plan.min(self.max_size_bytes));
        max.saturating_sub(ENVELOPE_SLACK)
    }

    /// The most file bytes to put into one clip. Bigger files go as chunks
    /// if [`chunked`](Self::chunked) is set, and can't be sent otherwise.
    pub fn inline_file_limit(&self) -> u64 {
        let fits = self.inline_max(None);
        match self.chunked {
            Some(_) => fits.min(INLINE_FILE_BYTES),
            None => fits,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkedConfig {
    /// Largest plaintext chunk the relay takes.
    pub max_chunk_bytes: u64,
}

impl ChunkedConfig {
    /// Plaintext bytes per chunk for streams sent to this relay.
    pub fn chunk_size(&self) -> u32 {
        let max = u32::try_from(self.max_chunk_bytes).unwrap_or(u32::MAX);
        DEFAULT_CHUNK_SIZE.min(max).max(MIN_CHUNK_SIZE)
    }
}

/// Chunked uploads:
///
/// ```text
/// POST   …/uploads?ttl=&length=&chunk_size=   body: the clip's envelope → UploadCreated
/// PUT    …/uploads/{id}/chunks/{i}            body: sealed chunk i (any order, repeatable)
/// GET    …/uploads/{id}                       → UploadStatus
/// POST   …/uploads/{id}/complete              → ClipMeta; only now is the clip listed
///                                              (asked again soon after: the same ClipMeta)
/// DELETE …/uploads/{id}                       abort
/// ```
///
/// `length` is the sealed size of all chunks together and `chunk_size` the
/// sealed size of every chunk but the last (so the relay knows how many to
/// expect). The whole `length` counts against the relay's disk quota from
/// the start. Uploads idle for a day are dropped, and so are all of them
/// when the relay restarts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadCreated {
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadStatus {
    /// Indexes of the chunks the relay has, ascending.
    pub received: Vec<u64>,
}

/// `GET /api/v1/channels/{channel}/events` is a server-sent event stream with
/// one of these as JSON in each message's `data`. It says what changed; clips
/// are fetched as usual. Clients should re-list after (re)connecting, since
/// events sent while they were away are gone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChannelEvent {
    /// A new clip. Older ones may have been evicted to make room.
    Added {
        clip: ClipMeta,
    },
    Deleted {
        id: String,
    },
    Cleared,
    /// Someone took one of the space's invites (`GET /api/v1/invites/{slot}`),
    /// so it's gone. Older clients see it as [`Other`](Self::Other).
    InviteUsed {
        slot: String,
    },
    /// One of the space's links was downloaded, used up, expired or
    /// revoked; re-list them (`GET …/drops`).
    DropChanged {
        channel: String,
    },
    /// A type from a newer relay. Treat it as "the history changed".
    #[serde(other)]
    Other,
}

// One-time invites (see [`crate::InviteSecret`]), sealed bytes of at most
// [`crate::MAX_SEALED_INVITE`]:
//
// ```text
// PUT    …/channels/{channel}/invites/{slot}?ttl=   body: the sealed invite → 201
// DELETE …/channels/{channel}/invites/{slot}        take it back → 204, or 404
// GET    /api/v1/invites/{slot}                     → 200 with the sealed invite once, then 404
// ```
//
// The `GET` needs no access token: the invited device has none yet, and the
// slot is as hard to guess as a key. Taking an invite sends
// [`ChannelEvent::InviteUsed`] to its space. `ttl` is at most
// [`crate::MAX_INVITE_TTL_SECS`], which is also the default.

// Rendezvous for typed codes (see `crate::Code`): side `a` is the inviter,
// a member of the space, side `b` the device that typed the code. Each
// message is written once and at most 4096 bytes; reads wait up to `wait`
// seconds (at most 25) and answer 204 if nothing came. A rendezvous lasts
// `crate::CODE_TTL_SECS`, at most 2 per space; 404 means it's gone.
//
// ```text
// POST   …/channels/{channel}/rendezvous             body: message a/0 → 201 RendezvousOpened
// PUT    …/channels/{channel}/rendezvous/{n}/a/{i}   write a/i
// GET    …/channels/{channel}/rendezvous/{n}/b/{i}   read b/i
// DELETE …/channels/{channel}/rendezvous/{n}         close it
// GET    /api/v1/rendezvous/{n}/a/{i}                read a/i (no token: the joiner has none);
//                                                    the joiner reading a/1 closes the rendezvous
// PUT    /api/v1/rendezvous/{n}/b/{i}                write b/i (no token)
// ```
//
// Nameplates are random. On a public relay, joiner reads that find nothing
// and joiner writes count against the address (429 when used up), as do
// opening codes and holding reads or event streams open.

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RendezvousOpened {
    /// The number the code starts with.
    pub nameplate: u16,
}

/// `GET /api/v1/stats`, for the relay's owner: how much it's used, in totals
/// only, never per space or address. Needs the account key or the stats key
/// (`YACS_STATS_TOKEN`); 404 on a relay with neither. 0.7.4 and later.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayStats {
    pub version: String,
    pub uptime_secs: u64,
    /// Stored clips plus what uploads in progress reserved.
    pub disk_used_bytes: u64,
    pub disk_max_bytes: u64,
    /// Of `disk_max_bytes`, what free spaces may fill together.
    pub free_disk_max_bytes: u64,
    /// Devices listening for live updates right now.
    pub listeners: u64,
    /// `None` on a relay without accounts, which doesn't keep track of spaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spaces: Option<SpaceCount>,
    /// The last 60 minutes.
    pub last_hour: Usage,
    /// Since midnight UTC.
    pub today: Usage,
    /// The last 48 hours, oldest first, this one included.
    pub hours: Vec<UsageAt>,
    /// Up to 90 days, oldest first, today included.
    pub days: Vec<UsageAt>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceCount {
    pub owner: u64,
    pub free: u64,
    /// Of `free`'s registrations, the ones a live premium key upgrades
    /// (they're not counted in `free`). 0 from relays before 0.10.
    #[serde(default)]
    pub premium: u64,
    /// Used since midnight UTC.
    pub active_today: u64,
    /// Used in the last 7 days, today included.
    pub active_week: u64,
}

/// What happened in some stretch of time. Fields a newer relay adds are 0
/// from older ones.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Usage {
    /// API requests, refused ones included.
    pub requests: u64,
    /// Request bodies the API received: clips, chunks, invites, codes.
    pub bytes_in: u64,
    /// Response bodies the API sent.
    pub bytes_out: u64,
    /// Clips stored, big files included.
    pub clips: u64,
    pub new_spaces: u64,
    /// Spaces that made their first request of the day (UTC) then. Per day,
    /// that's the spaces used that day.
    pub active_spaces: u64,
    /// Turned away by a rate limit or quota (429).
    pub limited: u64,
    /// Over a size limit (413).
    pub too_large: u64,
    /// Refused because the disk was full (507).
    pub storage_full: u64,
    /// Without the account key, or with a wrong one (401).
    pub unauthorized: u64,
    /// Failed on the relay's side (other 5xx).
    pub errors: u64,
    /// Links made.
    pub drops: u64,
    /// Bytes links sent to their recipients.
    pub drop_bytes_out: u64,
}

impl std::ops::AddAssign for Usage {
    fn add_assign(&mut self, other: Self) {
        let Self {
            requests,
            bytes_in,
            bytes_out,
            clips,
            new_spaces,
            active_spaces,
            limited,
            too_large,
            storage_full,
            unauthorized,
            errors,
            drops,
            drop_bytes_out,
        } = other;
        self.requests += requests;
        self.bytes_in += bytes_in;
        self.bytes_out += bytes_out;
        self.clips += clips;
        self.new_spaces += new_spaces;
        self.active_spaces += active_spaces;
        self.limited += limited;
        self.too_large += too_large;
        self.storage_full += storage_full;
        self.unauthorized += unauthorized;
        self.errors += errors;
        self.drops += drops;
        self.drop_bytes_out += drop_bytes_out;
    }
}

/// [`Usage`] of one hour or day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageAt {
    /// Its start, in RFC 3339 (UTC), e.g. `2026-10-07T13:00:00Z`.
    pub start: String,
    pub start_ms: u64,
    #[serde(flatten)]
    pub usage: Usage,
}

/// Premium keys. The relay's owner makes and revokes them with the relay's
/// account key; whoever holds one upgrades, moves and removes premium with
/// it, as `Authorization: Bearer <key>`, naming the key's spaces by their
/// [space id](crate::ChannelId::space_id).
/// A premium key is never the account key: channel routes ignore one.
///
/// ```text
/// POST   /api/v1/admin/keys                    NewPremiumKey → 201 PremiumKeyMade   (account key)
/// GET    /api/v1/admin/keys                    → [PremiumKeyInfo]                   (account key)
/// DELETE /api/v1/admin/keys/{id}               revoke → PremiumKeyInfo              (account key)
/// GET    /api/v1/premium                       → PremiumStatus                      (premium key)
/// PUT    /api/v1/premium/spaces/{channel}      upgrade; ?from=SPACE_ID moves → PremiumStatus
/// DELETE /api/v1/premium/spaces/{space_id}     remove → PremiumStatus
/// POST   /api/v1/channels/{old}/premium/carry  CarryPremium → 204, for a reset space
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewPremiumKey {
    /// How many spaces it upgrades at once, 1 to [`MAX_PREMIUM_SPACES`].
    pub spaces: u32,
    /// For the relay's owner, e.g. who has it. Cut to [`MAX_PREMIUM_NOTE`] bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// When it stops working (ms since 1970). `None`: never.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
}

pub const MAX_PREMIUM_SPACES: u32 = 100;
pub const MAX_PREMIUM_NOTE: usize = 200;

/// A key just made: the only time the relay shows it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PremiumKeyMade {
    pub key: String,
    #[serde(flatten)]
    pub info: PremiumKeyInfo,
}

impl core::fmt::Debug for PremiumKeyMade {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PremiumKeyMade")
            .field("key", &"<redacted>")
            .field("info", &self.info)
            .finish()
    }
}

/// A premium key, as its relay's owner sees it: never the key or its spaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PremiumKeyInfo {
    /// Public, e.g. `k_3f9a0c1d2e4b5a67`.
    pub id: String,
    pub spaces: u32,
    /// Spaces it upgrades now.
    pub used: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub created_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_ms: Option<u64>,
}

/// `GET /api/v1/premium`: a premium key, as whoever holds it sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PremiumStatus {
    pub id: String,
    pub spaces: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
    /// Revoked, or past `until_ms`: its spaces are on the free plan.
    pub ended: bool,
    /// The spaces it upgrades, by [space id](crate::ChannelId::space_id),
    /// oldest first.
    pub attached: Vec<String>,
}

/// `POST …/channels/{old}/premium/carry`: a reset space's new channel takes
/// the old one's premium.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CarryPremium {
    pub channel: String,
}

/// What a relay answers (403) when a premium key has no space left, so
/// apps can offer to move premium from one of its spaces instead.
pub const NO_PREMIUM_SLOT: &str = "this premium key upgrades as many spaces as it can";

/// What a relay answers (403) when a space's plan makes no links, so
/// clients can tell that from other refusals.
pub const NO_DROPS_ON_PLAN: &str = "links aren't available on this plan";

/// Body of every non-2xx JSON response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_leaves_the_write_token_out() {
        let created = DropCreated {
            expires_at_ms: 1,
            downloads: 1,
            max_bytes: None,
            write_token: "s3cret-token".into(),
        };
        let printed = format!("{created:?}");
        assert!(!printed.contains("s3cret"), "{printed}");
        assert!(printed.contains("redacted"));
    }

    #[test]
    fn premium_reads_on_old_and_new_clients_alike() {
        let limits = r#"{"plan":"premium","default_ttl_secs":1,"max_ttl_secs":2,"transfer_used_bytes":0,"max_clips":5}"#;
        let read: SpaceLimits = serde_json::from_str(limits).unwrap();
        assert_eq!(read.plan, Plan::Premium);
        assert_eq!(serde_json::to_value(Plan::Premium).unwrap(), "premium");
        // A plan from a relay newer still.
        let newer = limits.replace("premium", "gold");
        let read: SpaceLimits = serde_json::from_str(&newer).unwrap();
        assert_eq!(read.plan, Plan::Other);
    }

    #[test]
    fn older_relays_read_as_without_premium() {
        let config: AccountsConfig = serde_json::from_str(r#"{"public":true}"#).unwrap();
        assert!(!config.premium);
        let count: SpaceCount =
            serde_json::from_str(r#"{"owner":1,"free":2,"active_today":0,"active_week":0}"#)
                .unwrap();
        assert_eq!(count.premium, 0);
        // And older clients read a newer relay's.
        let new = AccountsConfig {
            public: true,
            premium: true,
        };
        let json = serde_json::to_value(&new).unwrap();
        assert_eq!(json["premium"], true);
    }

    #[test]
    fn debug_leaves_a_new_premium_key_out() {
        let made = PremiumKeyMade {
            key: "yacs_acct_s3cret".into(),
            info: PremiumKeyInfo {
                id: "k_1".into(),
                spaces: 1,
                used: 0,
                note: None,
                created_ms: 0,
                until_ms: None,
                revoked_ms: None,
            },
        };
        assert!(!format!("{made:?}").contains("s3cret"));
    }
}
