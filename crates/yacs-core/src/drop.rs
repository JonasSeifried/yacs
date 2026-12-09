//! Drops ("Send as link"): a clip for someone without YACS, in a throwaway
//! channel of its own that the relay serves a few times, read-only.
//!
//! ```text
//! secret (32 random bytes, only in the link: https://relay/#drop=v1.<secret>)
//! secret ── Pairing::from_root ── the drop's channel id and key
//! ```
//!
//! The drop is an ordinary channel with an ordinary key, so its clip is
//! sealed like any other ([`crate::Envelope`], [`crate::Stream`]): bound to
//! the drop's channel id, it can't be replayed into the sender's space.
//!
//! The sender's space can keep a [`DropNote`] with each drop it made, sealed
//! under its own key, so its other devices can list, copy and revoke the
//! space's open links.

use core::fmt;
use core::str::FromStr;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use zeroize::Zeroize;

use crate::error::{Error, Result};
use crate::pairing::{ChannelId, Pairing};
use crate::sealed;

/// In the link, before the secret.
const SECRET_PREFIX: &str = "v1.";
pub const HKDF_INFO_DROP_NOTE: &[u8] = b"yacs/v1/drop-note";
/// Bound into every sealed note, with the drop's channel id.
const NOTE_AAD_PREFIX: &[u8] = b"yacs/v1/drop-note";
/// Longest sealed note the relay keeps, base64url included.
pub const MAX_DROP_NOTE: usize = 1024;

/// What a link carries. Anyone who has it can download the drop, as often
/// as the sender allowed.
#[derive(Clone, PartialEq, Eq)]
pub struct DropSecret([u8; 32]);

impl DropSecret {
    pub fn generate() -> Result<Self> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|_| Error::Rng)?;
        Ok(Self(bytes))
    }

    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The drop's channel id and key.
    pub fn pairing(&self) -> Pairing {
        Pairing::from_root(&self.0)
    }
}

impl Drop for DropSecret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl fmt::Debug for DropSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DropSecret(<redacted>)")
    }
}

/// `v1.<secret>`, base64url: the part of the link after `#drop=`.
impl fmt::Display for DropSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{SECRET_PREFIX}{}", URL_SAFE_NO_PAD.encode(self.0))
    }
}

impl FromStr for DropSecret {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        let encoded = s.strip_prefix(SECRET_PREFIX).ok_or(Error::InvalidDrop)?;
        let mut bytes = URL_SAFE_NO_PAD
            .decode(encoded)
            .map_err(|_| Error::InvalidDrop)?;
        let secret = <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| Error::InvalidDrop);
        bytes.zeroize();
        Ok(Self(secret?))
    }
}

/// What the sender's space remembers of a drop, readable by its members
/// only: the link (so another device can copy it again) and a label (a file
/// name, say) to tell the links apart. The relay keeps it sealed next to the
/// drop and hands it back in the space's list of drops.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropNote {
    pub link: String,
    pub label: String,
}

impl DropNote {
    /// Sealed under the space's key, bound to the drop's channel, as
    /// base64url for the relay's JSON.
    pub fn seal(&self, space: &Pairing, drop: &ChannelId) -> Result<String> {
        let mut plaintext = postcard::to_allocvec(self).map_err(|_| Error::Malformed)?;
        let sealed = sealed::seal(&note_key(space), &note_aad(drop), &plaintext);
        plaintext.zeroize();
        Ok(URL_SAFE_NO_PAD.encode(sealed?))
    }

    pub fn open(sealed: &str, space: &Pairing, drop: &ChannelId) -> Result<Self> {
        let sealed = URL_SAFE_NO_PAD
            .decode(sealed)
            .map_err(|_| Error::Malformed)?;
        let mut plaintext = sealed::open(&note_key(space), &note_aad(drop), &sealed)?;
        let note = postcard::from_bytes(&plaintext).map_err(|_| Error::Malformed);
        plaintext.zeroize();
        note
    }
}

