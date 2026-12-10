//! Premium keys through the relay's API: the owner's admin routes, and
//! upgrading, moving, removing and carrying premium with a key.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use clap::Parser;
use http_body_util::BodyExt;
use tempfile::TempDir;
use tower::ServiceExt;
use yacs_core::api::{
    ErrorBody, NO_PREMIUM_SLOT, Plan, PremiumKeyInfo, PremiumKeyMade, PremiumStatus, RelayStats,
    ServerConfig, SpaceLimits,
};
use yacs_core::{ChannelId, ChannelKey, Clip, ClipItem, Envelope, Pairing, Payload, premium_tag};
use yacs_server::{
    Accounts, AppState, Clients, Config, Drops, Events, Invites, ManualClock, Rendezvous, Stats,
    Store, router,
};

const START_MS: u64 = 1_758_600_000_000;
const OWNER: &str = "owner-s3cret";
const STATS: &str = "stats-s3cret";
const DAY: Duration = Duration::from_secs(24 * 3600);

struct App {
    router: Router,
    clock: Arc<ManualClock>,
    _dir: TempDir,
}

struct Res {
    status: StatusCode,
    body: Vec<u8>,
}

impl Res {
    fn json<T: serde::de::DeserializeOwned>(&self) -> T {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|_| panic!("{}: {}", self.status, String::from_utf8_lossy(&self.body)))
    }

    fn error(&self) -> String {
        self.json::<ErrorBody>().error
    }
}

async fn app(args: &[&str]) -> App {
    let dir = TempDir::new().unwrap();
    let data_dir = dir.path().to_str().unwrap().to_owned();
    let argv = ["yacs-server", "--data-dir", &data_dir];
    let config = Config::try_parse_from(argv.iter().chain(args))
        .unwrap()
        .validate()
        .unwrap();
    let store = Store::open(
        &config.data_dir,
        config.max_clips_per_channel,
        config.max_disk.as_u64(),
    )
    .await
    .unwrap();
    let clock = Arc::new(ManualClock::new(START_MS));
    let router = router(AppState {
        store: Arc::new(store),
        clock: clock.clone(),
        events: Arc::new(Events::default()),
        invites: Arc::new(Invites::new(config.public)),
        rendezvous: Arc::new(Rendezvous::default()),
        accounts: Arc::new(Accounts::open(&config.data_dir).await.unwrap()),
        clients: Arc::new(Clients::new(config.public, config.requests_per_minute)),
        stats: Arc::new(Stats::open(dir.path(), START_MS).await.unwrap()),
        drops: Arc::new(Drops::open(&config.data_dir).await.unwrap()),
        config: Arc::new(config),
    });
    App {
        router,
        clock,
        _dir: dir,
    }
}

/// A public relay with an owner: one that takes premium keys.
async fn relay() -> App {
    app(&["--public", "--access-token", OWNER, "--stats-token", STATS]).await
}

