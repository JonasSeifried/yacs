//! Premium keys against a real public relay on a random local port.

use std::sync::Arc;

use clap::Parser;
use tempfile::TempDir;
use yacs_client::{Client, Error};
use yacs_core::api::{NewPremiumKey, Plan};
use yacs_core::{Pairing, premium_tag};
use yacs_server::{Config, SystemClock};

const OWNER: &str = "owner-s3cret";

async fn relay(args: &[&str]) -> (String, TempDir) {
    let data = TempDir::new().unwrap();
    let dir = data.path().to_str().unwrap().to_owned();
    let argv = ["yacs-server", "--data-dir", &dir];
    let config = Config::try_parse_from(argv.iter().chain(args))
        .unwrap()
        .validate()
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        yacs_server::run(
            listener,
            config,
            Arc::new(SystemClock),
            std::future::pending(),
        )
        .await
        .unwrap();
    });
    (url, data)
}

async fn space(relay: &str, token: Option<&str>) -> Client {
    let client = Client::new(
        relay,
        token.map(str::to_owned),
        Pairing::generate().unwrap(),
    )
    .unwrap();
    client.check().await.unwrap();
    client
}

#[tokio::test]
async fn the_owner_makes_a_key_and_its_holder_upgrades_moves_and_resets() {
    let (url, _data) = relay(&["--public", "--access-token", OWNER]).await;
    let new = NewPremiumKey {
        spaces: 1,
        note: Some("Anna".into()),
        until_ms: None,
    };
    assert!(matches!(
        yacs_client::make_key(&url, "wrong", &new).await,
        Err(Error::Refused(_))
    ));
    let made = yacs_client::make_key(&url, OWNER, &new).await.unwrap();
    assert_eq!(
        yacs_client::list_keys(&url, OWNER).await.unwrap()[0].id,
        made.info.id
    );

    // A premium key pasted as the account key: the space still works.
    let a = space(&url, Some(&made.key)).await;
    let b = space(&url, None).await;
    let (a_id, b_id) = (a.pairing().channel_id, b.pairing().channel_id);
    yacs_client::upgrade(&url, &made.key, &a_id, None)
        .await
        .unwrap();
    assert_eq!(a.limits().await.unwrap().unwrap().plan, Plan::Premium);

    let full = yacs_client::upgrade(&url, &made.key, &b_id, None).await;
    assert!(matches!(full, Err(Error::NoPremiumSlot)), "{full:?}");
    let tag = premium_tag(&a_id);
    let moved = yacs_client::upgrade(&url, &made.key, &b_id, Some(&tag))
        .await
        .unwrap();
    assert_eq!(moved.attached, vec![premium_tag(&b_id)]);
    assert_eq!(b.limits().await.unwrap().unwrap().plan, Plan::Premium);

    // Reset: a new channel takes the old one's premium.
    let reset = space(&url, None).await;
    b.carry_premium(&reset.pairing().channel_id).await.unwrap();
    assert_eq!(b.limits().await.unwrap().unwrap().plan, Plan::Free);
    assert_eq!(reset.limits().await.unwrap().unwrap().plan, Plan::Premium);
    // Nothing to carry: fine too.
    b.carry_premium(&a_id).await.unwrap();

    let status = yacs_client::premium_status(&url, &made.key).await.unwrap();
    let tag = &status.attached[0];
    yacs_client::downgrade(&url, &made.key, tag).await.unwrap();
    assert_eq!(reset.limits().await.unwrap().unwrap().plan, Plan::Free);

    let revoked = yacs_client::revoke_key(&url, OWNER, &made.info.id)
        .await
        .unwrap();
    assert!(revoked.revoked_ms.is_some());
    assert!(
        yacs_client::premium_status(&url, &made.key)
            .await
            .unwrap()
            .ended
    );

    assert!(matches!(
        yacs_client::premium_status(&url, "s3cret").await,
        Err(Error::Refused(_))
    ));
}

#[tokio::test]
async fn a_relay_without_premium_says_so() {
    let (url, _data) = relay(&[]).await;
    let a = space(&url, None).await;
    let key = yacs_core::new_premium_key().unwrap();
    let res = yacs_client::upgrade(&url, &key, &a.pairing().channel_id, None).await;
    assert!(matches!(res, Err(Error::Refused(_))), "{res:?}");
    // A reset on it carries nothing, and doesn't fail.
    let b = space(&url, None).await;
    a.carry_premium(&b.pairing().channel_id).await.unwrap();
}