impl Drop for DropNote {
    fn drop(&mut self) {
        self.link.zeroize();
    }
}

impl fmt::Debug for DropNote {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DropNote")
            .field("label", &self.label)
            .finish_non_exhaustive()
    }
}

fn note_key(space: &Pairing) -> [u8; 32] {
    let mut out = [0u8; 32];
    Hkdf::<Sha256>::new(None, space.key.as_bytes())
        .expand(HKDF_INFO_DROP_NOTE, &mut out)
        .expect("32 bytes is a valid HKDF-SHA256 output length");
    out
}

fn note_aad(drop: &ChannelId) -> Vec<u8> {
    [NOTE_AAD_PREFIX, drop.as_bytes()].concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Clip, ClipItem, Envelope, Payload};

    #[test]
    fn secret_round_trips_through_strings() {
        let secret = DropSecret::generate().unwrap();
        let s = secret.to_string();
        assert_eq!(s.len(), 3 + 43);
        assert_eq!(s.parse::<DropSecret>(), Ok(secret.clone()));
        for bad in ["", "v1.", "v2.AAAA", &s[3..], &format!("{s}A"), "v1.!!"] {
            assert_eq!(bad.parse::<DropSecret>(), Err(Error::InvalidDrop), "{bad}");
        }
        assert_eq!(format!("{secret:?}"), "DropSecret(<redacted>)");
    }

    #[test]
    fn a_drop_is_a_channel_of_its_own() {
        let secret = DropSecret::from_bytes([3; 32]);
        assert_eq!(secret.pairing(), Pairing::from_root(&[3; 32]));
        assert_ne!(
            secret.pairing().channel_id,
            DropSecret::from_bytes([4; 32]).pairing().channel_id
        );
    }

    /// A clip sealed for the drop doesn't open in the space that sent it,
    /// nor the other way round.
    #[test]
    fn clips_stay_in_their_channel() {
        let space = Pairing::from_root(&[1; 32]);
        let drop = DropSecret::from_bytes([2; 32]).pairing();
        let payload = Payload::Clip(Clip {
            created_at_ms: 1,
            device_name: String::new(),
            items: vec![ClipItem::Text("hi".into())],
        });
        let sealed = Envelope::seal(&drop, &payload).unwrap().to_bytes();
        let envelope = Envelope::from_bytes(&sealed).unwrap();
        assert_eq!(envelope.open(&drop).unwrap(), payload);
        let relabeled = Pairing {
            channel_id: space.channel_id,
            key: drop.key.clone(),
        };
        assert_eq!(envelope.open(&relabeled), Err(Error::Decrypt));
    }

    #[test]
    fn notes_open_in_their_space_for_their_drop_only() {
        let space = Pairing::from_root(&[1; 32]);
        let drop = DropSecret::from_bytes([2; 32]).pairing().channel_id;
        let note = DropNote {
            link: "https://relay/#drop=v1.secret".into(),
            label: "photos.zip".into(),
        };
        let sealed = note.seal(&space, &drop).unwrap();
        assert!(sealed.len() < MAX_DROP_NOTE);
        assert_eq!(DropNote::open(&sealed, &space, &drop), Ok(note.clone()));
        assert_ne!(sealed, note.seal(&space, &drop).unwrap(), "fresh nonce");

        let other = DropSecret::from_bytes([3; 32]).pairing().channel_id;
        assert_eq!(DropNote::open(&sealed, &space, &other), Err(Error::Decrypt));
        let stranger = Pairing::from_root(&[9; 32]);
        assert_eq!(
            DropNote::open(&sealed, &stranger, &drop),
            Err(Error::Decrypt)
        );
        assert_eq!(DropNote::open("!", &space, &drop), Err(Error::Malformed));
        assert!(!format!("{note:?}").contains("secret"));
    }
}
