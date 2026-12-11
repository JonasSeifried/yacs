use std::io;
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{
    DefaultBodyLimit, Extension, MatchedPath, Path, Query, RawPathParams, Request, State,
};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use futures_util::TryStreamExt;
use http_body_util::BodyExt as _;
use serde::Deserialize;
use subtle::ConstantTimeEq;
use tokio_util::io::ReaderStream;
use tower_http::trace::{DefaultOnResponse, TraceLayer};
use tracing::Level;
use ulid::Ulid;
use yacs_core::api::{
    AccountsConfig, CarryPremium, ChannelEvent, ChunkedConfig, ClipMeta, CreateDrop, DropCreated,
    DropKind, DropStatus, ENVELOPE_CONTENT_TYPE, ErrorBody, HEADER_CHUNKED, HEADER_CLIP_ID,
    HEADER_CREATED_AT, HEADER_EXPIRES_AT, HEADER_SIZE, NO_DROPS_ON_PLAN, NO_PREMIUM_SLOT,
    NewPremiumKey, Plan, PremiumKeyInfo, PremiumKeyMade, PremiumStatus, RelayStats,
    RendezvousOpened, ServerConfig, SpaceLimits, UploadCreated, UploadStatus,
};
use yacs_core::{
    CODE_TTL_SECS, ChannelId, Envelope, InviteSlot, MAX_CHUNK_SIZE, MAX_DROP_NOTE,
    MAX_DROP_PREVIEW, MAX_INVITE_TTL_SECS, MAX_SEALED_INVITE,
};

use crate::accounts::{Account, Accounts, KeyGiven, Limits, Refusal, Seen, check_key};
use crate::clients::{Client, Clients, Connection, Crowded};
use crate::clock::Clock;
use crate::config::Config;
use crate::drops::{
    Access, CreateError, Drops, Gone, NewDrop, OPEN_IDLE_MS, ServeError, WriteError,
    new_write_token,
};
use crate::events::Events;
use crate::invites::{InviteError, Invites};
use crate::keys::KeyError;
use crate::rendezvous::{MAX_INDEX, MAX_MESSAGE, Rendezvous, RendezvousError, Side};
use crate::stats::Stats;
use crate::store::{ChunkLayout, IO_BUFFER, PutError, Store, UPLOAD_IDLE_MS, UploadError};

#[derive(Clone)]
pub struct AppState {
    pub store: Arc<Store>,
    pub config: Arc<Config>,
    pub clock: Arc<dyn Clock>,
    pub events: Arc<Events>,
    pub invites: Arc<Invites>,
    pub rendezvous: Arc<Rendezvous>,
    pub accounts: Arc<Accounts>,
    pub clients: Arc<Clients>,
    pub stats: Arc<Stats>,
    pub drops: Arc<Drops>,
}

/// Longest a free upload may take to complete, at least: its plan's longest TTL.
const MIN_UPLOAD_DEADLINE_MS: u64 = 3600 * 1000;

pub fn router(state: AppState) -> Router {
    // Clips and upload headers read their bodies themselves, up to their
    // space's plan (see `read_body`); the rest are small.
    let invite_limit = DefaultBodyLimit::max(MAX_SEALED_INVITE);
    let message_limit = DefaultBodyLimit::max(MAX_MESSAGE);
    let api = Router::new()
        .route("/channels/{channel}/limits", get(limits))
        .route(
            "/channels/{channel}/clips",
            get(list).post(create).delete(clear),
        )
        .route("/channels/{channel}/clips/latest", get(latest))
        .route("/channels/{channel}/events", get(events))
        .route(
            "/channels/{channel}/clips/{id}",
            get(get_clip).delete(delete_clip),
        )
        .route(
            "/channels/{channel}/clips/{id}/chunks/{index}",
            get(get_chunk),
        )
        .route(
            "/channels/{channel}/invites/{slot}",
            put(create_invite).delete(revoke_invite).layer(invite_limit),
        )
        .route(
            "/channels/{channel}/rendezvous",
            post(open_rendezvous).layer(message_limit),
        )
        .route(
            "/channels/{channel}/rendezvous/{nameplate}",
            axum::routing::delete(close_rendezvous),
        )
        .route(
            "/channels/{channel}/rendezvous/{nameplate}/a/{index}",
            put(inviter_writes).layer(message_limit),
        )
        .route(
            "/channels/{channel}/rendezvous/{nameplate}/b/{index}",
            get(inviter_reads),
        )
        .route(
            "/channels/{channel}/drops",
            post(create_drop)
                .get(list_drops)
                .layer(DefaultBodyLimit::max(
                    MAX_DROP_NOTE + MAX_DROP_PREVIEW + 1024,
                )),
        )
        .route(
            "/channels/{channel}/drops/{drop}",
            axum::routing::delete(revoke_drop),
        )
        .route("/channels/{channel}/uploads", post(create_upload))
        .route(
            "/channels/{channel}/uploads/{id}",
            get(upload_status).delete(abort_upload),
        )
        .route(
            "/channels/{channel}/uploads/{id}/complete",
            post(complete_upload),
        )
        // Streamed to disk and limited by the upload's layout instead.
        .route(
            "/channels/{channel}/uploads/{id}/chunks/{index}",
            put(put_chunk).layer(DefaultBodyLimit::disable()),
        )
        // A reset space's new channel takes the old one's premium.
        .route("/channels/{channel}/premium/carry", post(carry_premium))
        .route_layer(middleware::from_fn_with_state(state.clone(), authorize))
        .route("/config", get(server_config))
        // The relay's owner makes and revokes premium keys.
        .route("/admin/keys", get(list_keys).post(make_key))
        .route("/admin/keys/{id}", axum::routing::delete(revoke_key))
        // Whoever holds a premium key upgrades, moves and removes with it.
        .route("/premium", get(premium_status))
        .route(
            "/premium/spaces/{space}",
            put(upgrade_space).delete(downgrade_space),
        )
        .route("/address", get(address))
        // The invited device isn't in the space yet.
        .route("/invites/{slot}", get(take_invite))
        // Whoever has a link: read-only, and never a space.
        .route("/drops/{drop}", get(drop_status).delete(take_down_drop))
        .route("/drops/{drop}/clips", get(drop_clips))
        .route("/drops/{drop}/clips/{id}", get(drop_clip))
        .route("/drops/{drop}/clips/{id}/chunks/{index}", get(drop_chunk))
        .route("/rendezvous/{nameplate}/a/{index}", get(joiner_reads))
        .route(
            "/rendezvous/{nameplate}/b/{index}",
            put(joiner_writes).layer(message_limit),
        )
        .layer(middleware::from_fn_with_state(state.clone(), identify))
        .layer(middleware::from_fn_with_state(state.clone(), count))
        // Not counted, so a monitor asking every minute doesn't show up in them.
        // Rate limited like the rest: it takes the account key, so it mustn't
        // let anyone guess at it faster.
        .route(
            "/stats",
            get(stats).layer(middleware::from_fn_with_state(state.clone(), identify)),
        )
        .layer(middleware::map_response(api_headers));

    Router::new()
        .nest("/api/v1", api)
        .route("/healthz", get(|| async { "ok" }))
        .route("/privacy", get(privacy))
        .route("/imprint", get(imprint))
        .route("/abuse", get(abuse))
        .merge(crate::web::routes())
        .with_state(state)
        .layer(middleware::map_response(hsts))
        .layer(
            // Log the route pattern, not the URI: the URI contains the channel id.
            TraceLayer::new_for_http()
                .make_span_with(|req: &Request| {
                    let route = req
                        .extensions()
                        .get::<MatchedPath>()
                        .map_or("<unmatched>", MatchedPath::as_str);
                    tracing::info_span!("request", method = %req.method(), route)
                })
                .on_response(DefaultOnResponse::new().level(Level::INFO)),
        )
}

/// HTTPS only, for a year: the web app holds the space keys, so it mustn't be
/// served over plain HTTP even once. Browsers ignore this over HTTP, so a
/// relay without HTTPS (say, on a LAN) keeps working.
async fn hsts(mut res: Response) -> Response {
    res.headers_mut().insert(
        header::STRICT_TRANSPORT_SECURITY,
        HeaderValue::from_static("max-age=31536000"),
    );
    res
}

/// API responses carry bytes anyone in a space can upload, from the web
/// app's origin: never render or run them.
async fn api_headers(mut res: Response) -> Response {
    let headers = res.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; frame-ancestors 'none'"),
    );
    res
}

