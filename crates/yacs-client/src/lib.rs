//! Talks to a YACS relay on behalf of one space (channel). Encrypts before
//! sending and decrypts after receiving, so callers only see plaintext clips.

mod chunks;
mod code;
mod folder;
mod premium;
mod share;
pub mod spaces;
mod sse;

pub use chunks::{ChunkSource, LocalFiles, Progress, RelayedChunks, Sink, stream_of};
pub use code::{CodeOutcome, Offer, join_with_code};
pub use folder::{Folder, FolderFile, folder_files};
pub use premium::{
    downgrade, list_keys, make_key, premium_key, premium_status, revoke_key, upgrade,
};
pub use share::{DropLink, LINKS_UNAVAILABLE, Share, linked_clip};

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use reqwest::header::{self, HeaderMap};
use reqwest::{RequestBuilder, Response, StatusCode, Url};
use yacs_core::api::{
    ChannelEvent, ClipMeta, ENVELOPE_CONTENT_TYPE, ErrorBody, HEADER_CHUNKED, HEADER_CLIP_ID,
    HEADER_CREATED_AT, HEADER_EXPIRES_AT, HEADER_SIZE, ServerConfig, SpaceLimits,
};
use yacs_core::{Envelope, Invite, InviteSecret, InviteSlot, Pairing, Payload};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid server URL: {0}")]
    InvalidUrl(String),
    #[error("could not reach the server: {0}")]
    Http(#[from] reqwest::Error),
    #[error("the relay needs its account key to create a space, or didn't take the one given")]
    Unauthorized,
    /// The relay's reason, e.g. the space's plan limit.
    #[error("{0}")]
    TooLarge(String),
    #[error("the server's storage is full")]
    StorageFull,
    #[error("rate limited by the server, try again shortly")]
    RateLimited,
    /// A limit that waiting a moment won't lift, in the relay's words: the
    /// space's daily transfer, too many uploads at once, too many new spaces.
    #[error("{0}")]
    Limited(String),
    #[error("server error {status}: {message}")]
    Server { status: u16, message: String },
    #[error("the server sent a malformed response")]
    BadResponse,
    #[error("the relay is too old for invites; update it (`yacs relay update` on its machine)")]
    NoInvites,
    #[error("this invite was already used or has expired; make a new one on the other device")]
    InviteGone,
    #[error("no code like that is open; check the number, or show a new code on the other device")]
    CodeNotFound,
    #[error(
        "that code didn't work; check it and try again with the new code the other device shows"
    )]
    WrongCode,
    #[error("someone else already used this code; show a new one on the other device")]
    CodeTaken,
    /// A link that was used up, expired or taken back, in the relay's words.
    #[error("{0}")]
    LinkGone(String),
    /// No link there, or none yet.
    #[error("this link doesn't exist; check that you copied all of it")]
    NoSuchLink,
    /// The relay's reason, or that it's too old for links.
    #[error("{0}")]
    NoLinks(String),
    #[error("the live update connection went quiet")]
    Stalled,
    #[error("cancelled")]
    Cancelled,
    /// The relay is too old for premium keys, or isn't one that takes them.
    #[error("this relay doesn't take premium keys")]
    NoPremium,
    /// The premium key upgrades as many spaces as it may: move premium from
    /// one of them instead.
    #[error("this premium key upgrades as many spaces as it can; move premium from one of them")]
    NoPremiumSlot,
    /// A premium or admin request refused, in the relay's words.
    #[error("{0}")]
    Refused(String),
    #[error(transparent)]
    Protocol(#[from] yacs_core::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

/// The relay run by YACS's author, which anyone may use on the free plan.
pub const PUBLIC_RELAY: &str = "https://yacs-relay.jonasseifried.com";

/// A live event stream sends a keep-alive every 20 s; this much silence means
/// the connection is dead (e.g. after the computer slept).
const EVENTS_IDLE: Duration = Duration::from_secs(60);
/// Whole requests, apart from the ones below.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
/// A clip download fails once the connection sends nothing for this long.
const DOWNLOAD_IDLE: Duration = Duration::from_secs(60);
/// The slowest uplink a clip upload gets time for: about 128 kbit/s.
const SLOWEST_UPLOAD_BYTES_PER_SEC: u64 = 16_000;

pub struct Client {
    http: reqwest::Client,
    /// Without the overall timeout, which would cut off the event stream.
    stream_http: reqwest::Client,
    /// For clips, which can take longer than `REQUEST_TIMEOUT` to download
    /// on a slow connection: fails when the connection stalls instead.
    download_http: reqwest::Client,
    events_url: Url,
    clips_url: Url,
    uploads_url: Url,
    invites_url: Url,
    rendezvous_url: Url,
    config_url: Url,
    limits_url: Url,
    drops_url: Url,
    /// The relay's base URL, normalized.
    relay: String,
    token: Option<String>,
    pairing: Pairing,
}

impl Client {
    /// `server` is the relay's base URL, e.g. `https://clip.example.com`.
    pub fn new(server: &str, token: Option<String>, pairing: Pairing) -> Result<Self> {
        let clips = format!("channels/{}/clips", pairing.channel_id);
        Self::build(server, token, pairing, &clips)
    }

    /// Reads a link's clip (`pairing` from its [`yacs_core::DropSecret`]):
    /// [`list`](Self::list), [`get`](Self::get) and
    /// [`fetch_stream`](Self::fetch_stream) work, read-only, on the relay's
    /// `/drops/` routes, and need no space.
    pub fn drop_reader(server: &str, pairing: Pairing) -> Result<Self> {
        let clips = format!("drops/{}/clips", pairing.channel_id);
        Self::build(server, None, pairing, &clips)
    }

    /// For a [`drop_reader`](Self::drop_reader): what the link holds, before
    /// anything is downloaded.
    pub async fn drop_status(&self) -> Result<yacs_core::api::DropStatus> {
        let mut url = self.clips_url.clone();
        url.path_segments_mut()
            .expect("http(s) URLs have path segments")
            .pop();
        let res = self.send(self.http.get(url)).await?;
        res.json().await.map_err(|_| Error::BadResponse)
    }

    fn build(server: &str, token: Option<String>, pairing: Pairing, clips: &str) -> Result<Self> {
        let base = Url::parse(server).map_err(|e| Error::InvalidUrl(e.to_string()))?;
        if !matches!(base.scheme(), "http" | "https") {
            return Err(Error::InvalidUrl(
                "must start with http:// or https://".into(),
            ));
        }
        let api = |path: &str| {
            let base = base.as_str().trim_end_matches('/');
            Url::parse(&format!("{base}/api/v1/{path}"))
                .map_err(|e| Error::InvalidUrl(e.to_string()))
        };
        let builder = || {
            reqwest::Client::builder()
                .user_agent(concat!("yacs/", env!("CARGO_PKG_VERSION")))
                .connect_timeout(Duration::from_secs(10))
        };
        Ok(Self {
            http: builder().timeout(REQUEST_TIMEOUT).build()?,
            stream_http: builder().build()?,
            download_http: builder().read_timeout(DOWNLOAD_IDLE).build()?,
            events_url: api(&format!("channels/{}/events", pairing.channel_id))?,
            clips_url: api(clips)?,
            uploads_url: api(&format!("channels/{}/uploads", pairing.channel_id))?,
            invites_url: api(&format!("channels/{}/invites", pairing.channel_id))?,
            rendezvous_url: api(&format!("channels/{}/rendezvous", pairing.channel_id))?,
            config_url: api("config")?,
            limits_url: api(&format!("channels/{}/limits", pairing.channel_id))?,
            drops_url: api(&format!("channels/{}/drops", pairing.channel_id))?,
            relay: spaces::normalize_relay(server),
            token: token.filter(|t| !t.is_empty()),
            pairing,
        })
    }

    pub fn pairing(&self) -> &Pairing {
        &self.pairing
    }

    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    /// The relay's base URL.
    pub fn relay(&self) -> &str {
        &self.relay
    }

    pub async fn config(&self) -> Result<ServerConfig> {
        let res = self.send(self.http.get(self.config_url.clone())).await?;
        res.json().await.map_err(|_| Error::BadResponse)
    }

    /// What this space may do. `None` from relays before 0.5.0, where only
    /// [`config`](Self::config) says.
    pub async fn limits(&self) -> Result<Option<SpaceLimits>> {
        match self.send(self.http.get(self.limits_url.clone())).await {
            Ok(res) => res.json().await.map(Some).map_err(|_| Error::BadResponse),
            Err(Error::Server { status: 404, .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Proves the relay is reachable and lets this client into the space,
    /// registering the space if it's new (which may take the account key).
    pub async fn check(&self) -> Result<(ServerConfig, Option<SpaceLimits>)> {
        let config = self.config().await?;
        let limits = match config.accounts {
            Some(_) => self.limits().await?,
            // Before 0.5.0 the key guarded `config` already.
            None => None,
        };
        Ok((config, limits))
    }

    /// The key an invite carries: only to relays before 0.5.0, whose spaces
    /// all needed it. Newer ones know the space.
    pub(crate) async fn invite_token(&self) -> Result<Option<&str>> {
        let Some(token) = self.token() else {
            return Ok(None);
        };
        Ok(match self.config().await?.accounts {
            Some(_) => None,
            None => Some(token),
        })
    }

    /// Encrypt and upload. `ttl: None` uses the server default; the server clamps it to its max.
    pub async fn push(&self, payload: &Payload, ttl: Option<Duration>) -> Result<ClipMeta> {
        self.push_reporting(payload, ttl, None).await
    }

    /// Like [`push`](Self::push), telling `progress` how many bytes of the
    /// upload went out, and of how many.
    pub async fn push_reporting(
        &self,
        payload: &Payload,
        ttl: Option<Duration>,
        progress: Option<Arc<dyn Fn(u64, u64) + Send + Sync>>,
    ) -> Result<ClipMeta> {
        let body = Envelope::seal(&self.pairing, payload)?.to_bytes();
        let len = body.len();
        let body = match progress.clone() {
            None => reqwest::Body::from(body),
            Some(progress) => {
                // Handed out a piece at a time: each piece asked for means the
                // ones before it are on their way. All of it is only once the
                // relay answers.
                const PIECE: usize = 64 * 1024;
                let bytes = bytes::Bytes::from(body);
                let pieces = (0..len).step_by(PIECE).map(move |start| {
                    progress(start as u64, len as u64);
                    Ok::<_, std::io::Error>(bytes.slice(start..(start + PIECE).min(len)))
                });
                reqwest::Body::wrap_stream(futures_util::stream::iter(pieces))
            }
        };
        let mut req = self
            .http
            .post(self.clips_url.clone())
            .header(header::CONTENT_TYPE, ENVELOPE_CONTENT_TYPE)
            .header(header::CONTENT_LENGTH, len)
            .timeout(upload_timeout(len as u64))
            .body(body);
        if let Some(ttl) = ttl {
            req = req.query(&[("ttl", ttl.as_secs().max(1))]);
        }
        let res = self.send(req).await?;
        let meta = res.json().await.map_err(|_| Error::BadResponse)?;
        if let Some(progress) = progress {
            progress(len as u64, len as u64);
        }
        Ok(meta)
    }

    /// Unexpired clips, newest first. Metadata only; nothing is decrypted.
    pub async fn list(&self) -> Result<Vec<ClipMeta>> {
        let res = self.send(self.http.get(self.clips_url.clone())).await?;
        res.json().await.map_err(|_| Error::BadResponse)
    }

    pub async fn latest(&self) -> Result<Option<(ClipMeta, Payload)>> {
        self.fetch(self.clip_url("latest")).await
    }

    pub async fn get(&self, id: &str) -> Result<Option<(ClipMeta, Payload)>> {
        self.fetch(self.clip_url(id)).await
    }

    /// Returns whether the clip existed.
    pub async fn delete(&self, id: &str) -> Result<bool> {
        match self.send(self.http.delete(self.clip_url(id))).await {
            Ok(_) => Ok(true),
            Err(Error::Server { status: 404, .. }) => Ok(false),
            Err(e) => Err(e),
        }
    }

    pub async fn clear(&self) -> Result<()> {
        self.send(self.http.delete(self.clips_url.clone())).await?;
        Ok(())
    }

    /// Subscribe to changes. Once this returns, nothing is missed until the
    /// stream ends, so list after calling it, not before. Relays before 0.2.0
    /// answer 404.
    pub async fn events(&self) -> Result<Events> {
        let req = self
            .stream_http
            .get(self.events_url.clone())
            .header(header::ACCEPT, "text/event-stream");
        Ok(Events {
            res: self.send(req).await?,
            parser: sse::Parser::default(),
            ready: VecDeque::new(),
        })
    }

    /// Parks a one-time invite to this space on the relay, for a day, and
    /// returns its secret for the link.
    pub async fn invite(&self, space_name: &str, inviter: &str) -> Result<InviteSecret> {
        let secret = InviteSecret::generate()?;
        let invite = Invite::new(
            space_name,
            inviter,
            self.invite_token().await?,
            &self.pairing,
        );
        let mut url = self.invites_url.clone();
        url.path_segments_mut()
            .expect("http(s) URLs have path segments")
            .push(&secret.slot().to_string());
        let req = self
            .http
            .put(url)
            .header(header::CONTENT_TYPE, ENVELOPE_CONTENT_TYPE)
            .body(secret.seal(&invite)?);
        match self.send(req).await {
            Ok(_) => Ok(secret),
            Err(Error::Server {
                status: 404 | 405, ..
            }) => Err(Error::NoInvites),
            Err(e) => Err(e),
        }
    }

    /// Takes an unused invite back. Returns whether it was still there.
    pub async fn revoke_invite(&self, slot: &InviteSlot) -> Result<bool> {
        let mut url = self.invites_url.clone();
        url.path_segments_mut()
            .expect("http(s) URLs have path segments")
            .push(&slot.to_string());
        match self.send(self.http.delete(url)).await {
            Ok(_) => Ok(true),
            Err(Error::Server { status: 404, .. }) => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn clip_url(&self, id: &str) -> Url {
        let mut url = self.clips_url.clone();
        url.path_segments_mut()
            .expect("http(s) URLs have path segments")
            .push(id);
        url
    }

    async fn fetch(&self, url: Url) -> Result<Option<(ClipMeta, Payload)>> {
        let res = match self.send(self.download_http.get(url)).await {
            Ok(res) => res,
            Err(Error::Server { status: 404, .. }) => return Ok(None),
            Err(e) => return Err(e),
        };
        let headers = res.headers().clone();
        let body = res.bytes().await?;
        let meta = meta_from_headers(&headers, body.len() as u64).ok_or(Error::BadResponse)?;
        let payload = Envelope::from_bytes(&body)?.open(&self.pairing)?;
        Ok(Some((meta, payload)))
    }

    async fn send(&self, req: RequestBuilder) -> Result<Response> {
        let req = match &self.token {
            Some(token) => req.bearer_auth(token),
            None => req,
        };
        checked(req.send().await?).await
    }
}

/// Takes the invite behind `secret` from `relay`, which hands it out once:
/// `None` if it was taken already, expired or never existed.
pub async fn take_invite(relay: &str, secret: &InviteSecret) -> Result<Option<Invite>> {
    let url = relay_url(relay, &format!("invites/{}", secret.slot()))?;
    let res = match checked(open_http()?.get(url).send().await?).await {
        Ok(res) => res,
        Err(Error::Server { status: 404, .. }) => return Ok(None),
        Err(e) => return Err(e),
    };
    Ok(Some(secret.open(&res.bytes().await?)?))
}

/// `{relay}/api/v1/{path}`.
fn relay_url(relay: &str, path: &str) -> Result<Url> {
    let base = Url::parse(relay).map_err(|e| Error::InvalidUrl(e.to_string()))?;
    if !matches!(base.scheme(), "http" | "https") {
        return Err(Error::InvalidUrl(
            "must start with http:// or https://".into(),
        ));
    }
    let base = base.as_str().trim_end_matches('/');
    Url::parse(&format!("{base}/api/v1/{path}")).map_err(|e| Error::InvalidUrl(e.to_string()))
}

/// For requests before this device is in the space, which need no token.
/// Long enough for the relay's 25 s waits.
fn open_http() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent(concat!("yacs/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(40))
        .build()?)
}

/// The response if it succeeded, the relay's error otherwise.
async fn checked(res: Response) -> Result<Response> {
    let status = res.status();
    if status.is_success() {
        return Ok(res);
    }
    let rate_limited = res.headers().contains_key(header::RETRY_AFTER);
    let message = async {
        let text = res.text().await.unwrap_or_default();
        serde_json::from_str::<ErrorBody>(&text)
            .map(|b| b.error)
            .ok()
    };
    Err(match status {
        StatusCode::UNAUTHORIZED => Error::Unauthorized,
        StatusCode::INSUFFICIENT_STORAGE => Error::StorageFull,
        // Relays before 0.5.0 sent no reason, and a proxy's page isn't one.
        StatusCode::PAYLOAD_TOO_LARGE => Error::TooLarge(
            message
                .await
                .unwrap_or_else(|| "the clip is too large for this relay".into()),
        ),
        StatusCode::GONE => {
            Error::LinkGone(message.await.unwrap_or_else(|| "this link is gone".into()))
        }
        StatusCode::TOO_MANY_REQUESTS if rate_limited => Error::RateLimited,
        StatusCode::TOO_MANY_REQUESTS => match message.await {
            Some(message) => Error::Limited(message),
            None => Error::RateLimited,
        },
        _ => {
            let message = message.await;
            Error::Server {
                status: status.as_u16(),
                message: message.unwrap_or_default(),
            }
        }
    })
}

/// See [`Client::events`].
pub struct Events {
    res: Response,
    parser: sse::Parser,
    ready: VecDeque<String>,
}

impl Events {
    /// The next change; `Ok(None)` once the relay ended the stream (it's
    /// shutting down, or this client fell behind). Reconnect after either.
    pub async fn next(&mut self) -> Result<Option<ChannelEvent>> {
        loop {
            if let Some(data) = self.ready.pop_front() {
                return serde_json::from_str(&data)
                    .map(Some)
                    .map_err(|_| Error::BadResponse);
            }
            let chunk = tokio::time::timeout(EVENTS_IDLE, self.res.chunk())
                .await
                .map_err(|_| Error::Stalled)??;
            match chunk {
                Some(bytes) => self.ready.extend(self.parser.feed(&bytes)),
                None => return Ok(None),
            }
        }
    }
}

/// Time for `len` bytes to go out over a slow uplink, at least
/// `REQUEST_TIMEOUT`.
fn upload_timeout(len: u64) -> Duration {
    REQUEST_TIMEOUT.max(Duration::from_secs(len / SLOWEST_UPLOAD_BYTES_PER_SEC))
}

/// `body_len` is the size for relays that don't say (before 0.3.0).
fn meta_from_headers(headers: &HeaderMap, body_len: u64) -> Option<ClipMeta> {
    let get = |name: &str| headers.get(name)?.to_str().ok();
    Some(ClipMeta {
        id: get(HEADER_CLIP_ID)?.to_owned(),
        created_at_ms: get(HEADER_CREATED_AT)?.parse().ok()?,
        expires_at_ms: get(HEADER_EXPIRES_AT)?.parse().ok()?,
        size: get(HEADER_SIZE)
            .and_then(|s| s.parse().ok())
            .unwrap_or(body_len),
        chunked: get(HEADER_CHUNKED) == Some("1"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 120 s cut off a clip of a few MB on a slow uplink every time.
    #[test]
    fn uploads_get_time_for_their_size() {
        assert_eq!(upload_timeout(1_000), REQUEST_TIMEOUT);
        // 8 MiB at 0.5 Mbit/s takes 134 s.
        let slow_uplink = Duration::from_secs(8 * 1024 * 1024 * 8 / 500_000);
        assert!(upload_timeout(8 * 1024 * 1024) > slow_uplink * 2);
    }
}