impl App {
    async fn call(&self, method: Method, uri: &str, key: Option<&str>, body: Vec<u8>) -> Res {
        let mut req = Request::builder().method(method).uri(uri);
        if let Some(key) = key {
            req = req.header("authorization", format!("Bearer {key}"));
        }
        let res = self
            .router
            .clone()
            .oneshot(req.body(Body::from(body)).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let body = res.into_body().collect().await.unwrap().to_bytes().to_vec();
        Res { status, body }
    }

    async fn make_key(&self, spaces: u32) -> PremiumKeyMade {
        let body = format!(r#"{{"spaces":{spaces},"note":"for Anna"}}"#);
        let res = self
            .call(Method::POST, "/api/v1/admin/keys", Some(OWNER), body.into())
            .await;
        assert_eq!(res.status, StatusCode::CREATED);
        res.json()
    }

    /// Registers the space (as its first request does) and reads its limits.
    async fn limits(&self, channel: &ChannelId, key: Option<&str>) -> SpaceLimits {
        let uri = format!("/api/v1/channels/{channel}/limits");
        let res = self.call(Method::GET, &uri, key, vec![]).await;
        assert_eq!(
            res.status,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&res.body)
        );
        res.json()
    }

    async fn upgrade(&self, key: &str, channel: &ChannelId, from: Option<&ChannelId>) -> Res {
        let uri = match from {
            Some(from) => format!(
                "/api/v1/premium/spaces/{channel}?from={}",
                premium_tag(from)
            ),
            None => format!("/api/v1/premium/spaces/{channel}"),
        };
        self.call(Method::PUT, &uri, Some(key), vec![]).await
    }
}

fn space(byte: u8) -> ChannelId {
    ChannelId::from_bytes([byte; 32])
}

fn envelope(bytes: usize) -> Vec<u8> {
    let pairing = Pairing {
        channel_id: space(1),
        key: ChannelKey::from_bytes([2; 32]),
    };
    let payload = Payload::Clip(Clip {
        created_at_ms: 0,
        device_name: "test".into(),
        items: vec![ClipItem::Text("x".repeat(bytes))],
    });
    Envelope::seal(&pairing, &payload).unwrap().to_bytes()
}

#[tokio::test]
async fn only_the_owners_key_makes_lists_and_revokes_keys() {
    let app = relay().await;
    let config: ServerConfig = app
        .call(Method::GET, "/api/v1/config", None, vec![])
        .await
        .json();
    assert!(config.accounts.unwrap().premium);

    let body = br#"{"spaces":2}"#.to_vec();
    for key in [None, Some(STATS), Some("wrong"), Some("yacs_acct_guess")] {
        let res = app
            .call(Method::POST, "/api/v1/admin/keys", key, body.clone())
            .await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED, "{key:?}");
        let res = app
            .call(Method::GET, "/api/v1/admin/keys", key, vec![])
            .await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED, "{key:?}");
    }
    let bad = app
        .call(
            Method::POST,
            "/api/v1/admin/keys",
            Some(OWNER),
            br#"{"spaces":0}"#.to_vec(),
        )
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);

    let made = app.make_key(2).await;
    assert!(yacs_core::is_premium_key(&made.key));
    assert_eq!(made.info.note.as_deref(), Some("for Anna"));
    let listed: Vec<PremiumKeyInfo> = app
        .call(Method::GET, "/api/v1/admin/keys", Some(OWNER), vec![])
        .await
        .json();
    assert_eq!(listed, vec![made.info.clone()]);
    // The list never holds the key itself.
    let raw = app
        .call(Method::GET, "/api/v1/admin/keys", Some(OWNER), vec![])
        .await;
    assert!(!String::from_utf8_lossy(&raw.body).contains(&made.key));

    let uri = format!("/api/v1/admin/keys/{}", made.info.id);
    let res = app.call(Method::DELETE, &uri, Some(STATS), vec![]).await;
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);
    let revoked: PremiumKeyInfo = app
        .call(Method::DELETE, &uri, Some(OWNER), vec![])
        .await
        .json();
    assert_eq!(revoked.revoked_ms, Some(START_MS));
    let res = app
        .call(
            Method::DELETE,
            "/api/v1/admin/keys/k_nope",
            Some(OWNER),
            vec![],
        )
        .await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_relay_without_premium_has_no_premium_routes() {
    for args in [&["--public"][..], &["--access-token", OWNER][..], &[][..]] {
        let app = app(args).await;
        let res = app
            .call(Method::GET, "/api/v1/admin/keys", Some(OWNER), vec![])
            .await;
        assert_eq!(res.status, StatusCode::NOT_FOUND, "{args:?}");
        let res = app
            .call(Method::GET, "/api/v1/premium", Some("yacs_acct_x"), vec![])
            .await;
        assert_eq!(res.status, StatusCode::NOT_FOUND, "{args:?}");
        let config: ServerConfig = app
            .call(Method::GET, "/api/v1/config", None, vec![])
            .await
            .json();
        assert!(!config.accounts.unwrap().premium);
    }
}

#[tokio::test]
async fn a_key_upgrades_a_space_for_everyone_in_it_until_revoked() {
    let app = relay().await;
    let made = app.make_key(1).await;
    let channel = space(7);
    assert_eq!(app.limits(&channel, None).await.plan, Plan::Free);

    let status: PremiumStatus = app.upgrade(&made.key, &channel, None).await.json();
    assert_eq!(status.attached, vec![premium_tag(&channel)]);
    assert!(!status.ended);
    // Any member, without the key.
    let limits = app.limits(&channel, None).await;
    assert_eq!(limits.plan, Plan::Premium);
    assert_eq!(limits.max_clip_bytes, Some(5_000_000_000));
    assert_eq!(limits.daily_transfer_bytes, Some(20_000_000_000));
    // Capped by the relay's own max TTL (24 h by default).
    assert_eq!(limits.max_ttl_secs, 24 * 3600);
    let drops = limits.drops.unwrap();
    assert_eq!((drops.max_downloads, drops.max_open), (5, 10));
    assert_eq!(drops.max_bytes, Some(1_000_000_000));

    // A clip too big for the free plan.
    let clips = format!("/api/v1/channels/{channel}/clips");
    let res = app
        .call(Method::POST, &clips, None, envelope(11_000_000))
        .await;
    assert_eq!(
        res.status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&res.body)
    );

    let stats: RelayStats = app
        .call(Method::GET, "/api/v1/stats", Some(OWNER), vec![])
        .await
        .json();
    let spaces = stats.spaces.unwrap();
    assert_eq!((spaces.free, spaces.premium), (0, 1));

    let uri = format!("/api/v1/admin/keys/{}", made.info.id);
    app.call(Method::DELETE, &uri, Some(OWNER), vec![]).await;
    assert_eq!(app.limits(&channel, None).await.plan, Plan::Free);
    let res = app
        .call(Method::POST, &clips, None, envelope(11_000_000))
        .await;
    assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE);
    // Nothing was deleted.
    let listed = app.call(Method::GET, &clips, None, vec![]).await;
    assert_eq!(listed.json::<Vec<serde_json::Value>>().len(), 1);
    let status: PremiumStatus = app
        .call(Method::GET, "/api/v1/premium", Some(&made.key), vec![])
        .await
        .json();
    assert!(status.ended);
    assert_eq!(status.attached.len(), 1);
}