async fn privacy(State(state): State<AppState>) -> Response {
    legal_page(state.config.privacy_url.as_deref())
}

async fn imprint(State(state): State<AppState>) -> Response {
    legal_page(state.config.imprint_url.as_deref())
}

async fn abuse(State(state): State<AppState>) -> Response {
    legal_page(state.config.abuse_url.as_deref())
}

fn legal_page(url: Option<&str>) -> Response {
    match url {
        Some(url) => axum::response::Redirect::to(url).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[derive(Debug)]
enum ApiError {
    BadRequest(&'static str),
    Unauthorized,
    /// For `/stats`.
    NotOwner,
    NotFound,
    TooLarge,
    /// Over the space's plan.
    OverPlan(String),
    TransferUsed,
    TooManySpaces,
    RateLimited,
    Conflict(&'static str),
    TooManyUploads,
    TooManyInvites,
    TooManyCodes,
    TooManyLookups,
    TooManyConnections,
    TooManyListeners,
    TooManyBuffered,
    UploadsUsed,
    BodyTooLarge,
    StorageFull,
    /// The space's plan has no links.
    NoDrops,
    TooManyDrops,
    DropsToday,
    /// A drop's clip is being uploaded already.
    DropBusy,
    /// A drop's clip is in.
    ReadOnly,
    DropNotFound,
    DropGone(Gone),
    /// A newer relay made the link, and this one was downgraded since.
    DropUnknown,
    /// A [`CreateDrop::kind`] this relay doesn't know.
    UnknownDropKind,
    /// HEAD on a link's pieces, which would count as downloads.
    NoHead,
    /// Taking a link down needs the relay's account key.
    NotOwnerOfLinks,
    /// A write to a link without its write token.
    NoWriteToken,
    /// A write to a link with the wrong write token.
    NotSender,
    /// The admin API without the relay's account key.
    NotAdmin,
    /// A relay that isn't public or has no owner to make premium keys.
    NoPremium,
    Premium(KeyError),
    /// Premium for a space the relay doesn't know (or a link's channel).
    UnknownSpace,
    /// Premium for a space of the relay's owner.
    OwnersSpace,
    Internal(io::Error),
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, message) = match self {
            Self::BadRequest(msg) => (StatusCode::BAD_REQUEST, msg),
            Self::Unauthorized => (
                StatusCode::UNAUTHORIZED,
                "this relay needs its account key to create a space",
            ),
            Self::NotOwner => (
                StatusCode::UNAUTHORIZED,
                "the stats need the relay's account key or its stats key",
            ),
            Self::NotFound => (StatusCode::NOT_FOUND, "not found"),
            Self::TooLarge => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "chunk is larger than announced",
            ),
            Self::OverPlan(msg) => {
                return (
                    StatusCode::PAYLOAD_TOO_LARGE,
                    Json(ErrorBody { error: msg }),
                )
                    .into_response();
            }
            Self::TransferUsed => (
                StatusCode::TOO_MANY_REQUESTS,
                "this space used up today's transfer; it starts over at midnight UTC",
            ),
            Self::TooManySpaces => (
                StatusCode::TOO_MANY_REQUESTS,
                "too many new spaces from your address today; try again tomorrow",
            ),
            Self::RateLimited => (
                StatusCode::TOO_MANY_REQUESTS,
                "too many requests; slow down",
            ),
            Self::Conflict(msg) => (StatusCode::CONFLICT, msg),
            Self::TooManyUploads => (
                StatusCode::TOO_MANY_REQUESTS,
                "too many uploads in progress on this channel",
            ),
            Self::TooManyInvites => (
                StatusCode::TOO_MANY_REQUESTS,
                "too many open invites for this channel",
            ),
            Self::TooManyCodes => (
                StatusCode::TOO_MANY_REQUESTS,
                "too many codes open for this channel",
            ),
            Self::TooManyLookups => (
                StatusCode::TOO_MANY_REQUESTS,
                "too many codes tried from your address; try again in a few minutes",
            ),
            Self::TooManyConnections => (
                StatusCode::TOO_MANY_REQUESTS,
                "too many open connections from your address",
            ),
            Self::TooManyListeners => (
                StatusCode::TOO_MANY_REQUESTS,
                "too many devices are listening to this space",
            ),
            Self::TooManyBuffered => (
                StatusCode::TOO_MANY_REQUESTS,
                "too many uploads at once from your address",
            ),
            Self::UploadsUsed => (
                StatusCode::TOO_MANY_REQUESTS,
                "your address uploaded its share for today; it starts over at midnight UTC",
            ),
            Self::BodyTooLarge => (StatusCode::PAYLOAD_TOO_LARGE, "the request is too large"),
            Self::StorageFull => (StatusCode::INSUFFICIENT_STORAGE, "server storage is full"),
            Self::NoDrops => (StatusCode::FORBIDDEN, NO_DROPS_ON_PLAN),
            Self::TooManyDrops => (
                StatusCode::TOO_MANY_REQUESTS,
                "this space has too many open links; stop one or wait until one ends",
            ),
            Self::DropsToday => (
                StatusCode::TOO_MANY_REQUESTS,
                "too many new links from your address today; try again tomorrow",
            ),
            Self::DropBusy => (
                StatusCode::CONFLICT,
                "this link's file is being uploaded already",
            ),
            Self::ReadOnly => (StatusCode::FORBIDDEN, "this link is read-only"),
            Self::DropNotFound => (StatusCode::NOT_FOUND, "This link doesn't exist."),
            Self::NoHead => (StatusCode::METHOD_NOT_ALLOWED, "use GET"),
            Self::NotOwnerOfLinks => (
                StatusCode::UNAUTHORIZED,
                "taking a link down needs the relay's account key",
            ),
            Self::NoWriteToken => (
                StatusCode::UNAUTHORIZED,
                "only the link's sender can send its clip",
            ),
            Self::NotSender => (
                StatusCode::FORBIDDEN,
                "only the link's sender can send its clip",
            ),
            Self::UnknownDropKind => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "this relay doesn't know this kind of link; update the relay",
            ),
            Self::DropUnknown => (
                StatusCode::GONE,
                "This link can't be opened on this relay's version.",
            ),
            Self::DropGone(gone) => (
                StatusCode::GONE,
                match gone {
                    Gone::UsedUp => "This link was used up.",
                    Gone::Expired => "This link has expired.",
                    Gone::Revoked => "The sender stopped this link.",
                    Gone::TakenDown => "This link was taken down.",
                },
            ),
            Self::NotAdmin => (
                StatusCode::UNAUTHORIZED,
                "making and revoking premium keys needs the relay's account key",
            ),
            Self::NoPremium => (
                StatusCode::NOT_FOUND,
                "this relay doesn't take premium keys",
            ),
            Self::Premium(e) => match e {
                KeyError::Unknown => (
                    StatusCode::UNAUTHORIZED,
                    "this relay doesn't know that premium key; check that you copied all of it",
                ),
                KeyError::Ended => (StatusCode::FORBIDDEN, "this premium key has ended"),
                KeyError::NoSlot => (StatusCode::FORBIDDEN, NO_PREMIUM_SLOT),
                KeyError::TakenByOther => (
                    StatusCode::CONFLICT,
                    "this space is premium with another key already",
                ),
                KeyError::NoSuchSpace => (
                    StatusCode::NOT_FOUND,
                    "this premium key doesn't upgrade that space",
                ),
                KeyError::TooManyMoves => (
                    StatusCode::TOO_MANY_REQUESTS,
                    "this premium key moved premium too often today; try again tomorrow",
                ),
                KeyError::BadRequest(msg) => (StatusCode::BAD_REQUEST, msg),
                KeyError::Save(_) => (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "the relay can't save that right now; try again later",
                ),
            },
            Self::UnknownSpace => (
                StatusCode::NOT_FOUND,
                "this relay doesn't know that space; open it in the app first",
            ),
            Self::OwnersSpace => (
                StatusCode::CONFLICT,
                "this space is the relay owner's: it has no limits to lift",
            ),
            Self::Internal(e) => {
                tracing::error!(error = %e, "storage error");
                (StatusCode::INTERNAL_SERVER_ERROR, "internal error")
            }
        };
        let body = Json(ErrorBody {
            error: message.into(),
        });
        (status, body).into_response()
    }
}

