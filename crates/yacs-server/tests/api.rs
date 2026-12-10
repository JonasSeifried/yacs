use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use clap::Parser;
use http_body_util::BodyExt;
use tempfile::TempDir;
use tower::ServiceExt;
use yacs_core::api::RendezvousOpened;
use yacs_core::api::{
    AccountsConfig, ChannelEvent, ChunkedConfig, ClipMeta, CreateDrop, DropCreated, DropInfo,
    DropKind, DropLimits, DropStatus, ErrorBody, HEADER_CHUNKED, HEADER_CLIP_ID, HEADER_SIZE, Plan,
    RelayStats, ServerConfig, SpaceCount, SpaceLimits, UploadCreated, UploadStatus,
};
use yacs_core::{
    CHUNK_TAG_LEN, ChannelId, ChannelKey, Clip, ClipItem, Code, CodeInviter, CodeJoiner, Envelope,
    Invite, InviteSecret, MAX_CHUNK_SIZE, MAX_SEALED_INVITE, MIN_CHUNK_SIZE, Pairing, Payload,
};
use yacs_server::{
    Accounts, AppState, Clients, Config, Drops, Events, Invites, ManualClock, Rendezvous, Stats,
    Store, router,
};

const START_MS: u64 = 1_758_600_000_000;
const MINUTE: Duration = Duration::from_secs(60);

struct TestApp {
    router: Router,
    clock: Arc<ManualClock>,
    store: Arc<Store>,
    events: Arc<Events>,
    accounts: Arc<Accounts>,
    drops: Arc<Drops>,
    dir: TempDir,
    /// Links' write tokens by channel, sent with every request to them
    /// that has no `authorization` of its own.
    write_tokens: Mutex<HashMap<String, String>>,
}

struct Res {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: Vec<u8>,
}

impl Res {
    fn json<T: serde::de::DeserializeOwned>(&self) -> T {
        serde_json::from_slice(&self.body).unwrap()
    }
}

async fn app(args: &[&str]) -> TestApp {
    app_in(TempDir::new().unwrap(), args).await
}

/// A relay on `dir`, as if restarted there.
async fn app_in(dir: TempDir, args: &[&str]) -> TestApp {
    let data_dir = dir.path().to_str().unwrap().to_owned();
    let argv = ["yacs-server", "--data-dir", &data_dir];
    let config = Config::try_parse_from(argv.iter().chain(args))
        .unwrap()
        .validate()
        .unwrap();
    let store = Arc::new(
        Store::open(
            &config.data_dir,
            config.max_clips_per_channel,
            config.max_disk.as_u64(),
        )
        .await
        .unwrap(),
    );
    let clock = Arc::new(ManualClock::new(START_MS));
    let events = Arc::new(Events::default());
    let accounts = Arc::new(Accounts::open(&config.data_dir).await.unwrap());
    let drops = Arc::new(Drops::open(&config.data_dir).await.unwrap());
    let clients = Arc::new(Clients::new(config.public, config.requests_per_minute));
    let invites = Arc::new(Invites::new(config.public));
    let router = router(AppState {
        store: store.clone(),
        config: Arc::new(config),
        clock: clock.clone(),
        events: events.clone(),
        invites,
        rendezvous: Arc::new(Rendezvous::default()),
        accounts: accounts.clone(),
        clients,
        stats: Arc::new(Stats::open(data_dir.as_ref(), START_MS).await.unwrap()),
        drops: drops.clone(),
    });
    TestApp {
        router,
        clock,
        store,
        events,
        accounts,
        drops,
        dir,
        write_tokens: Mutex::default(),
    }
}

