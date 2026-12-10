//! Starting or joining a space: a working, verified connection first, and the
//! invite link other devices join with.

use yacs_client::Client;
use yacs_client::spaces::{Space, invite_url, normalize_relay};
use yacs_core::InviteSecret;
use yacs_core::Pairing;

pub struct Connected {
    /// Normalized: trimmed, no trailing slash.
    pub relay: String,
    pub token: Option<String>,
}

/// Proves the relay is reachable and lets this device into the space,
/// registering a new one (which may take the account key). Nothing is
/// persisted here, so a failure leaves no trace.
pub async fn connect(
    relay: &str,
    token: Option<&str>,
    pairing: Pairing,
) -> Result<Connected, String> {
    let relay = normalize_relay(relay);
    let token = token
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned);
    if token.as_deref().is_some_and(yacs_core::is_premium_key) {
        return Err(
            "That's a premium key, not the relay's account key. Leave the account key empty, start the space, then use the key in its Settings: Upgrade to Premium…"
                .into(),
        );
    }
    let client = Client::new(&relay, token.clone(), pairing).map_err(|e| e.to_string())?;
    client
        .check()
        .await
        .map_err(|e| format!("couldn't connect to {relay}: {e}"))?;
    Ok(Connected { relay, token })
}

/// A new key and channel for `old`, on its relay with its account key (which
/// registers the channel, carrying premium over), under its name. Members
/// can't be removed from a space, since they have its key: resetting it and
/// inviting again is how. The old channel is cleared with `clear_old` once
/// the new one is saved.
pub async fn reset(old: &Space, token: Option<&str>) -> Result<(Space, Connected), String> {
    let pairing = Pairing::generate().map_err(|e| e.to_string())?;
    let connected = connect(&old.relay, token, pairing.clone()).await?;
    let mut space = Space::new(&old.name, &connected.relay, &pairing);
    space.extra.clone_from(&old.extra);
    Ok((space, connected))
}

/// Moves the old channel's premium, if it has any, to the reset space's
/// new one. Best effort: without it the space is free until the key's
/// holder moves premium over.
pub async fn carry_premium(old: &Space, new: &Space, token: Option<&str>) {
    let carried = async {
        let pairing = old.pairing().map_err(|e| e.to_string())?;
        let to = new.pairing().map_err(|e| e.to_string())?.channel_id;
        let client = Client::new(&old.relay, token.map(str::to_owned), pairing)
            .map_err(|e| e.to_string())?;
        client.carry_premium(&to).await.map_err(|e| e.to_string())
    };
    if let Err(e) = carried.await {
        tracing::warn!(error = %e, "can't carry premium over to the reset space");
    }
}

/// Deletes the old channel's clips after a reset, as far as the relay lets
/// it: devices still in it find it empty.
pub async fn clear_old(old: &Space, token: Option<String>) -> Result<(), String> {
    let pairing = old.pairing().map_err(|e| e.to_string())?;
    let client = Client::new(&old.relay, token, pairing).map_err(|e| e.to_string())?;
    client.clear().await.map_err(|e| e.to_string())
}

/// What "Invite a device" shows as a QR code and link: the relay's web app
/// with the invite's secret in the fragment, which browsers never send to the
/// server. Phones open it; computers and `yacs join` take it pasted.
pub struct Invite {
    pub url: String,
    /// Why other devices might not get far with this link, if there's a reason.
    pub warning: Option<String>,
}

pub fn invite(relay: &str, secret: &InviteSecret) -> Invite {
    Invite {
        url: invite_url(relay, secret),
        warning: warning(relay),
    }
}