impl From<io::Error> for ApiError {
    fn from(e: io::Error) -> Self {
        Self::Internal(e)
    }
}

impl From<PutError> for ApiError {
    fn from(e: PutError) -> Self {
        match e {
            PutError::Full => Self::StorageFull,
            PutError::Io(e) => Self::Internal(e),
        }
    }
}

impl From<WriteError> for ApiError {
    fn from(e: WriteError) -> Self {
        match e {
            WriteError::NotFound => Self::NotFound,
            WriteError::Busy => Self::DropBusy,
            WriteError::ReadOnly => Self::ReadOnly,
            WriteError::Gone(gone) => Self::DropGone(gone),
        }
    }
}

impl From<RendezvousError> for ApiError {
    fn from(e: RendezvousError) -> Self {
        match e {
            RendezvousError::NotFound => Self::NotFound,
            RendezvousError::Taken => Self::Conflict("that message was written already"),
            RendezvousError::TooMany | RendezvousError::Full => Self::TooManyCodes,
        }
    }
}

impl From<UploadError> for ApiError {
    fn from(e: UploadError) -> Self {
        match e {
            UploadError::Full => Self::StorageFull,
            UploadError::TooMany => Self::TooManyUploads,
            UploadError::NotFound => Self::NotFound,
            UploadError::Invalid(msg) => Self::BadRequest(msg),
            UploadError::TooLarge => Self::TooLarge,
            UploadError::Incomplete => Self::Conflict("the upload is missing chunks"),
            UploadError::Busy => Self::Conflict("that chunk is being written already"),
            UploadError::TransferUsed => Self::TransferUsed,
            UploadError::Io(e) => Self::Internal(e),
        }
    }
}

fn parse_channel(s: &str) -> Result<ChannelId, ApiError> {
    s.parse()
        .map_err(|_| ApiError::BadRequest("invalid channel id"))
}

fn parse_slot(s: &str) -> Result<InviteSlot, ApiError> {
    s.parse()
        .map_err(|_| ApiError::BadRequest("invalid invite slot"))
}

fn parse_id(s: &str) -> Result<Ulid, ApiError> {
    s.parse()
        .map_err(|_| ApiError::BadRequest("invalid clip id"))
}

/// The space whose plan pays for a request's transfer: the channel itself,
/// except for a drop, which its parent space pays for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Billed(ChannelId);

/// Resolves the space's account, registering the space if it's new, and
/// hands its [`Limits`], its [`ChannelId`] and who's [`Billed`] to the handler.
async fn authorize(
    State(state): State<AppState>,
    params: RawPathParams,
    mut req: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let channel = params
        .iter()
        .find(|(name, _)| *name == "channel")
        .map(|(_, value)| parse_channel(value))
        .expect("authorize only guards routes under a channel")?;
    if let Some(access) = state.drops.access(&channel, state.clock.now_ms()) {
        let write = drop_write(&state, &req, access)?;
        let extensions = req.extensions_mut();
        extensions.insert(channel);
        extensions.insert(Billed(write.parent));
        extensions.insert(write.limits);
        return Ok(next.run(req).await);
    }
    let key = bearer(req.headers());
    let config = &state.config;
    let client = client_of(&req);
    let account = state
        .accounts
        .authorize(config, &channel, key, client, state.clock.now_ms())
        .await
        .map_err(|refusal| match refusal {
            Refusal::Unauthorized => ApiError::Unauthorized,
            Refusal::TooManySpaces => ApiError::TooManySpaces,
        })?;
    let limits = match account {
        Some((account, seen)) => {
            if seen != Seen::Before {
                state.stats.record(state.clock.now_ms(), |u| {
                    u.active_spaces += 1;
                    u.new_spaces += u64::from(seen == Seen::New);
                });
            }
            state
                .accounts
                .limits_of(account, &channel, config, state.clock.now_ms())
        }
        None => Limits::unlimited(config),
    };
    let extensions = req.extensions_mut();
    extensions.insert(limits);
    extensions.insert(channel);
    extensions.insert(Billed(channel));
    Ok(next.run(req).await)
}

/// What a request to a drop's channel may do there: upload its one clip
/// while it's open, nothing else. It never registers the channel as a space.
#[derive(Debug, Clone, Copy)]
struct DropWrite {
    parent: ChannelId,
    /// The parent's, sized and timed for the drop.
    limits: Limits,
}

/// What a drop's channel takes: its clip, by the routes below, from its
/// sender (who has its write token), under its parent's plan, at most as
/// big as the drop allows and kept until it expires. Its other routes don't
/// exist.
fn drop_write(state: &AppState, req: &Request, access: Access) -> Result<DropWrite, ApiError> {
    let route = req
        .extensions()
        .get::<MatchedPath>()
        .and_then(|p| p.as_str().split_once("{channel}"))
        .map_or("", |(_, route)| route);
    let method = req.method();
    let upload = route.starts_with("/uploads/{id}");
    let write = matches!(
        (method.as_str(), route),
        ("POST", "/clips" | "/uploads" | "/uploads/{id}/complete")
            | ("PUT", "/uploads/{id}/chunks/{index}")
            | ("GET" | "DELETE", "/uploads/{id}")
    );
    let drop = match access {
        Access::Gone(gone) => return Err(ApiError::DropGone(gone)),
        Access::Unknown => return Err(ApiError::DropUnknown),
        _ if !write => return Err(ApiError::NotFound),
        Access::Open(drop) => drop,
        // Asked again for an upload that just finished, `complete` answers
        // with its clip as for any channel.
        Access::Sealed(drop) if upload => drop,
        Access::Sealed(_) => return Err(ApiError::ReadOnly),
    };
    match bearer(req.headers()) {
        None => return Err(ApiError::NoWriteToken),
        Some(token) if !drop.may_write(token) => return Err(ApiError::NotSender),
        Some(_) => {}
    }
    let now = state.clock.now_ms();
    let mut limits = state.accounts.limits(&state.config, &drop.parent, now);
    limits.max_clip_bytes = match (limits.max_clip_bytes, drop.max_bytes) {
        (Some(plan), Some(max)) => Some(plan.min(max)),
        (plan, max) => plan.or(max),
    };
    limits.default_ttl_ms = drop.remaining_ms;
    limits.max_ttl_ms = drop.remaining_ms;
    limits.drops = None;
    Ok(DropWrite {
        parent: drop.parent,
        limits,
    })
}

/// Who's asking, as a [`Client`] extension for the handlers; and per-address
/// request rates, on a public relay only.
async fn identify(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let client = Client::of(&req);
    state.clients.check_forwarding(&req, &client);
    req.extensions_mut().insert(client);
    let clients = &state.clients;
    if !clients.allow(&clients.requests, &client, state.clock.now_ms()) {
        // Only here: other 429s (quotas) don't pass by waiting a moment.
        let secs = (60 / state.config.requests_per_minute).max(1);
        return Ok((
            [(header::RETRY_AFTER, HeaderValue::from(secs))],
            ApiError::RateLimited,
        )
            .into_response());
    }
    Ok(next.run(req).await)
}

/// Counts each API request, how it ended and the bytes of its body and its
/// response's, as they stream.
async fn count(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let counted = |add: fn(&mut yacs_core::api::Usage, u64)| {
        let (stats, clock) = (state.stats.clone(), state.clock.clone());
        move |frame: http_body::Frame<Bytes>| {
            if let Some(data) = frame.data_ref() {
                let n = data.len() as u64;
                stats.record(clock.now_ms(), |u| add(u, n));
            }
            frame
        }
    };
    let req = req.map(|body| Body::new(body.map_frame(counted(|u, n| u.bytes_in += n))));
    let res = next.run(req).await;
    let status = res.status();
    state.stats.record(state.clock.now_ms(), |u| {
        u.requests += 1;
        match status {
            StatusCode::TOO_MANY_REQUESTS => u.limited += 1,
            StatusCode::PAYLOAD_TOO_LARGE => u.too_large += 1,
            StatusCode::INSUFFICIENT_STORAGE => u.storage_full += 1,
            StatusCode::UNAUTHORIZED => u.unauthorized += 1,
            s if s.is_server_error() => u.errors += 1,
            _ => {}
        }
    });
    res.map(|body| Body::new(body.map_frame(counted(|u, n| u.bytes_out += n))))
}

