//! Premium keys: worth N spaces on a public relay. Whoever holds one
//! upgrades a space, and everyone in it gets the premium plan without the
//! key. The relay stores only a key's hash, and names the spaces a key
//! holds by [`premium_tag`], never by channel id.

use core::fmt::Write as _;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};

use crate::error::Result;
use crate::pairing::ChannelId;

/// Every premium key starts with this, so clients and relays tell it from
/// the relay's account key, which it must never be sent as.
pub const PREMIUM_KEY_PREFIX: &str = "yacs_acct_";
/// Bound into every tag.
const TAG_PREFIX: &[u8] = b"yacs-premium-tag";
/// Bytes of SHA-256 a tag keeps.
const TAG_BYTES: usize = 8;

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

/// How a premium key's spaces are named to whoever holds the key: 16 hex
/// characters. Every device of a space can work it out; nobody can get the
/// channel id back from it, which would let them clear the space.
pub fn premium_tag(channel: &ChannelId) -> String {
    let digest = Sha256::new()
        .chain_update(TAG_PREFIX)
        .chain_update(channel.as_bytes())
        .finalize();
    let mut tag = String::with_capacity(TAG_BYTES * 2);
    for byte in &digest[..TAG_BYTES] {
        let _ = write!(tag, "{byte:02x}");
    }
    tag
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

    #[test]
    fn a_tag_is_stable_and_short() {
        let channel = ChannelId::from_bytes([7; 32]);
        let tag = premium_tag(&channel);
        assert_eq!(tag.len(), 16);
        assert_eq!(tag, premium_tag(&channel));
        assert_ne!(tag, premium_tag(&ChannelId::from_bytes([8; 32])));
        // Pinned: every client has to compute the same one.
        assert_eq!(tag, "c1b00b6ecf3eb804");
    }
}