fn warning(relay: &str) -> Option<String> {
    let parsed = url::Url::parse(relay).ok();
    let host = parsed
        .as_ref()
        .and_then(|u| u.host_str())
        .unwrap_or_default();
    let local = matches!(host, "localhost" | "[::1]") || host.starts_with("127.");
    if local {
        Some(format!(
            "Other devices can't reach {host}: it's this computer. Start the space with the relay's network address (its IP or domain) to invite other devices."
        ))
    } else if parsed.is_some_and(|u| u.scheme() == "http") {
        Some("The relay uses http://, so a phone's browser won't allow Copy and Paste or installing the app. Put it behind HTTPS (see deploy/ in the repo).".into())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::relay;

    fn pairing() -> Pairing {
        Pairing {
            channel_id: yacs_core::ChannelId::from_bytes([7; 32]),
            key: yacs_core::ChannelKey::from_bytes([9; 32]),
        }
    }

    #[test]
    fn invite_carries_the_secret_in_the_fragment() {
        let secret = InviteSecret::from_bytes([3; 32]);
        let link = invite("https://clip.example.com", &secret);
        assert_eq!(link.url, format!("https://clip.example.com/#join={secret}"));
        assert_eq!(link.warning, None);

        let link = invite("http://192.168.0.5:8080", &secret);
        assert!(link.warning.unwrap().contains("HTTPS"));

        for local in [
            "http://127.0.0.1:8080",
            "http://localhost:8080",
            "http://[::1]:8080",
        ] {
            let warning = invite(local, &secret).warning.unwrap();
            assert!(warning.contains("can't reach"), "{local}: {warning}");
        }
    }

    #[tokio::test]
    async fn connects_and_normalizes_input() {
        let (url, _data) = relay(&[]).await;
        let connected = connect(&format!("  {url}/ "), Some("  "), pairing())
            .await
            .unwrap();
        assert_eq!(connected.relay, url);
        assert_eq!(connected.token, None);
    }

    #[tokio::test]
    async fn checks_the_account_key() {
        let (url, _data) = relay(&["--access-token", "s3cret"]).await;
        let err = connect(&url, None, pairing()).await.err().unwrap();
        assert!(err.contains("account key"), "{err}");
        let err = connect(&url, Some("nope"), pairing()).await.err().unwrap();
        assert!(err.contains("account key"), "{err}");
        let ok = connect(&url, Some("s3cret"), pairing()).await.unwrap();
        assert_eq!(ok.token.as_deref(), Some("s3cret"));
        // The space is registered now: joining it needs no key.
        connect(&url, None, pairing()).await.unwrap();
    }

    #[tokio::test]
    async fn reset_makes_a_new_channel_and_clears_the_old_one() {
        let (url, _data) = relay(&["--access-token", "s3cret"]).await;
        let old_pairing = Pairing::generate().unwrap();
        connect(&url, Some("s3cret"), old_pairing.clone())
            .await
            .unwrap();
        let mut spaces = yacs_client::spaces::Spaces::default();
        spaces.add(
            Space::new("Home", &url, &Pairing::generate().unwrap()),
            None,
        );
        let old = Space::new("Anna & me", &url, &old_pairing);
        spaces.add(old.clone(), Some("s3cret".into()));
        let old_client = Client::new(&url, Some("s3cret".into()), old_pairing).unwrap();
        let payload = yacs_core::Payload::Clip(yacs_core::Clip {
            created_at_ms: 1,
            device_name: "PC".into(),
            items: vec![yacs_core::ClipItem::Text("hi".into())],
        });
        old_client.push(&payload, None).await.unwrap();

        let (new, connected) = reset(&old, spaces.token(&url)).await.unwrap();
        assert_ne!(new.channel(), old.channel());
        assert_eq!(
            (new.name.as_str(), new.relay.as_str()),
            ("Anna & me", url.as_str())
        );
        assert_eq!(connected.token.as_deref(), Some("s3cret"));
        let i = spaces.index_of(&old.id()).unwrap();
        spaces.replace(i, new.clone());
        assert_eq!(spaces.spaces[1], new);
        assert_eq!(spaces.spaces[0].name, "Home");

        clear_old(&old, Some("s3cret".into())).await.unwrap();
        assert!(old_client.list().await.unwrap().is_empty());
        // The new channel is registered: it works without the key.
        let new_client = Client::new(&url, None, new.pairing().unwrap()).unwrap();
        assert!(new_client.list().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_reset_space_keeps_its_premium_and_a_premium_key_is_no_account_key() {
        let (url, _data) = relay(&["--public", "--access-token", "s3cret"]).await;
        let new_key = yacs_core::api::NewPremiumKey {
            spaces: 1,
            note: None,
            until_ms: None,
        };
        let key = yacs_client::make_key(&url, "s3cret", &new_key)
            .await
            .unwrap()
            .key;
        let err = connect(&url, Some(&key), pairing()).await.err().unwrap();
        assert!(err.contains("premium key"), "{err}");

        let old_pairing = Pairing::generate().unwrap();
        connect(&url, None, old_pairing.clone()).await.unwrap();
        yacs_client::upgrade(&url, &key, &old_pairing.channel_id, None)
            .await
            .unwrap();
        let old = Space::new("Anna & me", &url, &old_pairing);
        let (new, _) = reset(&old, None).await.unwrap();
        carry_premium(&old, &new, None).await;
        let plan = |pairing: Pairing| {
            let url = url.clone();
            async move {
                let client = Client::new(&url, None, pairing).unwrap();
                client.limits().await.unwrap().unwrap().plan
            }
        };
        assert_eq!(
            plan(new.pairing().unwrap()).await,
            yacs_core::api::Plan::Premium
        );
        assert_eq!(plan(old_pairing).await, yacs_core::api::Plan::Free);
    }

    #[tokio::test]
    async fn reports_unusable_input() {
        let err = connect("http://127.0.0.1:1", None, pairing())
            .await
            .err()
            .unwrap();
        assert!(
            err.starts_with("couldn't connect to http://127.0.0.1:1"),
            "{err}"
        );
        let err = connect("ftp://example.com", None, pairing())
            .await
            .err()
            .unwrap();
        assert!(err.contains("http://"), "{err}");
    }
}