/// For the relay's owner and their monitors: see [`RelayStats`].
async fn stats(State(state): State<AppState>, headers: HeaderMap) -> Result<Response, ApiError> {
    let c = &state.config;
    let keys = [&c.access_token, &c.stats_token];
    if keys.iter().all(|k| k.is_none()) {
        return Err(ApiError::NotFound);
    }
    let given = bearer(&headers).ok_or(ApiError::NotOwner)?;
    let known = keys
        .iter()
        .filter_map(|k| k.as_deref())
        .any(|k| same_key(given, k));
    if !known {
        return Err(ApiError::NotOwner);
    }
    let now = state.clock.now_ms();
    let recent = state.stats.report(now);
    let stats = RelayStats {
        version: env!("CARGO_PKG_VERSION").into(),
        uptime_secs: state.stats.uptime_secs(now),
        disk_used_bytes: state.store.used_bytes(),
        disk_max_bytes: c.max_disk.as_u64(),
        free_disk_max_bytes: c.free_disk(),
        listeners: state.events.listeners(),
        spaces: (c.public || c.access_token.is_some()).then(|| state.accounts.census(now)),
        last_hour: recent.last_hour,
        today: recent.today,
        hours: recent.hours,
        days: recent.days,
    };
    Ok((
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(stats),
    )
        .into_response())
}

fn client_of(req: &Request) -> Client {
    req.extensions()
        .get::<Client>()
        .copied()
        .unwrap_or_else(|| Client::of(req))
}

/// The address this relay counts the caller's limits under: for checking that
/// a reverse proxy passes on the client's address. Only ever the caller's own.
async fn address(Extension(client): Extension<Client>) -> Response {
    (
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        format!("{}\n", client.display()),
    )
        .into_response()
}

/// An upload counted against the uploader's address (for a free space, on a
/// public relay) and the space's daily transfer. Given back when dropped,
/// unless [`keep`](Self::keep) says the upload was stored.
struct Charged<'a> {
    state: &'a AppState,
    channel: ChannelId,
    client: Client,
    bytes: u64,
    now_ms: u64,
    address: bool,
    space: bool,
}

impl<'a> Charged<'a> {
    fn take(
        state: &'a AppState,
        billed: &Billed,
        client: &Client,
        limits: &Limits,
        bytes: u64,
    ) -> Result<Self, ApiError> {
        let mut charged = Self {
            state,
            channel: billed.0,
            client: *client,
            bytes,
            now_ms: state.clock.now_ms(),
            address: false,
            space: false,
        };
        if limits.plan == Plan::Free && state.clients.enabled() {
            let limit = state.config.free_daily_upload_per_ip.as_u64();
            if !state
                .accounts
                .charge_upload(client, bytes, limit, charged.now_ms)
            {
                return Err(ApiError::UploadsUsed);
            }
            charged.address = true;
        }
        charge(state, billed, limits, bytes)?;
        charged.space = limits.daily_transfer.is_some();
        Ok(charged)
    }

    fn keep(mut self) {
        (self.address, self.space) = (false, false);
    }
}

impl Drop for Charged<'_> {
    fn drop(&mut self) {
        let accounts = &self.state.accounts;
        if self.address {
            accounts.refund_upload(&self.client, self.bytes, self.now_ms);
        }
        if self.space {
            accounts.refund(&self.channel, self.bytes, self.now_ms);
        }
    }
}

/// A place among the uploads `client` has in memory at once, on a public relay.
fn buffer(state: &AppState, client: Client) -> Result<Option<Connection>, ApiError> {
    state
        .clients
        .buffer(client)
        .map_err(|Crowded| ApiError::TooManyBuffered)
}

/// A drop's one clip, claimed for a write. Given back when dropped, unless
/// [`keep`](Self::keep) says the write goes on (an upload) or
/// [`seal`](Self::seal) ends it.
struct Claim<'a> {
    state: &'a AppState,
    channel: ChannelId,
    held: bool,
}

impl<'a> Claim<'a> {
    /// `None` if `channel` isn't a drop.
    fn take(
        state: &'a AppState,
        channel: &ChannelId,
        pieces: u64,
    ) -> Result<Option<Self>, ApiError> {
        if state.drops.parent(channel).is_none() {
            return Ok(None);
        }
        state.drops.claim(channel, pieces, state.clock.now_ms())?;
        Ok(Some(Self {
            state,
            channel: *channel,
            held: true,
        }))
    }

    fn keep(mut self) {
        self.held = false;
    }

    async fn seal(mut self, size: u64) {
        self.held = false;
        self.state.drops.seal(&self.channel, size).await;
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        if self.held {
            let now = self.state.clock.now_ms();
            self.state.drops.release(&self.channel, now);
        }
    }
}

/// The body, up to what the space's plan allows for a clip.
async fn read_body(state: &AppState, limits: &Limits, body: Body) -> Result<Bytes, ApiError> {
    let max = state.config.max_size.as_u64();
    let limit = limits.max_clip_bytes.map_or(max, |plan| plan.min(max));
    match axum::body::to_bytes(body, limit as usize).await {
        Ok(body) => Ok(body),
        // Over the plan's size, if it has one: say how big a clip may be.
        Err(_) => check_clip_size(limits, u64::MAX).and(Err(ApiError::BodyTooLarge)),
    }
}

/// Counts `bytes` against the paying space's daily transfer.
fn charge(state: &AppState, billed: &Billed, limits: &Limits, bytes: u64) -> Result<(), ApiError> {
    match state.accounts.charge(
        &billed.0,
        bytes,
        limits.daily_transfer,
        state.clock.now_ms(),
    ) {
        true => Ok(()),
        false => Err(ApiError::TransferUsed),
    }
}

/// Refuses clips bigger than the space's plan allows.
fn check_clip_size(limits: &Limits, bytes: u64) -> Result<(), ApiError> {
    match limits.max_clip_bytes {
        Some(max) if bytes > max => Err(ApiError::OverPlan(format!(
            "too large for this space: at most {}",
            bytesize::ByteSize::b(max).display().si()
        ))),
        _ => Ok(()),
    }
}

async fn limits(
    State(state): State<AppState>,
    Extension(limits): Extension<Limits>,
    Extension(billed): Extension<Billed>,
) -> Result<Json<SpaceLimits>, ApiError> {
    let used = state.accounts.transferred(&billed.0, state.clock.now_ms());
    Ok(Json(limits.report(used)))
}

/// Open to all: devices joining a space have no key. A wrong key is still
/// refused, so apps can check one here.
async fn server_config(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<ServerConfig>, ApiError> {
    let c = &state.config;
    // A premium key is no account key, and isn't checked here.
    if check_key(c, bearer(&headers)) == KeyGiven::Wrong {
        return Err(ApiError::Unauthorized);
    }
    Ok(Json(ServerConfig {
        default_ttl_secs: c.default_ttl.as_secs(),
        max_ttl_secs: c.max_ttl.as_secs(),
        max_size_bytes: c.max_size.as_u64(),
        max_clips: c.max_clips_per_channel,
        version: Some(env!("CARGO_PKG_VERSION").into()),
        chunked: Some(ChunkedConfig {
            max_chunk_bytes: u64::from(MAX_CHUNK_SIZE),
        }),
        accounts: Some(AccountsConfig {
            public: c.public,
            premium: c.premium(),
        }),
        legal: c.privacy_url.is_some() && c.imprint_url.is_some(),
        abuse: c.abuse_url.is_some(),
    }))
}

/// Compares two keys as SHA-256 digests in constant time, so neither the
/// key nor its length leaks.
fn same_key(given: &str, expected: &str) -> bool {
    use sha2::{Digest, Sha256};
    bool::from(Sha256::digest(given).ct_eq(&Sha256::digest(expected)))
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|v| !v.is_empty())
}

#[derive(Deserialize)]
struct CreateQuery {
    /// Seconds. Missing means the server default; longer than the max is clamped.
    ttl: Option<u64>,
}

