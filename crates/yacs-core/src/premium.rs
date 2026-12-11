//! Premium keys: worth N spaces on a public relay. Whoever holds one
//! upgrades a space, and everyone in it gets the premium plan without the
//! key. The relay stores only a key's hash, and names the spaces a key
//! holds by their [space id](crate::ChannelId::space_id), never by channel id.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use crate::error::Result;

/// Every premium key starts with this, so clients and relays tell it from
/// the relay's account key, which it must never be sent as.
pub const PREMIUM_KEY_PREFIX: &str = "yacs_acct_";

/// A new premium key: the prefix and 32 random bytes, base64url.
pub fn new_premium_key() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| crate::Error::Rng)?;
    let mut key = String::from(PREMIUM_KEY_PREFIX);
    key.push_str(&URL_SAFE_NO_PAD.encode(bytes));
    Ok(key)
}

/// Looks like a premium key (whether or not any relay knows it).
pub fn is_premium_key(key: &str) -> bool {
    key.trim().starts_with(PREMIUM_KEY_PREFIX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_new_each_time_and_look_like_keys() {
        let a = new_premium_key().unwrap();
        let b = new_premium_key().unwrap();
        assert_ne!(a, b);
        assert!(is_premium_key(&a));
        assert_eq!(a.len(), PREMIUM_KEY_PREFIX.len() + 43);
        assert!(!is_premium_key("s3cret"));
    }
}