impl TestApp {
    async fn call(
        &self,
        method: Method,
        uri: &str,
        headers: &[(&str, &str)],
        body: Vec<u8>,
    ) -> Res {
        let token = uri
            .strip_prefix("/api/v1/channels/")
            .and_then(|rest| rest.split('/').next())
            .and_then(|channel| self.write_tokens.lock().unwrap().get(channel).cloned())
            .filter(|_| !headers.iter().any(|(k, _)| *k == "authorization"));
        let mut req = Request::builder().method(method).uri(uri);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        if let Some(token) = token {
            req = req.header("authorization", format!("Bearer {token}"));
        }
        let res = self
            .router
            .clone()
            .oneshot(req.body(Body::from(body)).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let body = res.into_body().collect().await.unwrap().to_bytes().to_vec();
        Res {
            status,
            headers,
            body,
        }
    }

    async fn get(&self, uri: &str) -> Res {
        self.call(Method::GET, uri, &[], vec![]).await
    }

    /// With `key` as the bearer token.
    async fn get_as(&self, uri: &str, key: &str) -> Res {
        let auth = format!("Bearer {key}");
        self.call(Method::GET, uri, &[("authorization", &auth)], vec![])
            .await
    }

    async fn post(&self, uri: &str, body: Vec<u8>) -> Res {
        self.call(Method::POST, uri, &[], body).await
    }

    async fn delete(&self, uri: &str) -> Res {
        self.call(Method::DELETE, uri, &[], vec![]).await
    }

    async fn put(&self, uri: &str, body: Vec<u8>) -> Res {
        self.call(Method::PUT, uri, &[], body).await
    }

    /// Starts an upload of `length` sealed bytes in chunks of [`CHUNK`].
    async fn start_upload(&self, channel: &str, length: u64) -> String {
        let res = self
            .post(&upload_uri(channel, length, CHUNK), envelope("header"))
            .await;
        assert_eq!(
            res.status,
            StatusCode::CREATED,
            "{}",
            String::from_utf8_lossy(&res.body)
        );
        res.json::<UploadCreated>().id
    }

    /// Uploads every chunk of `data` and completes it.
    async fn upload(&self, channel: &str, data: &[u8]) -> ClipMeta {
        let id = self.start_upload(channel, data.len() as u64).await;
        for (i, chunk) in data.chunks(CHUNK as usize).enumerate() {
            let res = self.put(&chunk_uri(channel, &id, i), chunk.to_vec()).await;
            assert_eq!(res.status, StatusCode::NO_CONTENT);
        }
        let res = self
            .post(&format!("{}/complete", uploads(channel, &id)), vec![])
            .await;
        assert_eq!(res.status, StatusCode::CREATED);
        res.json()
    }

    async fn create(&self, channel: &str, ttl: Option<&str>) -> ClipMeta {
        let uri = match ttl {
            Some(ttl) => format!("{}?ttl={ttl}", clips(channel)),
            None => clips(channel),
        };
        let res = self.post(&uri, envelope("hi")).await;
        assert_eq!(
            res.status,
            StatusCode::CREATED,
            "{}",
            String::from_utf8_lossy(&res.body)
        );
        res.json()
    }

    async fn list(&self, channel: &str) -> Vec<ClipMeta> {
        let res = self.get(&clips(channel)).await;
        assert_eq!(res.status, StatusCode::OK);
        res.json()
    }

    /// Opens a channel's event stream; the relay is subscribed once this returns.
    async fn listen(&self, channel: &str, headers: &[(&str, &str)]) -> Listener {
        let mut req = Request::get(format!("/api/v1/channels/{channel}/events"));
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let res = self
            .router
            .clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap();
        Listener {
            status: res.status(),
            headers: res.headers().clone(),
            body: res.into_body(),
            buf: String::new(),
        }
    }

    fn clock_now(&self) -> u64 {
        yacs_server::Clock::now_ms(&*self.clock)
    }

    fn files(&self) -> usize {
        walk(self.dir.path())
    }
}

struct Listener {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: Body,
    buf: String,
}

impl Listener {
    /// The next event, skipping keep-alive comments. `None` once the stream ended.
    async fn next(&mut self) -> Option<ChannelEvent> {
        loop {
            if let Some(end) = self.buf.find("\n\n") {
                let message: String = self.buf.drain(..end + 2).collect();
                let data: String = message
                    .lines()
                    .filter_map(|l| l.strip_prefix("data: "))
                    .collect();
                if data.is_empty() {
                    continue;
                }
                return Some(serde_json::from_str(&data).unwrap());
            }
            let frame = tokio::time::timeout(Duration::from_secs(5), self.body.frame())
                .await
                .expect("no event within 5 s")?
                .unwrap();
            if let Ok(data) = frame.into_data() {
                self.buf.push_str(std::str::from_utf8(&data).unwrap());
            }
        }
    }
}

fn walk(dir: &std::path::Path) -> usize {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .map(|p| if p.is_dir() { walk(&p) } else { 1 })
        .sum()
}

fn channel(n: u8) -> String {
    ChannelId::from_bytes([n; 32]).to_string()
}

fn clips(channel: &str) -> String {
    format!("/api/v1/channels/{channel}/clips")
}

/// Sealed bytes per chunk, the smallest the relay takes.
const CHUNK: u64 = MIN_CHUNK_SIZE as u64 + CHUNK_TAG_LEN as u64;

fn upload_uri(channel: &str, length: u64, chunk_size: u64) -> String {
    format!("/api/v1/channels/{channel}/uploads?length={length}&chunk_size={chunk_size}")
}

fn uploads(channel: &str, id: &str) -> String {
    format!("/api/v1/channels/{channel}/uploads/{id}")
}

fn chunk_uri(channel: &str, id: &str, index: usize) -> String {
    format!("{}/chunks/{index}", uploads(channel, id))
}

/// The relay never decrypts chunks, so any bytes do.
fn sealed(len: u64) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

fn envelope(text: &str) -> Vec<u8> {
    let pairing = Pairing {
        channel_id: ChannelId::from_bytes([1; 32]),
        key: ChannelKey::from_bytes([2; 32]),
    };
    let payload = Payload::Clip(Clip {
        created_at_ms: 0,
        device_name: "test".into(),
        items: vec![ClipItem::Text(text.into())],
    });
    Envelope::seal(&pairing, &payload).unwrap().to_bytes()
}

#[tokio::test]
async fn reports_config() {
    let app = app(&["--max-ttl", "7d"]).await;
    let config: ServerConfig = app.get("/api/v1/config").await.json();
    assert_eq!(
        config,
        ServerConfig {
            default_ttl_secs: 15 * 60,
            max_ttl_secs: 7 * 24 * 3600,
            max_size_bytes: 20_000_000,
            max_clips: 50,
            version: Some(env!("CARGO_PKG_VERSION").into()),
            chunked: Some(ChunkedConfig {
                max_chunk_bytes: u64::from(MAX_CHUNK_SIZE),
            }),
            accounts: Some(AccountsConfig {
                public: false,
                premium: false
            }),
            legal: false,
            abuse: false,
        }
    );
}

#[tokio::test]
async fn links_the_legal_pages() {
    let plain = app(&[]).await;
    assert_eq!(plain.get("/privacy").await.status, StatusCode::NOT_FOUND);
    let app = app(&[
        "--privacy-url",
        "https://example.com/privacy",
        "--imprint-url",
        "https://example.com/imprint",
        "--abuse-url",
        "https://example.com/abuse",
    ])
    .await;
    let config: ServerConfig = app.get("/api/v1/config").await.json();
    assert!(config.legal);
    assert!(config.abuse);
    for (page, url) in [
        ("/privacy", "https://example.com/privacy"),
        ("/imprint", "https://example.com/imprint"),
        ("/abuse", "https://example.com/abuse"),
    ] {
        let res = app.get(page).await;
        assert_eq!(res.status, StatusCode::SEE_OTHER);
        assert_eq!(res.headers[header::LOCATION], url);
    }
}

#[tokio::test]
async fn ttl_defaults_and_clamps() {
    let app = app(&[]).await;
    let ch = channel(1);

    let default = app.create(&ch, None).await;
    assert_eq!(default.created_at_ms, START_MS);
    assert_eq!(default.expires_at_ms, START_MS + 15 * 60_000);

    let hour = app.create(&ch, Some("3600")).await;
    assert_eq!(hour.expires_at_ms, START_MS + 3_600_000);

    let clamped = app.create(&ch, Some("99999999")).await;
    assert_eq!(clamped.expires_at_ms, START_MS + 24 * 3_600_000);

    let zero = app
        .post(&format!("{}?ttl=0", clips(&ch)), envelope("x"))
        .await;
    assert_eq!(zero.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn lists_newest_first_and_hides_expired() {
    let app = app(&[]).await;
    let ch = channel(1);
    let long = app.create(&ch, Some("3600")).await;
    app.clock.advance(Duration::from_millis(1));
    let short = app.create(&ch, Some("60")).await;
    app.clock.advance(Duration::from_millis(1));
    let newest = app.create(&ch, Some("600")).await;

    assert_eq!(
        app.list(&ch).await,
        vec![newest.clone(), short, long.clone()]
    );

    app.clock.advance(2 * MINUTE);
    assert_eq!(app.list(&ch).await, vec![newest, long]);
}

#[tokio::test]
async fn latest_supports_etag() {
    let app = app(&[]).await;
    let ch = channel(1);
    let latest_uri = format!("{}/latest", clips(&ch));
    assert_eq!(app.get(&latest_uri).await.status, StatusCode::NOT_FOUND);

    app.create(&ch, None).await;
    app.clock.advance(Duration::from_millis(1));
    let body = envelope("second");
    let second: ClipMeta = app.post(&clips(&ch), body.clone()).await.json();

    let res = app.get(&latest_uri).await;
    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(res.body, body);
    assert_eq!(res.headers[HEADER_CLIP_ID], second.id.as_str());
    let etag = res.headers[header::ETAG].to_str().unwrap().to_owned();

    let cached = app
        .call(
            Method::GET,
            &latest_uri,
            &[("if-none-match", &etag)],
            vec![],
        )
        .await;
    assert_eq!(cached.status, StatusCode::NOT_MODIFIED);
    assert!(cached.body.is_empty());

    app.clock.advance(Duration::from_millis(1));
    app.create(&ch, None).await;
    let changed = app
        .call(
            Method::GET,
            &latest_uri,
            &[("if-none-match", &etag)],
            vec![],
        )
        .await;
    assert_eq!(changed.status, StatusCode::OK);
}

#[tokio::test]
async fn get_and_delete_by_id() {
    let app = app(&[]).await;
    let ch = channel(1);
    let body = envelope("hello");
    let meta: ClipMeta = app.post(&clips(&ch), body.clone()).await.json();
    let uri = format!("{}/{}", clips(&ch), meta.id);

    let res = app.get(&uri).await;
    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(res.body, body);
    assert_eq!(
        res.headers[header::CACHE_CONTROL],
        "private, max-age=900, immutable"
    );

    assert_eq!(app.delete(&uri).await.status, StatusCode::NO_CONTENT);
    assert_eq!(app.get(&uri).await.status, StatusCode::NOT_FOUND);
    assert_eq!(app.delete(&uri).await.status, StatusCode::NOT_FOUND);
    assert_eq!(app.store.used_bytes(), 0);
}

#[tokio::test]
async fn expired_clip_is_not_served() {
    let app = app(&[]).await;
    let ch = channel(1);
    let meta = app.create(&ch, Some("60")).await;
    app.clock.advance(MINUTE);
    let uri = format!("{}/{}", clips(&ch), meta.id);
    assert_eq!(app.get(&uri).await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        app.get(&format!("{}/latest", clips(&ch))).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn clear_removes_history() {
    let app = app(&[]).await;
    let ch = channel(1);
    app.create(&ch, None).await;
    app.create(&ch, None).await;
    assert_eq!(app.delete(&clips(&ch)).await.status, StatusCode::NO_CONTENT);
    assert!(app.list(&ch).await.is_empty());
    assert_eq!(app.files(), 0);
}

#[tokio::test]
async fn evicts_oldest_beyond_history_limit() {
    let app = app(&["--max-clips-per-channel", "3"]).await;
    let ch = channel(1);
    let mut ids = Vec::new();
    for _ in 0..5 {
        ids.push(app.create(&ch, None).await.id);
        app.clock.advance(Duration::from_millis(1));
    }
    let listed: Vec<_> = app.list(&ch).await.into_iter().map(|m| m.id).collect();
    assert_eq!(listed, vec![ids[4].clone(), ids[3].clone(), ids[2].clone()]);
    assert_eq!(app.files(), 3);
}

#[tokio::test]
async fn expired_clips_dont_hold_history_slots() {
    let app = app(&["--max-clips-per-channel", "2"]).await;
    let ch = channel(1);
    let long = app.create(&ch, Some("3600")).await;
    app.clock.advance(Duration::from_millis(1));
    app.create(&ch, Some("60")).await;
    app.clock.advance(2 * MINUTE);
    let newest = app.create(&ch, None).await;
    assert_eq!(app.list(&ch).await, vec![newest, long]);
}

#[tokio::test]
async fn reaper_deletes_expired_files() {
    let app = app(&[]).await;
    app.create(&channel(1), Some("60")).await;
    app.create(&channel(2), Some("3600")).await;
    assert_eq!(app.files(), 2);

    app.clock.advance(2 * MINUTE);
    assert_eq!(
        app.store.reap(START_MS + 2 * 60_000).await.unwrap().clips,
        1
    );
    assert_eq!(app.files(), 1);
    // The emptied channel dir is gone too; only channel 2 and the tmp dir remain.
    assert_eq!(std::fs::read_dir(app.dir.path()).unwrap().count(), 2);
}

#[tokio::test]
async fn channels_are_isolated() {
    let app = app(&[]).await;
    app.create(&channel(1), None).await;
    assert!(app.list(&channel(2)).await.is_empty());
}

#[tokio::test]
async fn rejects_bad_input() {
    let app = app(&["--max-size", "1KB"]).await;
    let ch = channel(1);

    assert_eq!(
        app.get(&clips("not-a-channel")).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        app.get(&format!("{}/nope", clips(&ch))).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        app.post(&clips(&ch), b"plaintext".to_vec()).await.status,
        StatusCode::BAD_REQUEST
    );

    let too_big = app.post(&clips(&ch), envelope(&"x".repeat(2000))).await;
    assert_eq!(too_big.status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn refuses_uploads_when_disk_quota_is_full() {
    // Each "hi" envelope is 54 bytes, so exactly two fit.
    let app = app(&["--max-size", "100B", "--max-disk", "120B"]).await;
    let ch = channel(1);
    app.create(&ch, None).await;
    app.create(&ch, None).await;
    let full = app.post(&clips(&ch), envelope("hi")).await;
    assert_eq!(full.status, StatusCode::INSUFFICIENT_STORAGE);

    app.delete(&clips(&ch)).await;
    app.create(&ch, None).await;
}

#[tokio::test]
async fn access_token_guards_the_api_only() {
    let app = app(&["--access-token", "s3cret"]).await;
    let uri = "/api/v1/config";
    // Joining devices have no key, but a wrong one is refused.
    assert_eq!(app.get(uri).await.status, StatusCode::OK);
    assert_eq!(
        app.get_as(uri, "nope").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(app.get_as(uri, "s3cret").await.status, StatusCode::OK);
    assert_eq!(
        app.get(&clips(&channel(1))).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(app.get("/healthz").await.status, StatusCode::OK);
}

#[tokio::test]
async fn survives_restart() {
    let app = app(&[]).await;
    let ch = channel(1);
    let meta = app.create(&ch, None).await;
    // A crashed upload left behind in the tmp dir.
    std::fs::write(app.dir.path().join(".tmp/crashed.tmp"), b"junk").unwrap();

    let reopened = Store::open(app.dir.path(), 50, 1 << 30).await.unwrap();
    assert_eq!(reopened.used_bytes(), meta.size);
    let id: ChannelId = ch.parse().unwrap();
    assert_eq!(reopened.list(&id, START_MS).await.unwrap(), vec![meta]);
    assert_eq!(
        std::fs::read_dir(app.dir.path().join(".tmp"))
            .unwrap()
            .count(),
        0
    );
}

#[tokio::test]
async fn serves_the_web_app_without_a_token() {
    let app = app(&["--access-token", "s3cret"]).await;
    let res = app.get("/").await;
    let built = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../ui/dist/web/index.html")
        .exists();
    // CI's Rust job doesn't build the UI; then the page explains what's missing.
    if !built {
        assert_eq!(res.status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(String::from_utf8_lossy(&res.body).contains("build:web"));
    } else {
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.headers[header::CONTENT_TYPE], "text/html");
        assert_eq!(res.headers[header::CACHE_CONTROL], "no-cache");
        let csp = res.headers[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap();
        assert!(
            csp.contains("script-src 'self' 'wasm-unsafe-eval'"),
            "{csp}"
        );
        assert!(csp.contains("frame-ancestors 'none'"), "{csp}");
        assert_eq!(res.headers[header::REFERRER_POLICY], "no-referrer");
    }

    assert_eq!(
        app.get("/assets/missing.js").await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.get("/../Cargo.toml").await.status,
        StatusCode::NOT_FOUND
    );
    let share = app.post("/share", vec![]).await;
    assert_eq!(share.status, StatusCode::SEE_OTHER);
    assert_eq!(share.headers[header::LOCATION], "/");

    // Spaces still want the key.
    assert_eq!(
        app.get(&clips(&channel(1))).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn streams_changes_to_listeners_of_the_channel() {
    let app = app(&[]).await;
    let (ch, other) = (channel(1), channel(2));
    let mut listener = app.listen(&ch, &[]).await;
    assert_eq!(listener.status, StatusCode::OK);
    assert_eq!(listener.headers[header::CONTENT_TYPE], "text/event-stream");
    assert_eq!(listener.headers["x-accel-buffering"], "no");

    app.create(&other, None).await;
    let clip = app.create(&ch, None).await;
    assert_eq!(
        listener.next().await,
        Some(ChannelEvent::Added { clip: clip.clone() })
    );

    app.delete(&format!("{}/{}", clips(&ch), clip.id)).await;
    assert_eq!(
        listener.next().await,
        Some(ChannelEvent::Deleted { id: clip.id })
    );

    app.delete(&clips(&ch)).await;
    assert_eq!(listener.next().await, Some(ChannelEvent::Cleared));
}

#[tokio::test]
async fn event_streams_need_the_token_and_end_on_shutdown() {
    let app = app(&["--access-token", "s3cret"]).await;
    let ch = channel(1);
    assert_eq!(app.listen(&ch, &[]).await.status, StatusCode::UNAUTHORIZED);

    let mut listener = app.listen(&ch, &[("authorization", "Bearer s3cret")]).await;
    assert_eq!(listener.status, StatusCode::OK);
    app.events.close();
    assert_eq!(listener.next().await, None);
}

/// A client whose answer to `complete` got lost asks again: it gets the same
/// clip, the devices hear of it once, and only for a while.
#[tokio::test]
async fn completing_again_answers_with_the_same_clip() {
    let app = app(&[]).await;
    let ch = channel(1);
    let data = sealed(CHUNK + 100);
    let mut listener = app.listen(&ch, &[]).await;
    let id = app.start_upload(&ch, data.len() as u64).await;
    for (i, chunk) in data.chunks(CHUNK as usize).enumerate() {
        let res = app.put(&chunk_uri(&ch, &id, i), chunk.to_vec()).await;
        assert_eq!(res.status, StatusCode::NO_CONTENT);
    }
    let complete = format!("{}/complete", uploads(&ch, &id));
    let first = app.post(&complete, vec![]).await;
    assert_eq!(first.status, StatusCode::CREATED);
    let meta: ClipMeta = first.json();

    let again = app.post(&complete, vec![]).await;
    assert_eq!(again.status, StatusCode::OK);
    assert_eq!(again.json::<ClipMeta>(), meta);
    assert_eq!(app.list(&ch).await, std::slice::from_ref(&meta));
    // Not for another space.
    let other = format!("{}/complete", uploads(&channel(2), &id));
    assert_eq!(app.post(&other, vec![]).await.status, StatusCode::NOT_FOUND);

    // Heard of once: the next event is the delete.
    assert_eq!(
        listener.next().await,
        Some(ChannelEvent::Added { clip: meta.clone() })
    );
    app.delete(&format!("{}/{}", clips(&ch), meta.id)).await;
    assert_eq!(
        listener.next().await,
        Some(ChannelEvent::Deleted {
            id: meta.id.clone()
        })
    );

    app.clock.advance(10 * MINUTE);
    assert_eq!(
        app.post(&complete, vec![]).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn chunked_upload_round_trip() {
    let app = app(&[]).await;
    let ch = channel(1);
    let data = sealed(2 * CHUNK + 100);
    let parts: Vec<&[u8]> = data.chunks(CHUNK as usize).collect();
    let mut listener = app.listen(&ch, &[]).await;

    let id = app.start_upload(&ch, data.len() as u64).await;
    // Any order, and repeating a chunk is fine.
    for i in [2, 0, 0] {
        let res = app.put(&chunk_uri(&ch, &id, i), parts[i].to_vec()).await;
        assert_eq!(res.status, StatusCode::NO_CONTENT);
    }
    let status: UploadStatus = app.get(&uploads(&ch, &id)).await.json();
    assert_eq!(status.received, [0, 2]);
    let complete = format!("{}/complete", uploads(&ch, &id));
    assert_eq!(
        app.post(&complete, vec![]).await.status,
        StatusCode::CONFLICT
    );
    // Not listed until it's complete.
    assert!(app.list(&ch).await.is_empty());

    app.put(&chunk_uri(&ch, &id, 1), parts[1].to_vec()).await;
    app.clock.advance(MINUTE);
    let res = app.post(&complete, vec![]).await;
    assert_eq!(res.status, StatusCode::CREATED);
    let meta: ClipMeta = res.json();
    let header = envelope("header");
    assert!(meta.chunked);
    assert_eq!(meta.size, header.len() as u64 + data.len() as u64);
    assert_eq!(meta.created_at_ms, START_MS + 60_000);
    assert_eq!(meta.expires_at_ms, START_MS + 60_000 + 15 * 60_000);
    assert_eq!(app.list(&ch).await, std::slice::from_ref(&meta));
    assert_eq!(
        listener.next().await,
        Some(ChannelEvent::Added { clip: meta.clone() })
    );
    assert_eq!(app.store.used_bytes(), meta.size);
    // The upload is gone.
    assert_eq!(
        app.get(&uploads(&ch, &id)).await.status,
        StatusCode::NOT_FOUND
    );

    let clip = format!("{}/{}", clips(&ch), meta.id);
    let res = app.get(&clip).await;
    assert_eq!(res.body.len(), header.len());
    assert_eq!(res.headers[HEADER_SIZE], meta.size.to_string().as_str());
    assert_eq!(res.headers[HEADER_CHUNKED], "1");
    for (i, part) in parts.iter().enumerate() {
        let res = app.get(&format!("{clip}/chunks/{i}")).await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.body, *part);
        assert_eq!(
            res.headers[header::CACHE_CONTROL],
            "private, max-age=900, immutable"
        );
    }
    assert_eq!(
        app.get(&format!("{clip}/chunks/3")).await.status,
        StatusCode::NOT_FOUND
    );
    // A clip without chunks has none to give.
    let plain = app.create(&ch, None).await;
    let res = app.get(&format!("{}/{}", clips(&ch), plain.id)).await;
    assert_eq!(res.headers[HEADER_CHUNKED], "0");
    let res = app
        .get(&format!("{}/{}/chunks/0", clips(&ch), plain.id))
        .await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);

    assert_eq!(app.delete(&clip).await.status, StatusCode::NO_CONTENT);
    assert_eq!(app.store.used_bytes(), plain.size);
    assert_eq!(app.files(), 1);
}

#[tokio::test]
async fn rejects_bad_uploads_and_chunks() {
    let app = app(&[]).await;
    let ch = channel(1);
    for (length, chunk_size) in [
        (CHUNK, CHUNK - 1),
        (CHUNK, u64::from(MAX_CHUNK_SIZE) + 17),
        (15, CHUNK),
        // The last chunk would be just a tag.
        (CHUNK + 16, CHUNK),
    ] {
        let res = app
            .post(&upload_uri(&ch, length, chunk_size), envelope("h"))
            .await;
        assert_eq!(res.status, StatusCode::BAD_REQUEST, "{length} {chunk_size}");
    }
    let res = app
        .post(&upload_uri(&ch, CHUNK, CHUNK), b"junk".to_vec())
        .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);

    let id = app.start_upload(&ch, CHUNK + 20).await;
    let put = |i: usize, len: u64| {
        let (app, uri) = (&app, chunk_uri(&ch, &id, i));
        async move { app.put(&uri, sealed(len)).await }
    };
    assert_eq!(put(2, 20).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        put(0, CHUNK + 1).await.status,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert_eq!(put(0, CHUNK - 1).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(put(1, 21).await.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(put(1, 20).await.status, StatusCode::NO_CONTENT);
    // Nothing half-written is left behind.
    assert_eq!(app.files(), 2);

    let other = channel(2);
    let res = app.put(&chunk_uri(&other, &id, 0), sealed(CHUNK)).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
    assert_eq!(
        app.get(&uploads(&other, &id)).await.status,
        StatusCode::NOT_FOUND
    );
    let res = app
        .post(&format!("{}/complete", uploads(&other, &id)), vec![])
        .await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
    assert_eq!(
        app.delete(&uploads(&other, &id)).await.status,
        StatusCode::NOT_FOUND
    );
    let unknown = ulid_like();
    let res = app.put(&chunk_uri(&ch, &unknown, 0), sealed(CHUNK)).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);

    assert_eq!(
        app.delete(&uploads(&ch, &id)).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(put(0, CHUNK).await.status, StatusCode::NOT_FOUND);
    assert_eq!(app.store.used_bytes(), 0);
    assert_eq!(app.files(), 0);
}

fn ulid_like() -> String {
    "01K5ZZZZZZZZZZZZZZZZZZZZZZ".into()
}

#[tokio::test]
async fn uploads_reserve_the_quota_up_front() {
    // One upload of four chunks fits, and nothing else.
    let length = 4 * CHUNK;
    let disk = format!("{}B", length + 100);
    let app = app(&["--max-size", "100B", "--max-disk", &disk]).await;
    let ch = channel(1);
    let id = app.start_upload(&ch, length).await;
    let header = envelope("header").len() as u64;
    assert_eq!(app.store.used_bytes(), length + header);

    let res = app
        .post(&upload_uri(&ch, length, CHUNK), envelope("h"))
        .await;
    assert_eq!(res.status, StatusCode::INSUFFICIENT_STORAGE);
    let res = app.post(&clips(&ch), envelope("hi")).await;
    assert_eq!(res.status, StatusCode::INSUFFICIENT_STORAGE);

    app.delete(&uploads(&ch, &id)).await;
    assert_eq!(app.store.used_bytes(), 0);
    app.create(&ch, None).await;
}

#[tokio::test]
async fn limits_open_uploads_per_channel() {
    let app = app(&[]).await;
    let ch = channel(1);
    let mut ids = Vec::new();
    for _ in 0..yacs_server::store::MAX_OPEN_UPLOADS {
        ids.push(app.start_upload(&ch, CHUNK).await);
    }
    let res = app
        .post(&upload_uri(&ch, CHUNK, CHUNK), envelope("h"))
        .await;
    assert_eq!(res.status, StatusCode::TOO_MANY_REQUESTS);
    // Other channels have their own.
    app.start_upload(&channel(2), CHUNK).await;
    // A finished upload makes room.
    app.put(&chunk_uri(&ch, &ids[0], 0), sealed(CHUNK)).await;
    app.post(&format!("{}/complete", uploads(&ch, &ids[0])), vec![])
        .await;
    app.start_upload(&ch, CHUNK).await;
}

#[tokio::test]
async fn reaper_drops_idle_uploads_and_expired_chunked_clips() {
    let app = app(&[]).await;
    let ch = channel(1);
    let clip = app.upload(&ch, &sealed(CHUNK + 50)).await;
    let idle = app.start_upload(&ch, 2 * CHUNK).await;
    app.put(&chunk_uri(&ch, &idle, 0), sealed(CHUNK)).await;
    let busy = app.start_upload(&ch, 2 * CHUNK).await;
    let files = app.files();

    let hour = 60 * MINUTE;
    app.clock.advance(23 * hour);
    app.put(&chunk_uri(&ch, &busy, 0), sealed(CHUNK)).await;
    app.clock.advance(hour);
    let now = START_MS + 24 * 3_600_000;
    // The clip expired after 15 minutes; `idle` got nothing for a day.
    assert_eq!(app.store.reap(now).await.unwrap().clips, 1);
    assert_eq!(
        app.get(&uploads(&ch, &idle)).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(app.get(&uploads(&ch, &busy)).await.status, StatusCode::OK);
    // Left: `busy`'s header and first chunk.
    assert_eq!(app.files(), files - (clip_files(&clip) + 2) + 1);
    let header = envelope("header").len() as u64;
    assert_eq!(app.store.used_bytes(), header + 2 * CHUNK);
}

/// Header plus chunks.
fn clip_files(meta: &ClipMeta) -> usize {
    1 + (meta.size - envelope("header").len() as u64).div_ceil(CHUNK) as usize
}

#[tokio::test]
async fn eviction_removes_chunked_clips_whole() {
    let app = app(&["--max-clips-per-channel", "1"]).await;
    let ch = channel(1);
    app.upload(&ch, &sealed(3 * CHUNK)).await;
    assert_eq!(app.files(), 4);
    app.clock.advance(Duration::from_millis(1));
    let newest = app.create(&ch, None).await;
    assert_eq!(app.list(&ch).await, std::slice::from_ref(&newest));
    assert_eq!(app.files(), 1);
    assert_eq!(app.store.used_bytes(), newest.size);
}

#[tokio::test]
async fn restart_keeps_chunked_clips_and_drops_uploads() {
    let app = app(&[]).await;
    let ch = channel(1);
    let meta = app.upload(&ch, &sealed(CHUNK + 1000)).await;
    app.start_upload(&ch, CHUNK).await;

    let reopened = Store::open(app.dir.path(), 50, 1 << 30).await.unwrap();
    assert_eq!(reopened.used_bytes(), meta.size);
    let id: ChannelId = ch.parse().unwrap();
    assert_eq!(reopened.list(&id, START_MS).await.unwrap(), vec![meta]);
    assert_eq!(app.files(), 3);
}

fn invite_uri(channel: &str, secret: &InviteSecret) -> String {
    format!("/api/v1/channels/{channel}/invites/{}", secret.slot())
}

fn taken_uri(secret: &InviteSecret) -> String {
    format!("/api/v1/invites/{}", secret.slot())
}

fn sealed_invite(secret: &InviteSecret) -> Vec<u8> {
    let pairing = Pairing::from_root(&[1; 32]);
    secret
        .seal(&Invite::new("Home", "MacBook", None, &pairing))
        .unwrap()
}

#[tokio::test]
async fn an_invite_is_taken_once_and_its_space_hears_of_it() {
    let app = app(&[]).await;
    let ch = channel(1);
    let secret = InviteSecret::generate().unwrap();
    let mut listener = app.listen(&ch, &[]).await;
    let sealed = sealed_invite(&secret);
    let put = app.put(&invite_uri(&ch, &secret), sealed.clone()).await;
    assert_eq!(put.status, StatusCode::CREATED);
    let again = app.put(&invite_uri(&ch, &secret), sealed.clone()).await;
    assert_eq!(again.status, StatusCode::CONFLICT);

    let taken = app.get(&taken_uri(&secret)).await;
    assert_eq!(taken.status, StatusCode::OK);
    assert_eq!(taken.headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(taken.body, sealed);
    assert_eq!(
        secret.open(&taken.body).unwrap().pairing(),
        Pairing::from_root(&[1; 32])
    );
    assert_eq!(
        listener.next().await,
        Some(ChannelEvent::InviteUsed {
            slot: secret.slot().to_string()
        })
    );
    assert_eq!(
        app.get(&taken_uri(&secret)).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn invites_expire_and_can_be_revoked() {
    let app = app(&[]).await;
    let ch = channel(1);
    let (a, b) = (
        InviteSecret::generate().unwrap(),
        InviteSecret::generate().unwrap(),
    );
    let uri = format!("{}?ttl=172800", invite_uri(&ch, &a));
    assert_eq!(
        app.put(&uri, sealed_invite(&a)).await.status,
        StatusCode::CREATED
    );
    // Clamped to a day.
    app.clock.advance(Duration::from_secs(24 * 60 * 60));
    assert_eq!(app.get(&taken_uri(&a)).await.status, StatusCode::NOT_FOUND);

    app.put(&invite_uri(&ch, &b), sealed_invite(&b)).await;
    let other_space = invite_uri(&channel(2), &b);
    assert_eq!(app.delete(&other_space).await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        app.delete(&invite_uri(&ch, &b)).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(app.get(&taken_uri(&b)).await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn rejects_bad_invites() {
    let app = app(&[]).await;
    let ch = channel(1);
    let secret = InviteSecret::generate().unwrap();
    let uri = invite_uri(&ch, &secret);
    let too_big = app.put(&uri, vec![1; MAX_SEALED_INVITE + 1]).await;
    assert_eq!(too_big.status, StatusCode::PAYLOAD_TOO_LARGE);
    for (uri, body) in [
        (uri.clone(), vec![]),
        (format!("{uri}?ttl=0"), vec![1]),
        (format!("/api/v1/channels/{ch}/invites/nope"), vec![1]),
    ] {
        assert_eq!(
            app.put(&uri, body).await.status,
            StatusCode::BAD_REQUEST,
            "{uri}"
        );
    }
    assert_eq!(
        app.get("/api/v1/invites/nope").await.status,
        StatusCode::BAD_REQUEST
    );
    for _ in 0..20 {
        let secret = InviteSecret::generate().unwrap();
        app.put(&invite_uri(&ch, &secret), vec![1]).await;
    }
    let res = app.put(&uri, vec![1]).await;
    assert_eq!(res.status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn inviting_needs_the_token_taking_an_invite_doesnt() {
    let app = app(&["--access-token", "s3cret"]).await;
    let ch = channel(1);
    let secret = InviteSecret::generate().unwrap();
    let uri = invite_uri(&ch, &secret);
    assert_eq!(
        app.put(&uri, sealed_invite(&secret)).await.status,
        StatusCode::UNAUTHORIZED
    );
    let auth = [("authorization", "Bearer s3cret")];
    let put = app
        .call(Method::PUT, &uri, &auth, sealed_invite(&secret))
        .await;
    assert_eq!(put.status, StatusCode::CREATED);
    // The key registered the space, so its members need none from now on.
    assert_eq!(app.delete(&uri).await.status, StatusCode::NO_CONTENT);
    assert_eq!(
        app.get(&taken_uri(&secret)).await.status,
        StatusCode::NOT_FOUND
    );
}

fn rendezvous(channel: &str) -> String {
    format!("/api/v1/channels/{channel}/rendezvous")
}

#[tokio::test]
async fn a_code_exchange_through_the_relay() {
    let app = app(&["--access-token", "s3cret"]).await;
    let ch = channel(1);
    let auth = [("authorization", "Bearer s3cret")];
    let invite = Invite::new(
        "Home",
        "MacBook",
        Some("s3cret"),
        &Pairing::from_root(&[1; 32]),
    );

    // The inviter opens a rendezvous with its first message.
    let (inviter, message) = CodeInviter::start().unwrap();
    assert_eq!(
        app.post(&rendezvous(&ch), message.clone()).await.status,
        StatusCode::UNAUTHORIZED
    );
    let opened = app
        .call(Method::POST, &rendezvous(&ch), &auth, message)
        .await;
    assert_eq!(opened.status, StatusCode::CREATED);
    let nameplate = opened.json::<RendezvousOpened>().nameplate;
    // Random, and short while there's room.
    assert!((1..1000).contains(&nameplate), "{nameplate}");
    // What the inviter shows, typed on the other device.
    let code: Code = inviter.code(nameplate).to_string().parse().unwrap();

    // The joiner, without a token.
    let a0 = app
        .get(&format!("/api/v1/rendezvous/{nameplate}/a/0"))
        .await;
    assert_eq!(a0.status, StatusCode::OK);
    let (answer, joiner_key) = CodeJoiner::start(&code)
        .answer(&a0.body, "Anna's iPhone")
        .unwrap();
    let b0 = format!("/api/v1/rendezvous/{nameplate}/b/0");
    assert_eq!(
        app.put(&b0, answer.clone()).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(app.put(&b0, answer).await.status, StatusCode::CONFLICT);

    // Only the inviting space reads the answer and writes the invite.
    let other_b0 = format!("{}/{nameplate}/b/0?wait=0", rendezvous(&channel(9)));
    let other = app.call(Method::GET, &other_b0, &auth, vec![]).await;
    assert_eq!(other.status, StatusCode::NOT_FOUND);
    let member_b0 = format!("{}/{nameplate}/b/0?wait=0", rendezvous(&ch));
    let got = app.call(Method::GET, &member_b0, &auth, vec![]).await;
    assert_eq!(got.status, StatusCode::OK);
    let (device, inviter_key) = inviter.finish(nameplate, &got.body).unwrap();
    assert_eq!(device, "Anna's iPhone");
    let a1 = format!("{}/{nameplate}/a/1", rendezvous(&ch));
    let sealed = inviter_key.seal_invite(&invite).unwrap();
    let put = app.call(Method::PUT, &a1, &auth, sealed).await;
    assert_eq!(put.status, StatusCode::NO_CONTENT);

    let taken = app
        .get(&format!("/api/v1/rendezvous/{nameplate}/a/1?wait=0"))
        .await;
    assert_eq!(taken.status, StatusCode::OK);
    assert_eq!(joiner_key.open_invite(&taken.body).unwrap(), invite);
    // That was the end of it.
    let gone = app
        .get(&format!("/api/v1/rendezvous/{nameplate}/a/0"))
        .await;
    assert_eq!(gone.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn codes_wait_expire_and_close() {
    let app = app(&[]).await;
    let ch = channel(1);
    let opened = app.post(&rendezvous(&ch), vec![1]).await;
    let nameplate = opened.json::<RendezvousOpened>().nameplate;
    let b0 = format!("{}/{nameplate}/b/0?wait=0", rendezvous(&ch));
    assert_eq!(app.get(&b0).await.status, StatusCode::NO_CONTENT);
    let other = format!("{}/{nameplate}/b/0?wait=0", rendezvous(&channel(2)));
    assert_eq!(app.get(&other).await.status, StatusCode::NOT_FOUND);

    app.clock.advance(Duration::from_secs(10 * 60));
    assert_eq!(app.get(&b0).await.status, StatusCode::NOT_FOUND);

    let opened = app.post(&rendezvous(&ch), vec![1]).await;
    let nameplate = opened.json::<RendezvousOpened>().nameplate;
    let close = format!("{}/{nameplate}", rendezvous(&ch));
    assert_eq!(
        app.delete(&format!("{}/{nameplate}", rendezvous(&channel(2))))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(app.delete(&close).await.status, StatusCode::NO_CONTENT);
    let a0 = format!("/api/v1/rendezvous/{nameplate}/a/0");
    assert_eq!(app.get(&a0).await.status, StatusCode::NOT_FOUND);

    let too_big = app.post(&rendezvous(&ch), vec![1; 4097]).await;
    assert_eq!(too_big.status, StatusCode::PAYLOAD_TOO_LARGE);
    for (uri, body) in [
        (rendezvous(&ch), vec![]),
        (format!("/api/v1/rendezvous/{nameplate}/b/9"), vec![1]),
    ] {
        let res = app
            .call(
                if uri.ends_with("/9") {
                    Method::PUT
                } else {
                    Method::POST
                },
                &uri,
                &[],
                body,
            )
            .await;
        assert_eq!(res.status, StatusCode::BAD_REQUEST, "{uri}");
    }
    app.post(&rendezvous(&ch), vec![1]).await;
    app.post(&rendezvous(&ch), vec![1]).await;
    let third = app.post(&rendezvous(&ch), vec![1]).await;
    assert_eq!(third.status, StatusCode::TOO_MANY_REQUESTS);
}

fn limits_uri(channel: &str) -> String {
    format!("/api/v1/channels/{channel}/limits")
}

/// From `ip`, as a reverse proxy would say.
fn from(ip: &str) -> [(&'static str, &str); 1] {
    [("x-forwarded-for", ip)]
}

#[tokio::test]
async fn the_key_registers_a_space_and_members_need_none() {
    let app = app(&["--access-token", "s3cret"]).await;
    let (ch, other) = (channel(1), channel(2));
    assert_eq!(app.get(&clips(&ch)).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        app.get_as(&clips(&ch), "nope").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        app.get_as(&clips(&ch), "s3cret").await.status,
        StatusCode::OK
    );

    // Joined devices have no key.
    app.create(&ch, None).await;
    assert_eq!(app.list(&ch).await.len(), 1);
    assert_eq!(
        app.get_as(&clips(&ch), "nope").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        app.get(&clips(&other)).await.status,
        StatusCode::UNAUTHORIZED
    );
    let limits: SpaceLimits = app.get(&limits_uri(&ch)).await.json();
    assert_eq!(limits.plan, Plan::Unlimited);
    assert_eq!(limits.max_clip_bytes, None);

    // Registrations outlive a restart.
    let app = app_in(app.dir, &["--access-token", "s3cret"]).await;
    assert_eq!(app.get(&clips(&ch)).await.status, StatusCode::OK);
    assert_eq!(
        app.get(&clips(&other)).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn a_relay_without_a_key_takes_every_space_unlimited() {
    let app = app(&[]).await;
    let limits: SpaceLimits = app.get(&limits_uri(&channel(1))).await.json();
    assert_eq!(
        limits,
        SpaceLimits {
            plan: Plan::Unlimited,
            default_ttl_secs: 15 * 60,
            max_ttl_secs: 24 * 3600,
            max_clip_bytes: None,
            daily_transfer_bytes: None,
            transfer_used_bytes: 0,
            max_clips: 50,
            drops: Some(DropLimits {
                max_bytes: None,
                max_ttl_secs: 24 * 3600,
                max_downloads: 10,
                max_open: 20,
            }),
        }
    );
    // A key is ignored, as before.
    assert_eq!(
        app.get_as(&clips(&channel(1)), "anything").await.status,
        StatusCode::OK
    );
}

/// Links are the owner's by default; free spaces get them only when the
/// relay says so, with tighter limits.
#[tokio::test]
async fn spaces_learn_what_links_they_may_send() {
    let owner_only = app(&["--public", "--access-token", "owner"]).await;
    let ch = channel(1);
    let free: SpaceLimits = owner_only.get(&limits_uri(&ch)).await.json();
    assert_eq!(free.drops, None);
    let owned: SpaceLimits = owner_only
        .get_as(&limits_uri(&channel(2)), "owner")
        .await
        .json();
    assert_eq!(
        owned.drops,
        Some(DropLimits {
            max_bytes: None,
            max_ttl_secs: 24 * 3600,
            max_downloads: 10,
            max_open: 20,
        })
    );

    let all = app(&[
        "--public",
        "--drops",
        "all",
        "--free-drop-max-size",
        "1MB",
        "--free-drop-max-ttl",
        "2h",
        "--drop-max-ttl",
        "7d",
        "--drop-max-downloads",
        "3",
        "--access-token",
        "owner",
    ])
    .await;
    let free: SpaceLimits = all.get(&limits_uri(&ch)).await.json();
    assert_eq!(
        free.drops,
        Some(DropLimits {
            max_bytes: Some(1_000_000),
            // No longer than the free plan's clips.
            max_ttl_secs: 3600,
            max_downloads: 2,
            max_open: 3,
        })
    );
    let owned: SpaceLimits = all.get_as(&limits_uri(&channel(2)), "owner").await.json();
    assert_eq!(owned.drops.unwrap().max_ttl_secs, 7 * 24 * 3600);
    assert_eq!(owned.drops.unwrap().max_downloads, 3);

    let off = app(&["--drops", "off"]).await;
    let limits: SpaceLimits = off.get(&limits_uri(&ch)).await.json();
    assert_eq!(limits.drops, None);
}

#[tokio::test]
async fn a_public_relay_puts_new_spaces_on_the_free_plan() {
    let app = app(&["--public", "--free-max-size", "2KiB"]).await;
    let config: ServerConfig = app.get("/api/v1/config").await.json();
    assert_eq!(
        config.accounts,
        Some(AccountsConfig {
            public: true,
            premium: false
        })
    );

    let ch = channel(1);
    let limits: SpaceLimits = app.get(&limits_uri(&ch)).await.json();
    assert_eq!(
        limits,
        SpaceLimits {
            plan: Plan::Free,
            default_ttl_secs: 15 * 60,
            max_ttl_secs: 3600,
            max_clip_bytes: Some(2048),
            daily_transfer_bytes: Some(500_000_000),
            transfer_used_bytes: 0,
            max_clips: 50,
            drops: None,
        }
    );

    // TTLs are clamped to the plan's.
    let meta = app.create(&ch, Some("86400")).await;
    assert_eq!(meta.expires_at_ms - meta.created_at_ms, 3600 * 1000);

    // So are sizes, of single clips and of chunked ones.
    let big = app.post(&clips(&ch), envelope(&"x".repeat(3000))).await;
    assert_eq!(big.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(
        String::from_utf8_lossy(&big.body).contains("at most 2.0 kB"),
        "{}",
        String::from_utf8_lossy(&big.body)
    );
    let upload = app
        .post(&upload_uri(&ch, 2 * CHUNK, CHUNK), envelope("header"))
        .await;
    assert_eq!(upload.status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn free_spaces_have_a_daily_transfer() {
    let app = app(&["--public", "--free-daily-transfer", "1KB"]).await;
    let ch = channel(1);
    let meta = app.create(&ch, None).await;
    let clip = format!("{}/{}", clips(&ch), meta.id);
    // Uploads and downloads count, until the next one doesn't fit.
    let mut used = meta.size;
    while used + meta.size <= 1000 {
        assert_eq!(app.get(&clip).await.status, StatusCode::OK);
        used += meta.size;
    }
    let limits: SpaceLimits = app.get(&limits_uri(&ch)).await.json();
    assert_eq!(limits.transfer_used_bytes, used);
    assert_eq!(app.get(&clip).await.status, StatusCode::TOO_MANY_REQUESTS);
    let upload = app.post(&clips(&ch), envelope("hi")).await;
    assert_eq!(upload.status, StatusCode::TOO_MANY_REQUESTS);
    // Other spaces have their own.
    app.create(&channel(2), None).await;

    app.clock.advance(Duration::from_secs(24 * 3600));
    let fresh = app.create(&ch, None).await;
    let limits: SpaceLimits = app.get(&limits_uri(&ch)).await.json();
    assert_eq!(limits.transfer_used_bytes, fresh.size);
}

#[tokio::test]
async fn one_address_creates_few_spaces_a_day() {
    let app = app(&["--public", "--new-spaces-per-ip", "2"]).await;
    let get = |ch: String, ip: &'static str| {
        let app = &app;
        async move {
            app.call(Method::GET, &clips(&ch), &from(ip), vec![])
                .await
                .status
        }
    };
    assert_eq!(get(channel(1), "203.0.113.1").await, StatusCode::OK);
    assert_eq!(get(channel(2), "203.0.113.1").await, StatusCode::OK);
    assert_eq!(
        get(channel(3), "203.0.113.1").await,
        StatusCode::TOO_MANY_REQUESTS
    );
    // Spaces it has keep working, and others may still join them.
    assert_eq!(get(channel(1), "203.0.113.1").await, StatusCode::OK);
    assert_eq!(get(channel(2), "198.51.100.1").await, StatusCode::OK);
    assert_eq!(get(channel(3), "198.51.100.1").await, StatusCode::OK);

    app.clock.advance(Duration::from_secs(24 * 3600));
    assert_eq!(get(channel(4), "203.0.113.1").await, StatusCode::OK);
}

#[tokio::test]
async fn a_public_relay_limits_request_rates() {
    // Bursts of one.
    let app = app(&["--public", "--requests-per-minute", "5"]).await;
    let status = |ip: &'static str| {
        let app = &app;
        async move {
            app.call(Method::GET, "/api/v1/config", &from(ip), vec![])
                .await
                .status
        }
    };
    assert_eq!(status("203.0.113.1").await, StatusCode::OK);
    let limited = app
        .call(Method::GET, "/api/v1/config", &from("203.0.113.1"), vec![])
        .await;
    assert_eq!(limited.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(limited.headers[header::RETRY_AFTER], "12");
    assert_eq!(status("203.0.113.2").await, StatusCode::OK);
    app.clock.advance(Duration::from_secs(12));
    assert_eq!(status("203.0.113.1").await, StatusCode::OK);
    // Only the API.
    assert_eq!(app.get("/healthz").await.status, StatusCode::OK);
    assert_eq!(app.get("/healthz").await.status, StatusCode::OK);
}

#[tokio::test]
async fn the_owners_key_lifts_the_free_plan_on_a_public_relay() {
    let app = app(&["--public", "--access-token", "s3cret"]).await;
    let ch = channel(1);
    let limits: SpaceLimits = app.get(&limits_uri(&ch)).await.json();
    assert_eq!(limits.plan, Plan::Free);
    let limits: SpaceLimits = app.get_as(&limits_uri(&ch), "s3cret").await.json();
    assert_eq!(limits.plan, Plan::Unlimited);
    // For every member, from now on.
    let limits: SpaceLimits = app.get(&limits_uri(&ch)).await.json();
    assert_eq!(limits.plan, Plan::Unlimited);
    let meta = app.create(&ch, Some("86400")).await;
    assert_eq!(meta.expires_at_ms - meta.created_at_ms, 86400 * 1000);
}

#[tokio::test]
async fn unused_free_spaces_are_forgotten() {
    let app = app(&["--public", "--access-token", "s3cret"]).await;
    let (free, owned) = (channel(1), channel(2));
    app.get(&clips(&free)).await;
    app.get_as(&clips(&owned), "s3cret").await;
    let (free_id, owned_id): (ChannelId, ChannelId) =
        (free.parse().unwrap(), owned.parse().unwrap());

    app.clock.advance(Duration::from_secs(29 * 24 * 3600));
    app.accounts.prune(app.clock_now()).await.unwrap();
    assert!(app.accounts.account(&free_id).is_some());

    app.clock.advance(Duration::from_secs(24 * 3600));
    app.accounts.prune(app.clock_now()).await.unwrap();
    assert!(app.accounts.account(&free_id).is_none());
    assert!(app.accounts.account(&owned_id).is_some());
    let app = app_in(app.dir, &["--public", "--access-token", "s3cret"]).await;
    assert!(app.accounts.account(&free_id).is_none());
    assert!(app.accounts.account(&owned_id).is_some());
}

#[tokio::test]
async fn tells_callers_the_address_their_limits_count() {
    let app = app(&["--public"]).await;
    for (ip, shown) in [
        ("203.0.113.9", "203.0.113.9\n"),
        ("2001:db8:1:2::5", "2001:db8:1:2::/64\n"),
    ] {
        let res = app
            .call(Method::GET, "/api/v1/address", &from(ip), vec![])
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(String::from_utf8(res.body).unwrap(), shown);
        assert_eq!(res.headers[header::CACHE_CONTROL], "no-store");
    }
}

/// A public relay that doesn't limit request rates, to test the other limits.
async fn public_app(args: &[&str]) -> TestApp {
    let mut all = vec!["--public", "--requests-per-minute", "1000000"];
    all.extend_from_slice(args);
    app(&all).await
}

#[tokio::test]
async fn strangers_can_neither_find_nor_spoil_codes() {
    let app = public_app(&[]).await;
    let (inviter, joiner) = ("198.51.100.1", "192.0.2.7");
    let ch = channel(1);
    let opened = app
        .call(Method::POST, &rendezvous(&ch), &from(inviter), vec![1])
        .await;
    assert_eq!(opened.status, StatusCode::CREATED);
    let nameplate = opened.json::<RendezvousOpened>().nameplate;

    // Looking for open codes runs out after a few misses.
    let prober = "203.0.113.66";
    let mut statuses = Vec::new();
    for n in (1..=999u16).filter(|n| *n != nameplate).take(40) {
        let uri = format!("/api/v1/rendezvous/{n}/a/0?wait=0");
        statuses.push(
            app.call(Method::GET, &uri, &from(prober), vec![])
                .await
                .status,
        );
    }
    let misses = statuses
        .iter()
        .filter(|s| **s == StatusCode::NOT_FOUND)
        .count();
    assert_eq!(misses, yacs_server::clients::LOOKUPS_PER_WINDOW as usize);
    assert!(
        statuses[misses..]
            .iter()
            .all(|s| *s == StatusCode::TOO_MANY_REQUESTS)
    );
    let a0 = format!("/api/v1/rendezvous/{nameplate}/a/0?wait=0");
    let found = app.call(Method::GET, &a0, &from(prober), vec![]).await;
    assert_eq!(found.status, StatusCode::TOO_MANY_REQUESTS);

    // So does sending answers.
    let spoiler = "203.0.113.77";
    for n in 0..yacs_server::clients::LOOKUPS_PER_WINDOW {
        let uri = format!("/api/v1/rendezvous/{}/b/0", 1000 + n);
        let res = app.call(Method::PUT, &uri, &from(spoiler), vec![1]).await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
    }
    let b0 = format!("/api/v1/rendezvous/{nameplate}/b/0");
    let spoiled = app.call(Method::PUT, &b0, &from(spoiler), vec![1]).await;
    assert_eq!(spoiled.status, StatusCode::TOO_MANY_REQUESTS);

    // The real joiner still gets through.
    let got = app.call(Method::GET, &a0, &from(joiner), vec![]).await;
    assert_eq!(got.status, StatusCode::OK);
    let answered = app.call(Method::PUT, &b0, &from(joiner), vec![2]).await;
    assert_eq!(answered.status, StatusCode::NO_CONTENT);
    let a1 = format!("{}/{nameplate}/a/1", rendezvous(&ch));
    let put = app.call(Method::PUT, &a1, &from(inviter), vec![3]).await;
    assert_eq!(put.status, StatusCode::NO_CONTENT);

    // Someone else reading the (sealed) invite doesn't end the exchange...
    let joiner_a1 = format!("/api/v1/rendezvous/{nameplate}/a/1?wait=0");
    let peek = app
        .call(Method::GET, &joiner_a1, &from("203.0.113.88"), vec![])
        .await;
    assert_eq!(peek.status, StatusCode::OK);
    // ...the joiner's read does.
    let taken = app
        .call(Method::GET, &joiner_a1, &from(joiner), vec![])
        .await;
    assert_eq!(taken.body, vec![3]);
    let gone = app.call(Method::GET, &a0, &from(joiner), vec![]).await;
    assert_eq!(gone.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn one_address_opens_a_limited_number_of_codes() {
    let app = public_app(&[]).await;
    let ch = channel(1);
    let ip = from("203.0.113.1");
    for _ in 0..yacs_server::clients::CODES_PER_WINDOW {
        let opened = app.call(Method::POST, &rendezvous(&ch), &ip, vec![1]).await;
        assert_eq!(opened.status, StatusCode::CREATED);
        let nameplate = opened.json::<RendezvousOpened>().nameplate;
        let close = format!("{}/{nameplate}", rendezvous(&ch));
        let closed = app.call(Method::DELETE, &close, &ip, vec![]).await;
        assert_eq!(closed.status, StatusCode::NO_CONTENT);
    }
    let more = app.call(Method::POST, &rendezvous(&ch), &ip, vec![1]).await;
    assert_eq!(more.status, StatusCode::TOO_MANY_REQUESTS);
    let elsewhere = app
        .call(
            Method::POST,
            &rendezvous(&ch),
            &from("203.0.113.2"),
            vec![1],
        )
        .await;
    assert_eq!(elsewhere.status, StatusCode::CREATED);
    app.clock.advance(Duration::from_secs(60));
    let later = app.call(Method::POST, &rendezvous(&ch), &ip, vec![1]).await;
    assert_eq!(later.status, StatusCode::CREATED);
}

#[tokio::test]
async fn one_address_holds_a_limited_number_of_streams() {
    let app = public_app(&["--new-spaces-per-ip", "100"]).await;
    let ip = from("203.0.113.1");
    let mut listeners = Vec::new();
    for n in 0..yacs_server::clients::MAX_CONNECTIONS {
        let listener = app.listen(&channel(n as u8), &ip).await;
        assert_eq!(listener.status, StatusCode::OK);
        listeners.push(listener);
    }
    assert_eq!(
        app.listen(&channel(1), &ip).await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    // Waiting reads count too; reads that don't wait don't.
    let wait = format!("{}/1/b/0?wait=5", rendezvous(&channel(1)));
    let res = app.call(Method::GET, &wait, &ip, vec![]).await;
    assert_eq!(res.status, StatusCode::TOO_MANY_REQUESTS);
    let no_wait = format!("{}/1/b/0?wait=0", rendezvous(&channel(1)));
    let res = app.call(Method::GET, &no_wait, &ip, vec![]).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);

    assert_eq!(
        app.listen(&channel(1), &from("203.0.113.2")).await.status,
        StatusCode::OK
    );
    listeners.pop();
    assert_eq!(app.listen(&channel(1), &ip).await.status, StatusCode::OK);
}

#[tokio::test]
async fn one_address_uploads_a_limited_amount_to_free_spaces() {
    let size = envelope("hi").len();
    let limit = format!("{}B", 2 * size);
    let app = public_app(&["--free-daily-upload-per-ip", &limit]).await;
    let post = |ch: String, ip: &'static str| {
        let app = &app;
        async move {
            app.call(Method::POST, &clips(&ch), &from(ip), envelope("hi"))
                .await
                .status
        }
    };
    assert_eq!(post(channel(1), "203.0.113.1").await, StatusCode::CREATED);
    // All its spaces count together.
    assert_eq!(post(channel(2), "203.0.113.1").await, StatusCode::CREATED);
    assert_eq!(
        post(channel(3), "203.0.113.1").await,
        StatusCode::TOO_MANY_REQUESTS
    );
    let upload = app
        .call(
            Method::POST,
            &upload_uri(&channel(1), CHUNK, CHUNK),
            &from("203.0.113.1"),
            envelope("header"),
        )
        .await;
    assert_eq!(upload.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(post(channel(1), "203.0.113.2").await, StatusCode::CREATED);
    app.clock.advance(Duration::from_secs(24 * 3600));
    assert_eq!(post(channel(3), "203.0.113.1").await, StatusCode::CREATED);
}

#[tokio::test]
async fn free_uploads_have_a_deadline_and_repeated_chunks_count() {
    let header = envelope("header").len() as u64;
    let transfer = format!("{}B", header + 3 * CHUNK);
    let app = public_app(&[
        "--free-daily-transfer",
        &transfer,
        "--free-max-size",
        "10MB",
    ])
    .await;
    let ch = channel(1);
    let id = app.start_upload(&ch, 2 * CHUNK).await;
    let chunk = sealed(CHUNK);
    let put = |index: usize| {
        let (app, ch, id, chunk) = (&app, &ch, &id, chunk.clone());
        async move { app.put(&chunk_uri(ch, id, index), chunk).await.status }
    };
    assert_eq!(put(0).await, StatusCode::NO_CONTENT);
    // Paid for when the upload started; a repeat is paid again, once more
    // than the plan's transfer allows.
    assert_eq!(put(0).await, StatusCode::NO_CONTENT);
    assert_eq!(put(0).await, StatusCode::TOO_MANY_REQUESTS);

    // Busy all along, it's still gone after the free plan's longest TTL.
    app.clock.advance(Duration::from_secs(59 * 60));
    assert_eq!(put(1).await, StatusCode::NO_CONTENT);
    app.clock.advance(Duration::from_secs(2 * 60));
    let complete = app
        .post(&format!("{}/complete", uploads(&ch, &id)), vec![])
        .await;
    assert_eq!(complete.status, StatusCode::NOT_FOUND);
    app.store.reap(app.clock_now()).await.unwrap();
    assert_eq!(app.store.used_bytes(), 0);
}

#[tokio::test]
async fn a_chunk_is_written_once_at_a_time() {
    let app = app(&[]).await;
    let ch = channel(1);
    let id = app.start_upload(&ch, CHUNK).await;
    let uri = chunk_uri(&ch, &id, 0);

    let (tx, rx) = tokio::sync::mpsc::channel::<Vec<u8>>(1);
    let body = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|b| (Ok::<_, std::io::Error>(b), rx))
    });
    let slow = Request::put(&uri).body(Body::from_stream(body)).unwrap();
    let first = tokio::spawn(app.router.clone().oneshot(slow));
    tx.send(sealed(CHUNK)[..100].to_vec()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;

    assert_eq!(
        app.put(&uri, sealed(CHUNK)).await.status,
        StatusCode::CONFLICT
    );
    tx.send(sealed(CHUNK)[100..].to_vec()).await.unwrap();
    drop(tx);
    assert_eq!(
        first.await.unwrap().unwrap().status(),
        StatusCode::NO_CONTENT
    );
    // Done, so it may be sent again.
    assert_eq!(
        app.put(&uri, sealed(CHUNK)).await.status,
        StatusCode::NO_CONTENT
    );
}

#[tokio::test]
async fn small_requests_stay_small() {
    let app = app(&[]).await;
    let b0 = "/api/v1/rendezvous/1/b/0";
    let res = app.put(b0, vec![1; 4097]).await;
    assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE);
    let big = app.post(&clips(&channel(1)), vec![0; 21_000_000]).await;
    assert_eq!(big.status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn free_spaces_leave_the_owner_disk_space() {
    let size = envelope("hi").len();
    let (max, free) = (format!("{}B", 4 * size), format!("{}B", 2 * size));
    let app = public_app(&[
        "--access-token",
        "s3cret",
        "--max-disk",
        &max,
        "--max-size",
        &max,
        "--free-max-disk",
        &free,
    ])
    .await;
    let (free_space, owned) = (channel(1), channel(2));
    app.create(&free_space, None).await;
    app.create(&free_space, None).await;
    let full = app.post(&clips(&free_space), envelope("hi")).await;
    assert_eq!(full.status, StatusCode::INSUFFICIENT_STORAGE);
    // What the refused clip was charged is given back.
    let limits: SpaceLimits = app.get(&limits_uri(&free_space)).await.json();
    assert_eq!(limits.transfer_used_bytes, 2 * size as u64);

    app.get_as(&limits_uri(&owned), "s3cret").await;
    app.create(&owned, None).await;
    app.create(&owned, None).await;
    let full = app.post(&clips(&owned), envelope("hi")).await;
    assert_eq!(full.status, StatusCode::INSUFFICIENT_STORAGE);
}

#[tokio::test]
async fn one_address_has_a_few_uploads_in_memory_at_once() {
    let app = public_app(&[]).await;
    let ip = "203.0.113.1";
    let mut senders = Vec::new();
    let mut pending = Vec::new();
    for _ in 0..yacs_server::clients::MAX_BUFFERED {
        let (tx, rx) = tokio::sync::mpsc::channel::<Vec<u8>>(1);
        let body = futures_util::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|b| (Ok::<_, std::io::Error>(b), rx))
        });
        let slow = Request::post(clips(&channel(1)))
            .header("x-forwarded-for", ip)
            .body(Body::from_stream(body))
            .unwrap();
        pending.push(tokio::spawn(app.router.clone().oneshot(slow)));
        tx.send(envelope("hi")[..10].to_vec()).await.unwrap();
        senders.push(tx);
    }
    tokio::time::sleep(Duration::from_millis(50)).await;

    let more = app
        .call(Method::POST, &clips(&channel(1)), &from(ip), envelope("hi"))
        .await;
    assert_eq!(more.status, StatusCode::TOO_MANY_REQUESTS);
    let elsewhere = app
        .call(
            Method::POST,
            &clips(&channel(1)),
            &from("203.0.113.2"),
            envelope("hi"),
        )
        .await;
    assert_eq!(elsewhere.status, StatusCode::CREATED);

    // Each place frees up once its upload is done.
    for tx in &senders {
        tx.send(envelope("hi")[10..].to_vec()).await.unwrap();
    }
    drop(senders);
    for upload in pending {
        assert_eq!(upload.await.unwrap().unwrap().status(), StatusCode::CREATED);
    }
    let again = app
        .call(Method::POST, &clips(&channel(1)), &from(ip), envelope("hi"))
        .await;
    assert_eq!(again.status, StatusCode::CREATED);
}

#[tokio::test]
async fn responses_are_https_only_and_api_bytes_never_render() {
    let app = app(&[]).await;
    let meta = app.create(&channel(1), None).await;
    let clip = app
        .get(&format!("{}/{}", clips(&channel(1)), meta.id))
        .await;
    assert_eq!(clip.headers[header::CONTENT_LENGTH], meta.size.to_string());
    assert_eq!(clip.headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(
        clip.headers[header::CONTENT_SECURITY_POLICY],
        "default-src 'none'; frame-ancestors 'none'"
    );
    for res in [clip, app.get("/").await, app.get("/healthz").await] {
        assert_eq!(
            res.headers[header::STRICT_TRANSPORT_SECURITY],
            "max-age=31536000"
        );
    }
}

#[tokio::test]
async fn the_owner_sees_totals_and_isnt_counted() {
    let app = app(&[
        "--public",
        "--access-token",
        "s3cret",
        "--stats-token",
        "watch",
        "--free-max-size",
        "2KiB",
    ])
    .await;
    let stats = |key: &'static str| {
        let app = &app;
        async move { app.get_as("/api/v1/stats", key).await }
    };
    assert_eq!(
        app.get("/api/v1/stats").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(stats("nope").await.status, StatusCode::UNAUTHORIZED);

    let ch = channel(1);
    let meta = app.create(&ch, None).await;
    let clip = app.get(&format!("{}/{}", clips(&ch), meta.id)).await;
    assert_eq!(clip.status, StatusCode::OK);
    let big = app.post(&clips(&ch), envelope(&"x".repeat(3000))).await;
    assert_eq!(big.status, StatusCode::PAYLOAD_TOO_LARGE);

    let res = stats("watch").await;
    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(res.headers[header::CACHE_CONTROL], "no-store");
    let s: RelayStats = res.json();
    let by_owner: RelayStats = stats("s3cret").await.json();
    assert_eq!(by_owner.today, s.today, "asking isn't counted");
    assert_eq!(s.today.requests, 3);
    assert_eq!(s.today.clips, 1);
    assert_eq!(s.today.new_spaces, 1);
    assert_eq!(s.today.active_spaces, 1);
    assert_eq!(s.today.too_large, 1);
    assert!(s.today.bytes_in >= meta.size + 3000, "{:?}", s.today);
    assert!(s.today.bytes_out >= meta.size, "{:?}", s.today);
    assert_eq!(s.last_hour, s.today);
    assert_eq!(s.hours.len(), 48);
    assert_eq!(s.hours.last().unwrap().usage, s.today);
    assert_eq!(s.days.len(), 1);
    assert_eq!(s.disk_used_bytes, meta.size);
    assert_eq!(
        s.spaces,
        Some(SpaceCount {
            owner: 0,
            free: 1,
            premium: 0,
            active_today: 1,
            active_week: 1,
        })
    );

    // The next day, the same space is active again, not new.
    app.clock.advance(24 * 60 * MINUTE);
    app.list(&ch).await;
    let s: RelayStats = stats("watch").await.json();
    assert_eq!(s.today.requests, 1);
    assert_eq!(s.today.active_spaces, 1);
    assert_eq!(s.today.new_spaces, 0);
    assert_eq!(s.last_hour, s.today);
    let clips_per_day: Vec<u64> = s.days.iter().map(|d| d.usage.clips).collect();
    assert_eq!(clips_per_day, [1, 0]);
}

#[tokio::test]
async fn guessing_the_stats_key_is_rate_limited() {
    // Bursts of one.
    let app = app(&[
        "--public",
        "--access-token",
        "s3cret",
        "--requests-per-minute",
        "5",
    ])
    .await;
    let guess = |key: &'static str| {
        let app = &app;
        async move {
            let auth = format!("Bearer {key}");
            let headers = [from("203.0.113.1")[0], ("authorization", auth.as_str())];
            app.call(Method::GET, "/api/v1/stats", &headers, vec![])
                .await
                .status
        }
    };
    assert_eq!(guess("nope").await, StatusCode::UNAUTHORIZED);
    assert_eq!(guess("s3cret").await, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn a_relay_without_keys_has_no_stats() {
    let app = app(&[]).await;
    let res = app.get_as("/api/v1/stats", "anything").await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn serves_the_stats_page_without_a_key() {
    let app = app(&["--access-token", "s3cret"]).await;
    let page = app.get("/stats").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(
        page.headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    let csp = page.headers[header::CONTENT_SECURITY_POLICY]
        .to_str()
        .unwrap();
    assert!(
        csp.contains("script-src 'self'") && !csp.contains("script-src 'self' 'unsafe"),
        "{csp}"
    );
    assert!(String::from_utf8_lossy(&page.body).contains("/stats.js"));
    let script = app.get("/stats.js").await;
    assert_eq!(script.status, StatusCode::OK);
    assert!(
        script.headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/javascript")
    );
    assert!(String::from_utf8_lossy(&script.body).contains("/api/v1/stats"));
}

fn drops_uri(parent: &str) -> String {
    format!("/api/v1/channels/{parent}/drops")
}

impl TestApp {
    /// Registers `drop` as a link of `parent`, and keeps its write token
    /// to send its clip with.
    async fn create_drop(&self, parent: &str, drop: &str, downloads: u32, ttl_secs: u64) -> Res {
        let body = serde_json::to_vec(&CreateDrop {
            kind: DropKind::OneWay,
            channel: drop.into(),
            downloads,
            ttl_secs,
            note: Some("sealed".into()),
            preview: Some("preview".into()),
        })
        .unwrap();
        let json = [("content-type", "application/json")];
        let res = self
            .call(Method::POST, &drops_uri(parent), &json, body)
            .await;
        if res.status == StatusCode::CREATED {
            let created: DropCreated = res.json();
            let mut tokens = self.write_tokens.lock().unwrap();
            tokens.insert(drop.to_owned(), created.write_token);
        }
        res
    }

    /// Forgets `drop`'s write token: requests go without it.
    fn forget_token(&self, drop: &str) -> String {
        self.write_tokens.lock().unwrap().remove(drop).unwrap()
    }

    /// What the reaper does every minute.
    async fn reap(&self) {
        yacs_server::reap(&self.store, &self.drops, &self.events, self.clock_now()).await;
    }

    /// A relay with the owner's account key, and a space of theirs.
    async fn owner_space(&self, n: u8) -> String {
        let ch = channel(n);
        assert_eq!(
            self.get_as(&clips(&ch), "owner").await.status,
            StatusCode::OK
        );
        ch
    }
}

#[tokio::test]
async fn a_link_takes_one_clip_and_is_no_space() {
    let app = app(&["--access-token", "owner"]).await;
    let parent = app.owner_space(1).await;
    let drop = channel(50);
    let res = app.create_drop(&parent, &drop, 3, 600).await;
    assert_eq!(
        res.status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&res.body)
    );
    let created: DropCreated = res.json();
    assert_eq!(
        created,
        DropCreated {
            expires_at_ms: START_MS + 600_000,
            downloads: 3,
            max_bytes: None,
            write_token: created.write_token.clone(),
        }
    );
    assert_eq!(created.write_token.len(), 64);

    // Only the clip may be written, once, and nothing else exists.
    for route in ["clips", "limits", "events", "clips/latest"] {
        let res = app.get(&format!("/api/v1/channels/{drop}/{route}")).await;
        assert_eq!(res.status, StatusCode::NOT_FOUND, "{route}");
    }
    let meta = app.create(&drop, Some("86400")).await;
    // Kept as long as the link works.
    assert_eq!(meta.expires_at_ms, START_MS + 600_000);
    let again = app.post(&clips(&drop), envelope("again")).await;
    assert_eq!(again.status, StatusCode::FORBIDDEN);
    assert_eq!(again.json::<ErrorBody>().error, "this link is read-only");
    let upload = app
        .post(&upload_uri(&drop, CHUNK, CHUNK), envelope("h"))
        .await;
    assert_eq!(upload.status, StatusCode::FORBIDDEN);
    assert_eq!(app.get(&clips(&drop)).await.status, StatusCode::NOT_FOUND);
    assert_eq!(app.accounts.account(&drop.parse().unwrap()), None);
    // The space's clips are its own.
    assert!(app.list(&parent).await.is_empty());

    // A channel in use can't become a link, nor can a link be made twice.
    let res = app.create_drop(&parent, &parent, 1, 60).await;
    assert_eq!(res.status, StatusCode::CONFLICT);
    let other = app.owner_space(2).await;
    assert_eq!(
        app.create_drop(&parent, &other, 1, 60).await.status,
        StatusCode::CONFLICT
    );
    assert_eq!(
        app.create_drop(&other, &drop, 1, 60).await.status,
        StatusCode::CONFLICT
    );
    // A link makes no links.
    assert_eq!(
        app.create_drop(&drop, &channel(51), 1, 60).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn a_link_takes_a_big_file_in_chunks() {
    let app = app(&["--access-token", "owner"]).await;
    let parent = app.owner_space(1).await;
    let drop = channel(50);
    app.create_drop(&parent, &drop, 1, 600).await;
    let id = app.start_upload(&drop, 2 * CHUNK).await;
    // One upload at a time, and no clip beside it.
    let second = app
        .post(&upload_uri(&drop, CHUNK, CHUNK), envelope("h"))
        .await;
    assert_eq!(second.status, StatusCode::CONFLICT);
    assert_eq!(
        app.post(&clips(&drop), envelope("x")).await.status,
        StatusCode::CONFLICT
    );
    // Aborted, it may start over.
    assert_eq!(
        app.delete(&uploads(&drop, &id)).await.status,
        StatusCode::NO_CONTENT
    );
    let meta = app.upload(&drop, &sealed(2 * CHUNK)).await;
    assert!(meta.chunked);
    let complete = format!("{}/complete", uploads(&drop, "x"));
    assert_eq!(
        app.post(&complete, vec![]).await.status,
        StatusCode::BAD_REQUEST
    );
    let res = app
        .post(&upload_uri(&drop, CHUNK, CHUNK), envelope("h"))
        .await;
    assert_eq!(res.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn free_spaces_get_links_only_when_the_relay_says_so() {
    let owner_only = app(&["--public"]).await;
    let ch = channel(1);
    owner_only.create(&ch, None).await;
    let res = owner_only.create_drop(&ch, &channel(50), 1, 60).await;
    assert_eq!(res.status, StatusCode::FORBIDDEN);
    assert_eq!(
        res.json::<ErrorBody>().error,
        "links aren't available on this plan"
    );

    let app = app(&["--public", "--drops", "all", "--free-drop-max-size", "2KiB"]).await;
    app.create(&ch, None).await;
    let res = app.create_drop(&ch, &channel(50), 5, 86_400).await;
    let created: DropCreated = res.json();
    assert_eq!(created.downloads, 2);
    assert_eq!(created.expires_at_ms, START_MS + 3_600_000);
    assert_eq!(created.max_bytes, Some(2048));
    // Over the link's size.
    let big = app
        .post(&clips(&channel(50)), envelope(&"x".repeat(3000)))
        .await;
    assert_eq!(big.status, StatusCode::PAYLOAD_TOO_LARGE);
    // Three open at once.
    for n in 51..53 {
        assert_eq!(
            app.create_drop(&ch, &channel(n), 1, 60).await.status,
            StatusCode::CREATED
        );
    }
    let res = app.create_drop(&ch, &channel(53), 1, 60).await;
    assert_eq!(res.status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn a_free_address_makes_its_share_of_links_a_day() {
    let app = app(&["--public", "--drops", "all", "--new-drops-per-ip", "2"]).await;
    let (a, b) = (channel(1), channel(2));
    app.create(&a, None).await;
    app.create(&b, None).await;
    assert_eq!(
        app.create_drop(&a, &channel(50), 1, 60).await.status,
        StatusCode::CREATED
    );
    assert_eq!(
        app.create_drop(&b, &channel(51), 1, 60).await.status,
        StatusCode::CREATED
    );
    let res = app.create_drop(&b, &channel(52), 1, 60).await;
    assert_eq!(res.status, StatusCode::TOO_MANY_REQUESTS);
    app.clock.advance(Duration::from_secs(24 * 3600));
    // The first two expired meanwhile.
    assert_eq!(
        app.create_drop(&b, &channel(53), 1, 60).await.status,
        StatusCode::CREATED
    );
}

/// A link's upload counts against its space's daily transfer.
#[tokio::test]
async fn the_space_pays_for_its_links() {
    let app = app(&["--public", "--drops", "all"]).await;
    let ch = channel(1);
    app.create(&ch, None).await;
    let before: SpaceLimits = app.get(&limits_uri(&ch)).await.json();
    let drop = channel(50);
    app.create_drop(&ch, &drop, 1, 60).await;
    let meta = app.create(&drop, None).await;
    let after: SpaceLimits = app.get(&limits_uri(&ch)).await.json();
    assert_eq!(
        after.transfer_used_bytes,
        before.transfer_used_bytes + meta.size
    );
}

#[tokio::test]
async fn links_survive_a_restart() {
    let app = app(&["--access-token", "owner"]).await;
    let parent = app.owner_space(1).await;
    let (sealed_drop, open_drop) = (channel(50), channel(51));
    app.create_drop(&parent, &sealed_drop, 1, 600).await;
    app.create_drop(&parent, &open_drop, 1, 600).await;
    app.create(&sealed_drop, None).await;
    let tokens = app.write_tokens;
    let dir = app.dir;

    let app = app_in(dir, &["--access-token", "owner"]).await;
    *app.write_tokens.lock().unwrap() = tokens.into_inner().unwrap();
    let res = app.post(&clips(&sealed_drop), envelope("again")).await;
    assert_eq!(res.status, StatusCode::FORBIDDEN);
    app.create(&open_drop, None).await;
    // Never registered as spaces, though the relay takes no strangers.
    assert_eq!(
        app.get(&clips(&open_drop)).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn expired_links_are_gone() {
    let app = app(&["--access-token", "owner"]).await;
    let parent = app.owner_space(1).await;
    let drop = channel(50);
    app.create_drop(&parent, &drop, 1, 60).await;
    app.clock.advance(MINUTE);
    let res = app.post(&clips(&drop), envelope("late")).await;
    assert_eq!(res.status, StatusCode::GONE);
    assert_eq!(res.json::<ErrorBody>().error, "This link has expired.");
    let reaped = app.drops.reap(app.clock_now()).await.unwrap();
    assert_eq!(reaped.ended.len(), 1);
}

fn drop_clips(drop: &str) -> String {
    format!("/api/v1/drops/{drop}/clips")
}

#[tokio::test]
async fn a_link_is_downloaded_as_often_as_it_allows() {
    let app = app(&["--access-token", "owner"]).await;
    let parent = app.owner_space(1).await;
    let mut events = app.listen(&parent, &[]).await;
    let drop = channel(50);
    app.create_drop(&parent, &drop, 1, 600).await;
    assert_eq!(
        events.next().await,
        Some(ChannelEvent::DropChanged {
            channel: drop.clone()
        })
    );
    // Nothing to see before its clip is in.
    let listed: Vec<ClipMeta> = app.get(&drop_clips(&drop)).await.json();
    assert!(listed.is_empty());

    let meta = app.create(&drop, None).await;
    let files = app.files();
    // Listing is free, as often as you like.
    for _ in 0..3 {
        let res = app.get(&drop_clips(&drop)).await;
        assert_eq!(res.headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(res.json::<Vec<ClipMeta>>(), std::slice::from_ref(&meta));
    }
    let uri = format!("{}/{}", drop_clips(&drop), meta.id);
    // HEAD would count without sending anything.
    let head = app.call(Method::HEAD, &uri, &[], vec![]).await;
    assert_eq!(head.status, StatusCode::METHOD_NOT_ALLOWED);
    let res = app.get(&uri).await;
    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(res.body.len() as u64, meta.size);
    assert_eq!(res.headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        events.next().await,
        Some(ChannelEvent::DropChanged {
            channel: drop.clone()
        })
    );

    // Lost on the way: asked again soon after, it goes out once more.
    app.clock.advance(MINUTE);
    assert_eq!(app.get(&uri).await.status, StatusCode::OK);
    let res = app.get(&uri).await;
    assert_eq!(res.status, StatusCode::GONE);
    assert_eq!(res.json::<ErrorBody>().error, "This link was used up.");
    assert_eq!(app.get(&drop_clips(&drop)).await.status, StatusCode::GONE);
    assert_eq!(app.files(), files - 1, "the clip is deleted");
}

#[tokio::test]
async fn the_last_piece_may_be_fetched_again_for_a_while() {
    let app = app(&["--access-token", "owner"]).await;
    let parent = app.owner_space(1).await;
    let drop = channel(50);
    app.create_drop(&parent, &drop, 1, 3600).await;
    let data = sealed(2 * CHUNK);
    let meta = app.upload(&drop, &data).await;
    let clip = format!("{}/{}", drop_clips(&drop), meta.id);
    let last = format!("{clip}/chunks/1");
    assert_eq!(app.get(&clip).await.status, StatusCode::OK);
    assert_eq!(
        app.get(&format!("{clip}/chunks/0")).await.status,
        StatusCode::OK
    );
    assert_eq!(app.get(&last).await.status, StatusCode::OK);
    // The connection broke on the last chunk: fetched again, it's there.
    app.clock.advance(5 * MINUTE);
    let res = app.get(&last).await;
    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(res.body, data[CHUNK as usize..]);
    let listed: Vec<ClipMeta> = app.get(&drop_clips(&drop)).await.json();
    assert_eq!(listed.len(), 1);
    // The bytes still count: a chunk's worth of retries, no more.
    assert_eq!(app.get(&clip).await.status, StatusCode::GONE);

    // After a while, it's gone and its clip deleted.
    let drop = channel(51);
    app.create_drop(&parent, &drop, 1, 3600).await;
    let meta = app.upload(&drop, &sealed(CHUNK)).await;
    let clip = format!("{}/{}", drop_clips(&drop), meta.id);
    app.get(&clip).await;
    app.get(&format!("{clip}/chunks/0")).await;
    let files = app.files();
    app.clock.advance(10 * MINUTE);
    let res = app.get(&format!("{clip}/chunks/0")).await;
    assert_eq!(res.status, StatusCode::GONE);
    assert_eq!(res.json::<ErrorBody>().error, "This link was used up.");
    app.reap().await;
    assert_eq!(app.files(), files - 2);
    // The space still sees it was opened, for a day.
    let listed: Vec<DropInfo> = app.get(&drops_uri(&parent)).await.json();
    let opened = listed.iter().find(|d| d.channel == drop).unwrap();
    assert_eq!(opened.used_up_at_ms, Some(START_MS + 5 * 60_000));
    assert_eq!(opened.downloaded, 1);
}

#[tokio::test]
async fn retried_chunks_pass_but_not_a_second_download() {
    let app = app(&["--access-token", "owner"]).await;
    let parent = app.owner_space(1).await;
    let drop = channel(50);
    app.create_drop(&parent, &drop, 1, 600).await;
    let data = sealed(4 * CHUNK);
    let meta = app.upload(&drop, &data).await;
    let clip = format!("{}/{}", drop_clips(&drop), meta.id);
    let chunk = |i: u64| format!("{clip}/chunks/{i}");

    assert_eq!(app.get(&clip).await.status, StatusCode::OK);
    assert_eq!(app.get(&chunk(0)).await.status, StatusCode::OK);
    // Lost on the way and asked again: within the slack.
    let res = app.get(&chunk(0)).await;
    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(res.body, data[..CHUNK as usize]);
    assert_eq!(res.headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(app.get(&chunk(1)).await.status, StatusCode::OK);
    assert_eq!(app.get(&chunk(2)).await.status, StatusCode::OK);
    let mut events = app.listen(&parent, &[]).await;
    // A second download from the start runs out of bytes.
    assert_eq!(app.get(&clip).await.status, StatusCode::OK);
    assert_eq!(app.get(&chunk(0)).await.status, StatusCode::GONE);
    assert_eq!(app.get(&chunk(3)).await.status, StatusCode::GONE);
    // Its space hears it ended, and that nobody got all of it.
    assert_eq!(
        events.next().await,
        Some(ChannelEvent::DropChanged {
            channel: drop.clone()
        })
    );
    let listed: Vec<DropInfo> = app.get(&drops_uri(&parent)).await.json();
    let ended = listed.iter().find(|d| d.channel == drop).unwrap();
    assert_eq!(ended.downloaded, 0);
    assert!(ended.used_up_at_ms.is_some());
}

#[tokio::test]
async fn a_link_can_be_downloaded_twice() {
    let app = app(&["--access-token", "owner"]).await;
    let parent = app.owner_space(1).await;
    let drop = channel(50);
    app.create_drop(&parent, &drop, 2, 600).await;
    let data = sealed(2 * CHUNK);
    let meta = app.upload(&drop, &data).await;
    let clip = format!("{}/{}", drop_clips(&drop), meta.id);
    for _ in 0..2 {
        assert_eq!(app.get(&clip).await.status, StatusCode::OK);
        for i in 0..2 {
            assert_eq!(
                app.get(&format!("{clip}/chunks/{i}")).await.status,
                StatusCode::OK
            );
        }
    }
    // Asked for again later, it's gone.
    app.clock.advance(10 * MINUTE);
    assert_eq!(app.get(&clip).await.status, StatusCode::GONE);
    let missing = format!("{clip}/chunks/9");
    assert_eq!(app.get(&missing).await.status, StatusCode::GONE);
}

#[tokio::test]
async fn fetching_the_clip_over_and_over_uses_a_link_up() {
    let app = app(&["--access-token", "owner"]).await;
    let parent = app.owner_space(1).await;
    let drop = channel(50);
    app.create_drop(&parent, &drop, 1, 600).await;
    let meta = app.upload(&drop, &sealed(CHUNK)).await;
    let clip = format!("{}/{}", drop_clips(&drop), meta.id);
    let mut fetched = 0;
    while app.get(&clip).await.status == StatusCode::OK {
        fetched += 1;
        // The header is small: about 1.25 × the size over its length.
        assert!(fetched < 10_000, "never used up");
    }
    assert!(fetched > 10, "{fetched}");
    assert_eq!(
        app.get(&format!("{clip}/chunks/0")).await.status,
        StatusCode::GONE
    );
}

#[tokio::test]
async fn links_expire() {
    let app = app(&["--access-token", "owner"]).await;
    let parent = app.owner_space(1).await;
    let drop = channel(50);
    app.create_drop(&parent, &drop, 1, 60).await;
    let meta = app.create(&drop, None).await;
    app.clock.advance(MINUTE);
    let res = app.get(&format!("{}/{}", drop_clips(&drop), meta.id)).await;
    assert_eq!(res.status, StatusCode::GONE);
    assert_eq!(res.json::<ErrorBody>().error, "This link has expired.");
}

/// Nobody becomes a space by guessing at links, not even on a public relay.
#[tokio::test]
async fn unknown_links_dont_exist_and_register_nothing() {
    let app = app(&["--public", "--drops", "all"]).await;
    let unknown = channel(9);
    for uri in [
        drop_clips(&unknown),
        format!("{}/{}", drop_clips(&unknown), ulid::Ulid::nil()),
        "/api/v1/drops/nonsense/clips".into(),
    ] {
        let res = app.get(&uri).await;
        assert_eq!(res.status, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(res.json::<ErrorBody>().error, "This link doesn't exist.");
    }
    assert_eq!(app.accounts.account(&unknown.parse().unwrap()), None);
    assert_eq!(app.accounts.census(app.clock_now()).free, 0);
}

#[tokio::test]
async fn downloads_count_against_the_space() {
    let app = app(&["--public", "--drops", "all"]).await;
    let ch = channel(1);
    app.create(&ch, None).await;
    let drop = channel(50);
    app.create_drop(&ch, &drop, 1, 600).await;
    let meta = app.create(&drop, None).await;
    let before: SpaceLimits = app.get(&limits_uri(&ch)).await.json();
    app.get(&format!("{}/{}", drop_clips(&drop), meta.id)).await;
    let after: SpaceLimits = app.get(&limits_uri(&ch)).await.json();
    assert_eq!(
        after.transfer_used_bytes,
        before.transfer_used_bytes + meta.size
    );
}

#[tokio::test]
async fn a_space_lists_and_revokes_its_links() {
    let app = app(&["--access-token", "owner"]).await;
    let parent = app.owner_space(1).await;
    let other = app.owner_space(2).await;
    let (first, second) = (channel(50), channel(51));
    app.create_drop(&parent, &first, 2, 600).await;
    app.clock.advance(Duration::from_secs(1));
    app.create_drop(&parent, &second, 1, 600).await;
    let meta = app.create(&first, None).await;
    app.get(&format!("{}/{}", drop_clips(&first), meta.id))
        .await;

    let res = app.get(&drops_uri(&parent)).await;
    assert_eq!(res.headers[header::CACHE_CONTROL], "no-store");
    let listed: Vec<DropInfo> = res.json();
    assert_eq!(
        listed,
        [
            DropInfo {
                channel: second.clone(),
                created_at_ms: START_MS + 1000,
                expires_at_ms: START_MS + 601_000,
                size: None,
                downloads: 1,
                downloaded: 0,
                note: Some("sealed".into()),
                used_up_at_ms: None,
            },
            DropInfo {
                channel: first.clone(),
                created_at_ms: START_MS,
                expires_at_ms: START_MS + 600_000,
                size: Some(meta.size),
                downloads: 2,
                downloaded: 1,
                note: Some("sealed".into()),
                used_up_at_ms: None,
            },
        ]
    );
    let theirs: Vec<DropInfo> = app.get(&drops_uri(&other)).await.json();
    assert!(theirs.is_empty());

    // Only the space that made a link takes it back.
    let mut events = app.listen(&parent, &[]).await;
    let revoke = format!("{}/{first}", drops_uri(&parent));
    let elsewhere = format!("{}/{first}", drops_uri(&other));
    assert_eq!(app.delete(&elsewhere).await.status, StatusCode::NOT_FOUND);
    let files = app.files();
    assert_eq!(app.delete(&revoke).await.status, StatusCode::NO_CONTENT);
    assert_eq!(
        events.next().await,
        Some(ChannelEvent::DropChanged {
            channel: first.clone()
        })
    );
    assert_eq!(app.files(), files - 1);
    assert_eq!(app.delete(&revoke).await.status, StatusCode::NOT_FOUND);
    let res = app.get(&drop_clips(&first)).await;
    assert_eq!(res.status, StatusCode::GONE);
    assert_eq!(
        res.json::<ErrorBody>().error,
        "The sender stopped this link."
    );
    let listed: Vec<DropInfo> = app.get(&drops_uri(&parent)).await.json();
    assert_eq!(listed.len(), 1);
    // A link has no links.
    assert_eq!(
        app.get(&drops_uri(&second)).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn the_relay_owner_takes_links_down() {
    let app = app(&["--access-token", "owner"]).await;
    let parent = app.owner_space(1).await;
    let drop = channel(50);
    app.create_drop(&parent, &drop, 1, 600).await;
    let uri = format!("/api/v1/drops/{drop}");
    assert_eq!(app.delete(&uri).await.status, StatusCode::UNAUTHORIZED);
    let wrong = [("authorization", "Bearer nope")];
    let res = app.call(Method::DELETE, &uri, &wrong, vec![]).await;
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);
    let mut events = app.listen(&parent, &[]).await;
    let key = [("authorization", "Bearer owner")];
    let res = app.call(Method::DELETE, &uri, &key, vec![]).await;
    assert_eq!(res.status, StatusCode::NO_CONTENT);
    assert_eq!(
        events.next().await,
        Some(ChannelEvent::DropChanged {
            channel: drop.clone()
        })
    );
    let res = app.get(&drop_clips(&drop)).await;
    assert_eq!(res.status, StatusCode::GONE);
    assert_eq!(res.json::<ErrorBody>().error, "This link was taken down.");
    let res = app.call(Method::DELETE, &uri, &key, vec![]).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);

    // Without a key, nobody can.
    let open = self::app(&[]).await;
    let res = open.delete(&uri).await;
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn only_the_sender_writes_a_link() {
    let app = app(&["--access-token", "owner"]).await;
    let parent = app.owner_space(1).await;
    let drop = channel(50);
    app.create_drop(&parent, &drop, 1, 600).await;
    let token = app.forget_token(&drop);
    let res = app.post(&clips(&drop), envelope("evil")).await;
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        res.json::<ErrorBody>().error,
        "only the link's sender can send its clip"
    );
    let wrong = [("authorization", "Bearer 00")];
    for uri in [clips(&drop), upload_uri(&drop, CHUNK, CHUNK)] {
        let res = app.call(Method::POST, &uri, &wrong, envelope("evil")).await;
        assert_eq!(res.status, StatusCode::FORBIDDEN, "{uri}");
    }
    // Nor does the relay's account key.
    let key = [("authorization", "Bearer owner")];
    let res = app
        .call(Method::POST, &clips(&drop), &key, envelope("x"))
        .await;
    assert_eq!(res.status, StatusCode::FORBIDDEN);
    let auth = format!("Bearer {token}");
    let mine = [("authorization", auth.as_str())];
    let res = app
        .call(Method::POST, &clips(&drop), &mine, envelope("hi"))
        .await;
    assert_eq!(res.status, StatusCode::CREATED);
}

#[tokio::test]
async fn an_abandoned_upload_frees_its_link() {
    let app = app(&["--access-token", "owner"]).await;
    let parent = app.owner_space(1).await;
    let drop = channel(50);
    app.create_drop(&parent, &drop, 1, 24 * 3600).await;
    let id = app.start_upload(&drop, 2 * CHUNK).await;
    app.put(&chunk_uri(&drop, &id, 0), sealed(CHUNK)).await;
    let busy = app.post(&clips(&drop), envelope("x")).await;
    assert_eq!(busy.status, StatusCode::CONFLICT);
    // The sender went away; the reaper drops the upload and frees the link.
    app.clock.advance(15 * MINUTE);
    app.reap().await;
    assert_eq!(
        app.get(&uploads(&drop, &id)).await.status,
        StatusCode::NOT_FOUND
    );
    let meta = app.upload(&drop, &sealed(2 * CHUNK)).await;
    assert!(meta.chunked);

    // A link nothing is sent to ends.
    let idle = channel(51);
    app.create_drop(&parent, &idle, 1, 24 * 3600).await;
    let id = app.start_upload(&idle, 2 * CHUNK).await;
    assert_eq!(
        app.delete(&uploads(&idle, &id)).await.status,
        StatusCode::NO_CONTENT
    );
    app.clock.advance(15 * MINUTE);
    app.reap().await;
    let res = app.post(&clips(&idle), envelope("late")).await;
    assert_eq!(res.status, StatusCode::GONE);
    let listed: Vec<DropInfo> = app.get(&drops_uri(&parent)).await.json();
    assert_eq!(listed.len(), 1);
}

#[tokio::test]
async fn a_link_says_what_it_holds_before_anything_is_downloaded() {
    let app = app(&["--access-token", "owner"]).await;
    let parent = app.owner_space(1).await;
    let drop = channel(50);
    app.create_drop(&parent, &drop, 2, 600).await;
    let status_uri = format!("/api/v1/drops/{drop}");
    let status: DropStatus = app.get(&status_uri).await.json();
    assert_eq!(
        status,
        DropStatus {
            expires_at_ms: START_MS + 600_000,
            downloads: 2,
            downloaded: 0,
            ready: false,
            preview: Some("preview".into()),
        }
    );
    let meta = app.create(&drop, None).await;
    let res = app.get(&status_uri).await;
    assert_eq!(res.headers[header::CACHE_CONTROL], "no-store");
    assert!(res.json::<DropStatus>().ready);
    app.get(&format!("{}/{}", drop_clips(&drop), meta.id)).await;
    assert_eq!(
        app.get(&status_uri).await.json::<DropStatus>().downloaded,
        1
    );
    assert_eq!(
        app.get(&format!("/api/v1/drops/{}", channel(9)))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    // A preview too big for one is refused.
    let body = serde_json::json!({
        "channel": channel(51), "downloads": 1, "ttl_secs": 60, "preview": "x".repeat(300),
    });
    let json = [("content-type", "application/json")];
    let res = app
        .call(
            Method::POST,
            &drops_uri(&parent),
            &json,
            body.to_string().into_bytes(),
        )
        .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
}

/// A kind of link this relay doesn't know is refused, not made one-way.
#[tokio::test]
async fn unknown_kinds_of_links_are_refused() {
    let app = app(&["--access-token", "owner"]).await;
    let parent = app.owner_space(1).await;
    let json = [("content-type", "application/json")];
    let make = |kind: Option<&str>, n| {
        let mut body = serde_json::json!({ "channel": channel(n), "downloads": 1, "ttl_secs": 60 });
        if let Some(kind) = kind {
            body["kind"] = kind.into();
        }
        body.to_string().into_bytes()
    };
    let uri = drops_uri(&parent);
    let res = app
        .call(Method::POST, &uri, &json, make(Some("room"), 50))
        .await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        res.json::<ErrorBody>().error,
        "this relay doesn't know this kind of link; update the relay"
    );
    let res = app
        .call(Method::POST, &uri, &json, make(Some("one_way"), 51))
        .await;
    assert_eq!(res.status, StatusCode::CREATED);
    let res = app.call(Method::POST, &uri, &json, make(None, 52)).await;
    assert_eq!(res.status, StatusCode::CREATED);
}