async fn create(
    State(state): State<AppState>,
    Extension(channel): Extension<ChannelId>,
    Query(query): Query<CreateQuery>,
    Extension(limits): Extension<Limits>,
    Extension(billed): Extension<Billed>,
    Extension(client): Extension<Client>,
    body: Body,
) -> Result<(StatusCode, Json<ClipMeta>), ApiError> {
    let _buffer = buffer(&state, client)?;
    let body = read_body(&state, &limits, body).await?;
    check_envelope(&body)?;
    let ttl_ms = ttl_ms(&limits, query.ttl)?;
    check_clip_size(&limits, body.len() as u64)?;
    let charged = Charged::take(&state, &billed, &client, &limits, body.len() as u64)?;
    let claim = Claim::take(&state, &channel, 1)?;
    let now = state.clock.now_ms();
    let meta = state
        .store
        .put(&channel, &body, now, now + ttl_ms, limits.disk_share)
        .await?;
    charged.keep();
    if let Some(claim) = claim {
        claim.seal(meta.size).await;
    }
    state.stats.record(now, |u| u.clips += 1);
    state
        .events
        .publish(&channel, ChannelEvent::Added { clip: meta.clone() });
    Ok((StatusCode::CREATED, Json(meta)))
}

/// Only the structure is checked; the server can't (and shouldn't) decrypt.
fn check_envelope(body: &[u8]) -> Result<(), ApiError> {
    Envelope::from_bytes(body).map_err(|_| ApiError::BadRequest("body is not a YACS envelope"))?;
    Ok(())
}

fn ttl_ms(limits: &Limits, ttl_secs: Option<u64>) -> Result<u64, ApiError> {
    Ok(match ttl_secs {
        None => limits.default_ttl_ms,
        Some(0) => return Err(ApiError::BadRequest("ttl must be greater than zero")),
        Some(secs) => secs.saturating_mul(1000).min(limits.max_ttl_ms),
    })
}

async fn create_invite(
    State(state): State<AppState>,
    Extension(channel): Extension<ChannelId>,
    Path((_, slot)): Path<(String, String)>,
    Query(query): Query<CreateQuery>,
    Extension(client): Extension<Client>,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    let slot = parse_slot(&slot)?;
    if body.is_empty() || body.len() > MAX_SEALED_INVITE {
        return Err(ApiError::BadRequest("an invite is 1 to 4096 bytes"));
    }
    let ttl_ms = match query.ttl {
        Some(0) => return Err(ApiError::BadRequest("ttl must be greater than zero")),
        ttl => ttl.unwrap_or(MAX_INVITE_TTL_SECS).min(MAX_INVITE_TTL_SECS) * 1000,
    };
    let now = state.clock.now_ms();
    state
        .invites
        .put(channel, client, slot, body, now, now + ttl_ms)
        .map_err(|e| match e {
            InviteError::Exists => ApiError::Conflict("there's already an invite in that slot"),
            InviteError::TooMany => ApiError::TooManyInvites,
        })?;
    Ok(StatusCode::CREATED)
}

