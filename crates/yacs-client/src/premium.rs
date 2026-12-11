//! Premium keys: upgrading, moving and removing premium with one, and the
//! relay owner's admin routes that make and revoke them. A premium key goes
//! only to these routes, never with a space's requests (see
//! [`yacs_core::api::PremiumStatus`]).

use reqwest::{RequestBuilder, StatusCode};
use serde::de::DeserializeOwned;
use yacs_core::api::{
    CarryPremium, ErrorBody, NO_PREMIUM_SLOT, NewPremiumKey, PremiumKeyInfo, PremiumKeyMade,
    PremiumStatus,
};
use yacs_core::{ChannelId, is_premium_key};

use crate::{Client, Error, Result, open_http, relay_url};

/// Reads a premium key as given, or says what's wrong with it.
pub fn premium_key(key: &str) -> Result<String> {
    let key = key.trim();
    if !is_premium_key(key) {
        return Err(Error::Refused(format!(
            "that isn't a premium key; one starts with {}",
            yacs_core::PREMIUM_KEY_PREFIX
        )));
    }
    Ok(key.to_owned())
}

/// What `key` upgrades on `relay`.
pub async fn premium_status(relay: &str, key: &str) -> Result<PremiumStatus> {
    let url = relay_url(relay, "premium")?;
    call(open_http()?.get(url).bearer_auth(premium_key(key)?)).await
}

/// Upgrades the space `channel` with `key`, moving premium from the key's
/// space with the space id `from` if given ([`Error::NoPremiumSlot`] says to).
pub async fn upgrade(
    relay: &str,
    key: &str,
    channel: &ChannelId,
    from: Option<&str>,
) -> Result<PremiumStatus> {
    let mut url = relay_url(relay, &format!("premium/spaces/{channel}"))?;
    if let Some(from) = from {
        url.query_pairs_mut().append_pair("from", from.trim());
    }
    call(open_http()?.put(url).bearer_auth(premium_key(key)?)).await
}

/// Takes premium from the space of `key` with the space id `space_id`.
pub async fn downgrade(relay: &str, key: &str, space_id: &str) -> Result<PremiumStatus> {
    let url = relay_url(relay, &format!("premium/spaces/{}", space_id.trim()))?;
    call(open_http()?.delete(url).bearer_auth(premium_key(key)?)).await
}

/// The relay owner's: makes a premium key worth `spaces` spaces.
pub async fn make_key(
    relay: &str,
    account_key: &str,
    new: &NewPremiumKey,
) -> Result<PremiumKeyMade> {
    let url = relay_url(relay, "admin/keys")?;
    call(open_http()?.post(url).bearer_auth(account_key).json(new)).await
}

/// The relay owner's: every premium key, newest first.
pub async fn list_keys(relay: &str, account_key: &str) -> Result<Vec<PremiumKeyInfo>> {
    let url = relay_url(relay, "admin/keys")?;
    call(open_http()?.get(url).bearer_auth(account_key)).await
}

/// The relay owner's: ends the key with id `id`; its spaces are free again.
pub async fn revoke_key(relay: &str, account_key: &str, id: &str) -> Result<PremiumKeyInfo> {
    let url = relay_url(relay, &format!("admin/keys/{}", id.trim()))?;
    call(open_http()?.delete(url).bearer_auth(account_key)).await
}

async fn call<T: DeserializeOwned>(req: RequestBuilder) -> Result<T> {
    let res = req.send().await?;
    let status = res.status();
    if status.is_success() {
        return res.json().await.map_err(|_| Error::BadResponse);
    }
    Err(refusal(status, res).await)
}

/// The relay's reason, in its words, or that it takes no premium keys.
async fn refusal(status: StatusCode, res: reqwest::Response) -> Error {
    if status == StatusCode::TOO_MANY_REQUESTS
        && res.headers().contains_key(reqwest::header::RETRY_AFTER)
    {
        return Error::RateLimited;
    }
    let text = res.text().await.unwrap_or_default();
    match serde_json::from_str::<ErrorBody>(&text).map(|b| b.error) {
        Ok(message) if message == NO_PREMIUM_SLOT => Error::NoPremiumSlot,
        Ok(message) => Error::Refused(message),
        // Relays before premium: their 404 or 405 has no reason.
        Err(_) if matches!(status.as_u16(), 404 | 405) => Error::NoPremium,
        Err(_) => Error::Server {
            status: status.as_u16(),
            message: String::new(),
        },
    }
}

impl Client {
    /// After a reset: this space's new channel `to` takes this one's
    /// premium, if it has any. Best effort: a relay without premium, or a
    /// space without it, needs nothing.
    pub async fn carry_premium(&self, to: &ChannelId) -> Result<()> {
        let mut url = self.limits_url.clone();
        url.path_segments_mut()
            .expect("http(s) URLs have path segments")
            .pop()
            .extend(["premium", "carry"]);
        let body = CarryPremium {
            channel: to.to_string(),
        };
        match self.send(self.http.post(url).json(&body)).await {
            Ok(_) | Err(Error::Server { status: 404, .. }) => Ok(()),
            Err(e) => Err(e),
        }
    }
}