#[tokio::test]
async fn a_key_with_an_end_date_ends_by_itself() {
    let app = relay().await;
    let until = START_MS + 2 * DAY.as_millis() as u64;
    let body = format!(r#"{{"spaces":1,"until_ms":{until}}}"#);
    let made: PremiumKeyMade = app
        .call(Method::POST, "/api/v1/admin/keys", Some(OWNER), body.into())
        .await
        .json();
    let channel = space(3);
    app.limits(&channel, None).await;
    app.upgrade(&made.key, &channel, None).await;
    assert_eq!(app.limits(&channel, None).await.plan, Plan::Premium);
    app.clock.advance(DAY * 2);
    assert_eq!(app.limits(&channel, None).await.plan, Plan::Free);
}

#[tokio::test]
async fn a_premium_key_is_never_taken_for_the_account_key() {
    let app = relay().await;
    let made = app.make_key(1).await;
    let channel = space(4);
    // Sent with every request, as a client would with a key pasted as the
    // account key: no 401, and it upgrades nothing by itself.
    assert_eq!(app.limits(&channel, Some(&made.key)).await.plan, Plan::Free);
    let res = app
        .call(Method::GET, "/api/v1/config", Some(&made.key), vec![])
        .await;
    assert_eq!(res.status, StatusCode::OK);
    // And the account key is no premium key.
    let res = app
        .call(Method::GET, "/api/v1/premium", Some(OWNER), vec![])
        .await;
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);
    let res = app
        .call(
            Method::GET,
            "/api/v1/premium",
            Some("yacs_acct_guess"),
            vec![],
        )
        .await;
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn owners_spaces_need_no_premium_and_free_its_slot() {
    let app = relay().await;
    let made = app.make_key(1).await;
    let owners = space(5);
    assert_eq!(app.limits(&owners, Some(OWNER)).await.plan, Plan::Unlimited);
    let res = app.upgrade(&made.key, &owners, None).await;
    assert_eq!(res.status, StatusCode::CONFLICT);

    let channel = space(6);
    app.limits(&channel, None).await;
    app.upgrade(&made.key, &channel, None).await;
    // The owner's key makes it the owner's, and frees the slot.
    assert_eq!(
        app.limits(&channel, Some(OWNER)).await.plan,
        Plan::Unlimited
    );
    let status: PremiumStatus = app
        .call(Method::GET, "/api/v1/premium", Some(&made.key), vec![])
        .await
        .json();
    assert!(status.attached.is_empty());

    // A space the relay doesn't know.
    let res = app.upgrade(&made.key, &space(99), None).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn premium_moves_between_spaces_and_comes_off_again() {
    let app = relay().await;
    let made = app.make_key(1).await;
    let (a, b) = (space(10), space(11));
    app.limits(&a, None).await;
    app.limits(&b, None).await;
    app.upgrade(&made.key, &a, None).await;

    let full = app.upgrade(&made.key, &b, None).await;
    assert_eq!(full.status, StatusCode::FORBIDDEN);
    assert_eq!(full.error(), NO_PREMIUM_SLOT);

    let moved: PremiumStatus = app.upgrade(&made.key, &b, Some(&a)).await.json();
    assert_eq!(moved.attached, vec![premium_tag(&b)]);
    assert_eq!(app.limits(&a, None).await.plan, Plan::Free);
    assert_eq!(app.limits(&b, None).await.plan, Plan::Premium);

    let uri = format!("/api/v1/premium/spaces/{}", premium_tag(&b));
    let res = app
        .call(Method::DELETE, &uri, Some(&made.key), vec![])
        .await;
    assert_eq!(res.json::<PremiumStatus>().attached, Vec::<String>::new());
    assert_eq!(app.limits(&b, None).await.plan, Plan::Free);
    let res = app
        .call(Method::DELETE, &uri, Some(&made.key), vec![])
        .await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_reset_space_carries_its_premium() {
    let app = relay().await;
    let made = app.make_key(1).await;
    let (old, new) = (space(20), space(21));
    app.limits(&old, None).await;
    app.upgrade(&made.key, &old, None).await;
    app.limits(&new, None).await;

    let uri = format!("/api/v1/channels/{old}/premium/carry");
    let body = format!(r#"{{"channel":"{new}"}}"#);
    let res = app
        .call(Method::POST, &uri, None, body.clone().into())
        .await;
    assert_eq!(res.status, StatusCode::NO_CONTENT);
    assert_eq!(app.limits(&old, None).await.plan, Plan::Free);
    assert_eq!(app.limits(&new, None).await.plan, Plan::Premium);

    // From a space without premium: nothing to carry.
    let uri = format!("/api/v1/channels/{}/premium/carry", space(22));
    let body = format!(r#"{{"channel":"{}"}}"#, space(23));
    app.limits(&space(23), None).await;
    let res = app.call(Method::POST, &uri, None, body.into()).await;
    assert_eq!(res.status, StatusCode::NO_CONTENT);
    assert_eq!(app.limits(&space(23), None).await.plan, Plan::Free);
}