async fn revoke_invite(
    State(state): State<AppState>,
    Extension(channel): Extension<ChannelId>,
    Path((_, slot)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let slot = parse_slot(&slot)?;
    match state.invites.revoke(&channel, &slot) {
        true => Ok(StatusCode::NO_CONTENT),
        false => Err(ApiError::NotFound),
    }
}

async fn take_invite(
    State(state): State<AppState>,
    Path(slot): Path<String>,
) -> Result<Response, ApiError> {
    let slot = parse_slot(&slot)?;
    let (channel, sealed) = state
        .invites
        .take(&slot, state.clock.now_ms())
        .ok_or(ApiError::NotFound)?;
    state.events.publish(
        &channel,
        ChannelEvent::InviteUsed {
            slot: slot.to_string(),
        },
    );
    Ok((
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static(ENVELOPE_CONTENT_TYPE),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        sealed,
    )
        .into_response())
}

#[derive(Deserialize)]
struct WaitQuery {
    /// Seconds to wait for the message; at most 25.
    wait: Option<u64>,
}

fn check_message(body: &[u8]) -> Result<(), ApiError> {
    if body.is_empty() || body.len() > MAX_MESSAGE {
        return Err(ApiError::BadRequest("a message is 1 to 4096 bytes"));
    }
    Ok(())
}

fn check_index(index: u8) -> Result<u8, ApiError> {
    match index <= MAX_INDEX {
        true => Ok(index),
        false => Err(ApiError::BadRequest("no such message")),
    }
}

async fn open_rendezvous(
    State(state): State<AppState>,
    Extension(channel): Extension<ChannelId>,
    Extension(client): Extension<Client>,
    body: Bytes,
) -> Result<(StatusCode, Json<RendezvousOpened>), ApiError> {
    check_message(&body)?;
    let now = state.clock.now_ms();
    let clients = &state.clients;
    // Else one space could open and close codes until none are left.
    if !clients.allow(&clients.codes, &client, now) {
        return Err(ApiError::TooManyCodes);
    }
    let nameplate = state
        .rendezvous
        .open(channel, body, now, now + CODE_TTL_SECS * 1000)?;
    Ok((StatusCode::CREATED, Json(RendezvousOpened { nameplate })))
}

async fn close_rendezvous(
    State(state): State<AppState>,
    Extension(channel): Extension<ChannelId>,
    Path((_, nameplate)): Path<(String, u16)>,
) -> Result<StatusCode, ApiError> {
    match state
        .rendezvous
        .close(&channel, nameplate, state.clock.now_ms())
    {
        true => Ok(StatusCode::NO_CONTENT),
        false => Err(ApiError::NotFound),
    }
}

async fn inviter_writes(
    State(state): State<AppState>,
    Extension(channel): Extension<ChannelId>,
    Path((_, nameplate, index)): Path<(String, u16, u8)>,
    Extension(client): Extension<Client>,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    check_message(&body)?;
    let now = state.clock.now_ms();
    state.rendezvous.put(
        nameplate,
        Side::A,
        check_index(index)?,
        body,
        Some(&channel),
        client,
        now,
    )?;
    Ok(StatusCode::NO_CONTENT)
}

/// Every answer counts against the address's lookups: a stranger could
/// otherwise spoil (and guess) every open code.
async fn joiner_writes(
    State(state): State<AppState>,
    Path((nameplate, index)): Path<(u16, u8)>,
    Extension(client): Extension<Client>,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    check_message(&body)?;
    let index = check_index(index)?;
    let now = state.clock.now_ms();
    let clients = &state.clients;
    if !clients.allow(&clients.lookups, &client, now) {
        return Err(ApiError::TooManyLookups);
    }
    state
        .rendezvous
        .put(nameplate, Side::B, index, body, None, client, now)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn inviter_reads(
    State(state): State<AppState>,
    Extension(channel): Extension<ChannelId>,
    Path((_, nameplate, index)): Path<(String, u16, u8)>,
    Query(query): Query<WaitQuery>,
    Extension(client): Extension<Client>,
) -> Result<Response, ApiError> {
    let index = check_index(index)?;
    read_message(
        &state,
        nameplate,
        Side::B,
        index,
        Some(&channel),
        client,
        query,
    )
    .await
}

/// Codes that aren't there count against the address's lookups, so nobody
/// can look for the open ones.
async fn joiner_reads(
    State(state): State<AppState>,
    Path((nameplate, index)): Path<(u16, u8)>,
    Query(query): Query<WaitQuery>,
    Extension(client): Extension<Client>,
) -> Result<Response, ApiError> {
    let index = check_index(index)?;
    let clients = &state.clients;
    if !clients.ready(&clients.lookups, &client, state.clock.now_ms()) {
        return Err(ApiError::TooManyLookups);
    }
    let read = read_message(&state, nameplate, Side::A, index, None, client, query).await;
    if matches!(read, Err(ApiError::NotFound)) {
        clients.spend(&clients.lookups, &client, state.clock.now_ms());
    }
    read
}

async fn read_message(
    state: &AppState,
    nameplate: u16,
    side: Side,
    index: u8,
    channel: Option<&ChannelId>,
    client: Client,
    query: WaitQuery,
) -> Result<Response, ApiError> {
    let wait = std::time::Duration::from_secs(query.wait.unwrap_or(25));
    // Only a read that waits holds a connection open.
    let _connection = match wait.is_zero() {
        true => None,
        false => state
            .clients
            .connect(client)
            .map_err(|Crowded| ApiError::TooManyConnections)?,
    };
    let clock = state.clock.clone();
    let message = state
        .rendezvous
        .read(
            nameplate,
            side,
            index,
            channel,
            client,
            || clock.now_ms(),
            wait,
        )
        .await?;
    Ok(match message {
        Some(message) => (
            [
                (
                    header::CONTENT_TYPE,
                    HeaderValue::from_static(ENVELOPE_CONTENT_TYPE),
                ),
                (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
            ],
            message,
        )
            .into_response(),
        None => StatusCode::NO_CONTENT.into_response(),
    })
}

/// Registers a link for the space (see `yacs_core::api::CreateDrop`), which
/// then takes one clip like any channel.
async fn create_drop(
    State(state): State<AppState>,
    Extension(parent): Extension<ChannelId>,
    Extension(limits): Extension<Limits>,
    Extension(client): Extension<Client>,
    Json(body): Json<serde_json::Value>,
) -> Result<(StatusCode, Json<DropCreated>), ApiError> {
    // A kind it doesn't know is refused with a reason, not made one-way.
    if let Some(kind) = body.get("kind")
        && DropKind::deserialize(kind).is_err()
    {
        return Err(ApiError::UnknownDropKind);
    }
    let body: CreateDrop = serde_json::from_value(body)
        .map_err(|_| ApiError::BadRequest("that isn't a request for a link"))?;
    let plan = limits.drops.ok_or(ApiError::NoDrops)?;
    let channel = parse_channel(&body.channel)?;
    if body.ttl_secs == 0 {
        return Err(ApiError::BadRequest("ttl must be greater than zero"));
    }
    if body.note.as_ref().is_some_and(|n| n.len() > MAX_DROP_NOTE) {
        return Err(ApiError::BadRequest("the note is too long"));
    }
    if body
        .preview
        .as_ref()
        .is_some_and(|p| p.len() > MAX_DROP_PREVIEW)
    {
        return Err(ApiError::BadRequest("the preview is too long"));
    }
    let now = state.clock.now_ms();
    // A drop is a channel of its own, never one in use.
    let in_use = channel == parent
        || state.accounts.account(&channel).is_some()
        || !state.store.list(&channel, now).await?.is_empty();
    if in_use {
        return Err(ApiError::Conflict("that channel is in use"));
    }
    let downloads = body.downloads.clamp(1, plan.max_downloads);
    let expires_at_ms = now + body.ttl_secs.min(plan.max_ttl_secs).saturating_mul(1000);
    let free = limits.plan == Plan::Free;
    let per_client =
        (free && state.clients.enabled()).then_some((client, state.config.new_drops_per_ip));
    let (write_token, write_hash) = new_write_token()?;
    let new = NewDrop {
        parent,
        channel,
        downloads,
        expires_ms: expires_at_ms,
        max_bytes: plan.max_bytes,
        note: body.note,
        preview: body.preview,
        write_hash,
        max_open: plan.max_open,
        free,
        per_client,
    };
    state.drops.create(new, now).await.map_err(|e| match e {
        CreateError::Exists => ApiError::Conflict("that channel is in use"),
        CreateError::TooMany => ApiError::TooManyDrops,
        CreateError::TooManyToday => ApiError::DropsToday,
    })?;
    state.stats.record(now, |u| u.drops += 1);
    state.events.publish(
        &parent,
        ChannelEvent::DropChanged {
            channel: channel.to_string(),
        },
    );
    let created = DropCreated {
        expires_at_ms,
        downloads,
        max_bytes: plan.max_bytes,
        write_token,
    };
    Ok((StatusCode::CREATED, Json(created)))
}

#[derive(Deserialize)]
struct UploadQuery {
    ttl: Option<u64>,
    /// Sealed bytes of all chunks.
    length: u64,
    /// Sealed bytes of every chunk but the last.
    chunk_size: u64,
}

async fn create_upload(
    State(state): State<AppState>,
    Extension(channel): Extension<ChannelId>,
    Query(query): Query<UploadQuery>,
    Extension(limits): Extension<Limits>,
    Extension(billed): Extension<Billed>,
    Extension(client): Extension<Client>,
    body: Body,
) -> Result<(StatusCode, Json<UploadCreated>), ApiError> {
    let _buffer = buffer(&state, client)?;
    let body = read_body(&state, &limits, body).await?;
    check_envelope(&body)?;
    let ttl_ms = ttl_ms(&limits, query.ttl)?;
    let layout = ChunkLayout::new(query.length, query.chunk_size).map_err(ApiError::BadRequest)?;
    let size = (body.len() as u64).saturating_add(query.length);
    check_clip_size(&limits, size)?;
    let charged = Charged::take(&state, &billed, &client, &limits, size)?;
    let claim = Claim::take(&state, &channel, 1 + layout.count())?;
    let now = state.clock.now_ms();
    // A free or premium upload can't hold its share of the disk for longer
    // than its clip could.
    let deadline = (limits.plan != Plan::Unlimited)
        .then(|| now + limits.max_ttl_ms.max(MIN_UPLOAD_DEADLINE_MS));
    // A link's sender is sending now: one that stops frees the link soon.
    let idle = match claim {
        Some(_) => OPEN_IDLE_MS,
        None => UPLOAD_IDLE_MS,
    };
    let id = state
        .store
        .create_upload(
            &channel,
            &body,
            layout,
            ttl_ms,
            now,
            (idle, deadline),
            limits.disk_share,
        )
        .await?;
    charged.keep();
    if let Some(claim) = claim {
        claim.keep();
    }
    Ok((
        StatusCode::CREATED,
        Json(UploadCreated { id: id.to_string() }),
    ))
}

async fn put_chunk(
    State(state): State<AppState>,
    Extension(channel): Extension<ChannelId>,
    Path((_, id, index)): Path<(String, String, u64)>,
    Extension(limits): Extension<Limits>,
    Extension(billed): Extension<Billed>,
    body: Body,
) -> Result<StatusCode, ApiError> {
    let id = parse_id(&id)?;
    let body = TryStreamExt::map_err(body.into_data_stream(), io::Error::other);
    // A chunk sent again (say, after a lost connection) counts once more.
    let again = |len| charge(&state, &billed, &limits, len).is_ok();
    state
        .store
        .put_chunk(&channel, id, index, body, state.clock.now_ms(), again)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn upload_status(
    State(state): State<AppState>,
    Extension(channel): Extension<ChannelId>,
    Path((_, id)): Path<(String, String)>,
) -> Result<Json<UploadStatus>, ApiError> {
    let id = parse_id(&id)?;
    let received = state
        .store
        .upload_status(&channel, id)
        .ok_or(ApiError::NotFound)?;
    Ok(Json(UploadStatus { received }))
}

/// Asked again for an upload it just finished, answers with the same clip
/// (200 instead of 201), and the devices hear of it once.
async fn complete_upload(
    State(state): State<AppState>,
    Extension(channel): Extension<ChannelId>,
    Path((_, id)): Path<(String, String)>,
) -> Result<(StatusCode, Json<ClipMeta>), ApiError> {
    let id = parse_id(&id)?;
    let now = state.clock.now_ms();
    let (meta, made) = state.store.complete_upload(&channel, id, now).await?;
    if !made {
        return Ok((StatusCode::OK, Json(meta)));
    }
    state.drops.seal(&channel, meta.size).await;
    state.stats.record(now, |u| u.clips += 1);
    state
        .events
        .publish(&channel, ChannelEvent::Added { clip: meta.clone() });
    Ok((StatusCode::CREATED, Json(meta)))
}

async fn abort_upload(
    State(state): State<AppState>,
    Extension(channel): Extension<ChannelId>,
    Path((_, id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let id = parse_id(&id)?;
    match state.store.abort_upload(&channel, id).await? {
        true => {
            state.drops.release(&channel, state.clock.now_ms());
            Ok(StatusCode::NO_CONTENT)
        }
        false => Err(ApiError::NotFound),
    }
}

/// The space's open links, and those used up today, newest first.
async fn list_drops(
    State(state): State<AppState>,
    Extension(parent): Extension<ChannelId>,
) -> Response {
    let drops = state.drops.list(&parent, state.clock.now_ms());
    ([NO_STORE], Json(drops)).into_response()
}

/// The space stops one of its links.
async fn revoke_drop(
    State(state): State<AppState>,
    Extension(parent): Extension<ChannelId>,
    Path((_, drop)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let channel = drop.parse().map_err(|_| ApiError::NotFound)?;
    end_drop(&state, &channel, Some(&parent), Gone::Revoked).await
}

/// The relay's owner takes a link down, say after a report of abuse.
async fn take_down_drop(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(drop): Path<String>,
) -> Result<StatusCode, ApiError> {
    if check_key(&state.config, bearer(&headers)) != KeyGiven::Owner {
        return Err(ApiError::NotOwnerOfLinks);
    }
    let channel = drop.parse().map_err(|_| ApiError::DropNotFound)?;
    end_drop(&state, &channel, None, Gone::TakenDown).await
}

async fn end_drop(
    state: &AppState,
    channel: &ChannelId,
    parent: Option<&ChannelId>,
    gone: Gone,
) -> Result<StatusCode, ApiError> {
    let now = state.clock.now_ms();
    let (parent, saved) = state
        .drops
        .end(channel, parent, gone, now)
        .await
        .ok_or(ApiError::NotFound)?;
    if saved {
        clear_gone(state, channel).await;
    }
    let event = ChannelEvent::DropChanged {
        channel: channel.to_string(),
    };
    state.events.publish(&parent, event);
    Ok(StatusCode::NO_CONTENT)
}

/// Deletes a gone drop's clip, if it's still there, once that it's gone is
/// saved: a relay that crashes then still knows the link is gone. Left for
/// the reaper if it can't go now (Windows keeps open files).
async fn clear_gone(state: &AppState, channel: &ChannelId) {
    if !state.drops.uncleared(channel) {
        return;
    }
    if let Err(e) = state.drops.save().await {
        tracing::error!(error = %e, "can't save the links");
        return;
    }
    match state.store.clear(channel).await {
        Ok(()) => state.drops.cleared(channel),
        Err(e) => tracing::warn!(error = %e, "can't delete a gone link's clip"),
    }
}

/// What a link holds, before anything is downloaded: free, as often as
/// asked.
async fn drop_status(
    State(state): State<AppState>,
    Path(drop): Path<String>,
) -> Result<Response, ApiError> {
    let (channel, _) = drop_channel(&state, &drop)?;
    let status: DropStatus = state
        .drops
        .status(&channel, state.clock.now_ms())
        .ok_or(ApiError::DropNotFound)?;
    Ok(([NO_STORE], Json(status)).into_response())
}

/// A drop's channel, if it's a link that's still there.
fn drop_channel(state: &AppState, drop: &str) -> Result<(ChannelId, ChannelId), ApiError> {
    let channel: ChannelId = drop.parse().map_err(|_| ApiError::DropNotFound)?;
    match state.drops.access(&channel, state.clock.now_ms()) {
        None => Err(ApiError::DropNotFound),
        Some(Access::Gone(gone)) => Err(ApiError::DropGone(gone)),
        Some(Access::Unknown) => Err(ApiError::DropUnknown),
        Some(Access::Open(drop) | Access::Sealed(drop)) => Ok((channel, drop.parent)),
    }
}

/// What a link holds: its clip once it's uploaded, nothing before. Free:
/// only fetching the clip counts.
async fn drop_clips(
    State(state): State<AppState>,
    Path(drop): Path<String>,
) -> Result<Response, ApiError> {
    let (channel, _) = drop_channel(&state, &drop)?;
    let clips = match state.drops.access(&channel, state.clock.now_ms()) {
        Some(Access::Sealed(_)) => state.store.list(&channel, state.clock.now_ms()).await?,
        _ => Vec::new(),
    };
    Ok(([NO_STORE], Json(clips)).into_response())
}

/// Never kept along the way: each piece counts.
const NO_STORE: (header::HeaderName, HeaderValue) =
    (header::CACHE_CONTROL, HeaderValue::from_static("no-store"));

async fn drop_clip(
    State(state): State<AppState>,
    method: Method,
    Path((drop, id)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    if method == Method::HEAD {
        return Err(ApiError::NoHead);
    }
    let (channel, parent) = drop_channel(&state, &drop)?;
    let id = parse_id(&id)?;
    let (meta, file, len) = state
        .store
        .get(&channel, id, state.clock.now_ms())
        .await?
        .ok_or(ApiError::DropNotFound)?;
    serve_piece(&state, &channel, &parent, 0, len).await?;
    Ok(envelope_response(&meta, file, len, "no-store"))
}

async fn drop_chunk(
    State(state): State<AppState>,
    method: Method,
    Path((drop, id, index)): Path<(String, String, u64)>,
) -> Result<Response, ApiError> {
    if method == Method::HEAD {
        return Err(ApiError::NoHead);
    }
    let (channel, parent) = drop_channel(&state, &drop)?;
    let id = parse_id(&id)?;
    let (_, file, len) = state
        .store
        .chunk(&channel, id, index, state.clock.now_ms())
        .await?
        .ok_or(ApiError::DropNotFound)?;
    serve_piece(&state, &channel, &parent, index.saturating_add(1), len).await?;
    Ok((
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static(ENVELOPE_CONTENT_TYPE),
            ),
            (header::CONTENT_LENGTH, HeaderValue::from(len)),
            NO_STORE,
        ],
        Body::from_stream(ReaderStream::with_capacity(file, IO_BUFFER)),
    )
        .into_response())
}

/// Counts a piece of a link going out, against the link and its space's
/// transfer. The space hears of each finished download. A link that's gone
/// now has its clip deleted (the file being sent is open already).
async fn serve_piece(
    state: &AppState,
    channel: &ChannelId,
    parent: &ChannelId,
    piece: u64,
    len: u64,
) -> Result<(), ApiError> {
    let now = state.clock.now_ms();
    let limits = state.accounts.limits(&state.config, parent, now);
    let billed = Billed(*parent);
    charge(state, &billed, &limits, len)?;
    let served = match state.drops.serve(channel, piece, len, now) {
        Ok(served) => served,
        Err(e) => {
            if limits.daily_transfer.is_some() {
                state.accounts.refund(parent, len, now);
            }
            return Err(match e {
                ServeError::NotFound => ApiError::DropNotFound,
                ServeError::Gone(gone) => {
                    clear_gone(state, channel).await;
                    ApiError::DropGone(gone)
                }
                // It ended now: its space hears of it like of a download.
                ServeError::Exhausted => {
                    clear_gone(state, channel).await;
                    let event = ChannelEvent::DropChanged {
                        channel: channel.to_string(),
                    };
                    state.events.publish(parent, event);
                    ApiError::DropGone(Gone::UsedUp)
                }
            });
        }
    };
    state.stats.record(now, |u| u.drop_bytes_out += len);
    if served.downloaded {
        let event = ChannelEvent::DropChanged {
            channel: channel.to_string(),
        };
        state.events.publish(parent, event);
    }
    if served.used_up
        && let Err(e) = state.drops.save().await
    {
        tracing::error!(error = %e, "can't save the links");
    }
    Ok(())
}

async fn get_chunk(
    State(state): State<AppState>,
    Extension(channel): Extension<ChannelId>,
    Path((_, id, index)): Path<(String, String, u64)>,
    Extension(limits): Extension<Limits>,
    Extension(billed): Extension<Billed>,
) -> Result<Response, ApiError> {
    let id = parse_id(&id)?;
    let now = state.clock.now_ms();
    let (meta, file, len) = state
        .store
        .chunk(&channel, id, index, now)
        .await?
        .ok_or(ApiError::NotFound)?;
    charge(&state, &billed, &limits, len)?;
    let max_age = meta.expires_at_ms.saturating_sub(now) / 1000;
    Ok((
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static(ENVELOPE_CONTENT_TYPE),
            ),
            (header::CONTENT_LENGTH, HeaderValue::from(len)),
            (
                header::CACHE_CONTROL,
                HeaderValue::try_from(format!("private, max-age={max_age}, immutable"))
                    .expect("numbers are valid header values"),
            ),
        ],
        Body::from_stream(ReaderStream::with_capacity(file, IO_BUFFER)),
    )
        .into_response())
}

async fn list(
    State(state): State<AppState>,
    Extension(channel): Extension<ChannelId>,
) -> Result<Json<Vec<ClipMeta>>, ApiError> {
    Ok(Json(
        state.store.list(&channel, state.clock.now_ms()).await?,
    ))
}

async fn latest(
    State(state): State<AppState>,
    Extension(channel): Extension<ChannelId>,
    Extension(limits): Extension<Limits>,
    Extension(billed): Extension<Billed>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let (meta, file, len) = state
        .store
        .latest(&channel, state.clock.now_ms())
        .await?
        .ok_or(ApiError::NotFound)?;

    let etag = etag(&meta);
    if headers
        .get(header::IF_NONE_MATCH)
        .is_some_and(|v| v.as_bytes() == etag.as_bytes() || v.as_bytes() == b"*")
    {
        return Ok((StatusCode::NOT_MODIFIED, [(header::ETAG, etag)]).into_response());
    }
    charge(&state, &billed, &limits, len)?;
    Ok(envelope_response(&meta, file, len, "private, no-cache"))
}

async fn get_clip(
    State(state): State<AppState>,
    Extension(channel): Extension<ChannelId>,
    Path((_, id)): Path<(String, String)>,
    Extension(limits): Extension<Limits>,
    Extension(billed): Extension<Billed>,
) -> Result<Response, ApiError> {
    let id = parse_id(&id)?;
    let now = state.clock.now_ms();
    let (meta, file, len) = state
        .store
        .get(&channel, id, now)
        .await?
        .ok_or(ApiError::NotFound)?;
    charge(&state, &billed, &limits, len)?;
    // A clip never changes, so it may be cached until it expires.
    let max_age = meta.expires_at_ms.saturating_sub(now) / 1000;
    let cache = format!("private, max-age={max_age}, immutable");
    Ok(envelope_response(&meta, file, len, &cache))
}

async fn delete_clip(
    State(state): State<AppState>,
    Extension(channel): Extension<ChannelId>,
    Path((_, id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let id = parse_id(&id)?;
    if state.store.delete(&channel, id).await? {
        state
            .events
            .publish(&channel, ChannelEvent::Deleted { id: id.to_string() });
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound)
    }
}

async fn clear(
    State(state): State<AppState>,
    Extension(channel): Extension<ChannelId>,
) -> Result<StatusCode, ApiError> {
    state.store.clear(&channel).await?;
    state.events.publish(&channel, ChannelEvent::Cleared);
    Ok(StatusCode::NO_CONTENT)
}

async fn events(
    State(state): State<AppState>,
    Extension(channel): Extension<ChannelId>,
    Extension(client): Extension<Client>,
) -> Result<Response, ApiError> {
    let connection = state
        .clients
        .connect(client)
        .map_err(|Crowded| ApiError::TooManyConnections)?;
    let stream = state
        .events
        .stream(&channel, connection)
        .ok_or(ApiError::TooManyListeners)?;
    // Tells nginx to pass each event on at once instead of buffering them.
    let no_buffering = (HeaderName::from_static("x-accel-buffering"), "no");
    Ok(([no_buffering], stream).into_response())
}

fn etag(meta: &ClipMeta) -> String {
    format!("\"{}\"", meta.id)
}

/// Streamed from the file, like chunks: a clip may be megabytes.
fn envelope_response(
    meta: &ClipMeta,
    file: tokio::fs::File,
    len: u64,
    cache_control: &str,
) -> Response {
    let header =
        |v: String| HeaderValue::try_from(v).expect("ids and numbers are valid header values");
    (
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static(ENVELOPE_CONTENT_TYPE),
            ),
            (header::CONTENT_LENGTH, HeaderValue::from(len)),
            (header::ETAG, header(etag(meta))),
            (header::CACHE_CONTROL, header(cache_control.to_owned())),
        ],
        [
            (HEADER_CLIP_ID, header(meta.id.clone())),
            (HEADER_CREATED_AT, header(meta.created_at_ms.to_string())),
            (HEADER_EXPIRES_AT, header(meta.expires_at_ms.to_string())),
            (HEADER_SIZE, header(meta.size.to_string())),
            (HEADER_CHUNKED, header(u8::from(meta.chunked).to_string())),
        ],
        Body::from_stream(ReaderStream::with_capacity(file, IO_BUFFER)),
    )
        .into_response()
}

/// The admin API takes only the relay's account key (not the stats key),
/// on a relay that takes premium keys.
fn admin(state: &AppState, headers: &HeaderMap) -> Result<(), ApiError> {
    if !state.config.premium() {
        return Err(ApiError::NoPremium);
    }
    match check_key(&state.config, bearer(headers)) {
        KeyGiven::Owner => Ok(()),
        _ => Err(ApiError::NotAdmin),
    }
}

async fn make_key(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<PremiumKeyMade>), ApiError> {
    admin(&state, &headers)?;
    let body: NewPremiumKey = serde_json::from_slice(&body)
        .map_err(|_| ApiError::BadRequest("that isn't a request for a premium key"))?;
    let now = state.clock.now_ms();
    let (key, info) = state
        .accounts
        .keys
        .make(body.spaces, body.note, body.until_ms, now)
        .await
        .map_err(ApiError::Premium)?;
    tracing::info!(id = %info.id, spaces = info.spaces, "made a premium key");
    Ok((StatusCode::CREATED, Json(PremiumKeyMade { key, info })))
}

async fn list_keys(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Vec<PremiumKeyInfo>>, ApiError> {
    admin(&state, &headers)?;
    Ok(Json(state.accounts.keys.list()))
}

async fn revoke_key(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<PremiumKeyInfo>, ApiError> {
    admin(&state, &headers)?;
    let now = state.clock.now_ms();
    let info = state
        .accounts
        .keys
        .revoke(&id, now)
        .await
        .map_err(|e| match e {
            KeyError::Unknown => ApiError::NotFound,
            e => ApiError::Premium(e),
        })?;
    tracing::info!(id = %info.id, "revoked a premium key");
    Ok(Json(info))
}

/// The premium key a request carries. Only premium routes take one.
fn premium_key<'a>(state: &AppState, headers: &'a HeaderMap) -> Result<&'a str, ApiError> {
    if !state.config.premium() {
        return Err(ApiError::NoPremium);
    }
    bearer(headers)
        .filter(|k| yacs_core::is_premium_key(k))
        .ok_or(ApiError::Premium(KeyError::Unknown))
}

async fn premium_status(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<PremiumStatus>, ApiError> {
    let key = premium_key(&state, &headers)?;
    let status = state.accounts.keys.status(key, state.clock.now_ms());
    Ok(Json(status.map_err(ApiError::Premium)?))
}

#[derive(Deserialize)]
struct UpgradeQuery {
    /// The space id of the key's space to move premium from.
    from: Option<String>,
}

/// A space premium may go to: one the relay knows, on the free plan.
fn premium_space(state: &AppState, channel: &ChannelId) -> Result<(), ApiError> {
    if state.drops.access(channel, state.clock.now_ms()).is_some() {
        return Err(ApiError::UnknownSpace);
    }
    match state.accounts.account(channel) {
        None => Err(ApiError::UnknownSpace),
        Some(Account::Owner) => Err(ApiError::OwnersSpace),
        Some(Account::Free) => Ok(()),
    }
}

async fn upgrade_space(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(space): Path<String>,
    Query(query): Query<UpgradeQuery>,
) -> Result<Json<PremiumStatus>, ApiError> {
    let key = premium_key(&state, &headers)?;
    let channel = parse_channel(&space)?;
    premium_space(&state, &channel)?;
    let now = state.clock.now_ms();
    let status = state
        .accounts
        .keys
        .attach(key, &channel, query.from.as_deref(), now)
        .await
        .map_err(ApiError::Premium)?;
    Ok(Json(status))
}

/// `space` is the space id of one of the key's spaces.
async fn downgrade_space(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(space): Path<String>,
) -> Result<Json<PremiumStatus>, ApiError> {
    let key = premium_key(&state, &headers)?;
    let now = state.clock.now_ms();
    let status = state
        .accounts
        .keys
        .detach(key, &space, now)
        .await
        .map_err(ApiError::Premium)?;
    Ok(Json(status))
}

/// A device that reset its space moves the old channel's premium to the
/// new one. Only a request to the old channel can, so only its members.
async fn carry_premium(
    State(state): State<AppState>,
    Extension(channel): Extension<ChannelId>,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    if !state.config.premium() {
        return Err(ApiError::NoPremium);
    }
    let body: CarryPremium = serde_json::from_slice(&body)
        .map_err(|_| ApiError::BadRequest("that isn't a space to carry premium to"))?;
    let to = parse_channel(&body.channel)?;
    if to == channel {
        return Err(ApiError::BadRequest("that's the same space"));
    }
    premium_space(&state, &to)?;
    let now = state.clock.now_ms();
    state
        .accounts
        .keys
        .carry(&channel, &to, now)
        .await
        .map_err(ApiError::Premium)?;
    Ok(StatusCode::NO_CONTENT)
}
