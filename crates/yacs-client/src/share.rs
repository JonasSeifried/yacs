//! "Send as link": a clip for someone without YACS, in a throwaway channel
//! of its own (see `yacs_core::DropSecret`) that the relay serves read-only,
//! a few times, to whoever has the link.
//!
//! The space that sends it registers it first (and pays for its transfer),
//! with a preview sealed for the link; then it's uploaded like any clip,
//! inline or in chunks, by a [`Client`] of its own that holds the link's
//! write token, and the space can list and stop its links.

use std::time::Duration;

use reqwest::header;
use yacs_core::api::{
    ClipMeta, CreateDrop, DropCreated, DropInfo, DropKind, DropStatus, NO_DROPS_ON_PLAN,
};
use yacs_core::{ChannelId, Clip, ClipItem, DropNote, DropPreview, DropSecret, Payload, Stream};

use crate::chunks::{Progress, stream_of};

use crate::spaces::{drop_url, normalize_relay};
use crate::{Client, Error, Result};

/// A link being made: register it with [`Client::start_share`], send its
/// clip with [`client`](Self::client), then hand out [`url`](Self::url).
pub struct Share {
    pub secret: DropSecret,
    /// `https://relay/#drop=v1.<secret>`.
    pub url: String,
    pub created: DropCreated,
    /// The link's own channel, to upload its clip with ([`Client::push`] or
    /// [`Client::push_stream`]), with its write token. Its TTL is the link's.
    pub client: Client,
}

impl std::fmt::Debug for Share {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Share")
            .field("created", &self.created)
            .finish_non_exhaustive()
    }
}

impl Client {
    /// Registers a new link of this space, allowing `downloads` within
    /// `ttl` (both clamped to the space's plan), with a note only the
    /// space's devices can read (its URL, `label` and the size `preview`
    /// gives) and `preview` for whoever opens it.
    pub async fn start_share(
        &self,
        downloads: u32,
        ttl: Duration,
        label: &str,
        preview: Option<&DropPreview>,
    ) -> Result<Share> {
        let secret = DropSecret::generate()?;
        let pairing = secret.pairing();
        let url = drop_url(self.relay(), &secret);
        let note = DropNote {
            link: url.clone(),
            label: label.to_owned(),
            size: preview.and_then(DropPreview::size),
        }
        .seal(self.pairing(), &pairing.channel_id)?;
        let preview = preview.map(|p| p.seal(&pairing)).transpose()?;
        let created = self
            .create_drop(&pairing.channel_id, downloads, ttl, Some(note), preview)
            .await?;
        let token = Some(created.write_token.clone());
        let client = Client::new(self.relay(), token, pairing)?;
        Ok(Share {
            secret,
            url,
            created,
            client,
        })
    }

    /// A link to `payload`, sent in one piece (see [`start_share`](Self::start_share)),
    /// its preview saying what it holds and, if given, who it's `from`.
    /// If sending fails, the link is stopped.
    pub async fn share(
        &self,
        payload: &Payload,
        downloads: u32,
        ttl: Duration,
        label: &str,
        from: Option<String>,
    ) -> Result<(Share, ClipMeta)> {
        let Payload::Clip(clip) = payload;
        let preview = DropPreview::of(clip, from);
        let share = self
            .start_share(downloads, ttl, label, Some(&preview))
            .await?;
        match share.client.push(payload, None).await {
            Ok(meta) => Ok((share, meta)),
            Err(e) => {
                let _ = self.revoke_drop(&share.client.pairing().channel_id).await;
                Err(e)
            }
        }
    }

    /// Uploads this space's chunked clip `id` (`clip`) to the link `share`,
    /// chunk by chunk from the relay: each is opened with the space's key and
    /// sealed again with the link's, so the files needn't be on this device.
    /// The link's clip names no device. If it fails or `cancel` resolves,
    /// the link is taken back.
    pub async fn share_stream(
        &self,
        share: &Share,
        id: &str,
        clip: &Clip,
        progress: Progress<'_>,
        cancel: impl Future<Output = ()>,
    ) -> Result<ClipMeta> {
        let sent = async {
            let stream = stream_of(clip).ok_or(yacs_core::Error::Malformed)?;
            let source = self.relayed_chunks(id, stream)?;
            let linked = linked_clip(clip)?;
            share
                .client
                .push_stream(&linked, source, None, progress, cancel)
                .await
        }
        .await;
        if sent.is_err() {
            let _ = self.revoke_drop(&share.client.pairing().channel_id).await;
        }
        sent
    }

    /// `POST …/drops`; see [`CreateDrop`].
    pub async fn create_drop(
        &self,
        drop: &ChannelId,
        downloads: u32,
        ttl: Duration,
        note: Option<String>,
        preview: Option<String>,
    ) -> Result<DropCreated> {
        let body = CreateDrop {
            kind: DropKind::OneWay,
            channel: drop.to_string(),
            downloads,
            ttl_secs: ttl.as_secs().max(1),
            note,
            preview,
        };
        let req = self
            .http
            .post(self.drops_url.clone())
            .header(header::CONTENT_TYPE, "application/json")
            .body(serde_json::to_vec(&body).map_err(|_| Error::BadResponse)?);
        let res = self.send(req).await.map_err(no_links)?;
        res.json().await.map_err(|_| Error::BadResponse)
    }

    /// The space's open links, and those used up today, newest first.
    pub async fn list_drops(&self) -> Result<Vec<DropInfo>> {
        let res = self
            .send(self.http.get(self.drops_url.clone()))
            .await
            .map_err(no_links)?;
        res.json().await.map_err(|_| Error::BadResponse)
    }

    /// Stops one of the space's links. Returns whether it was open.
    pub async fn revoke_drop(&self, drop: &ChannelId) -> Result<bool> {
        let mut url = self.drops_url.clone();
        url.path_segments_mut()
            .expect("http(s) URLs have path segments")
            .push(&drop.to_string());
        match self.send(self.http.delete(url)).await {
            Ok(_) => Ok(true),
            Err(Error::Server { status: 404, .. }) => Ok(false),
            Err(e) => Err(e),
        }
    }
}

/// `clip` as a link carries it: no device name, made now, and its files'
/// stream with a salt of its own (the same chunks and names).
pub fn linked_clip(clip: &Clip) -> Result<Clip> {
    let items = clip
        .items
        .iter()
        .map(|item| match item {
            ClipItem::Stream(stream) => Ok(ClipItem::Stream(Stream {
                salt: Stream::new(Vec::new())?.salt,
                ..stream.clone()
            })),
            item => Ok(item.clone()),
        })
        .collect::<std::result::Result<_, yacs_core::Error>>()?;
    let created_at_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    Ok(Clip {
        created_at_ms,
        device_name: String::new(),
        items,
    })
}

/// What every app says when a space may not make links.
pub const LINKS_UNAVAILABLE: &str = "Links aren't available in this space yet. On the free relay, premium spaces can create them (Settings: Upgrade to Premium…).";

/// Relays before links answer 404 or 405; a plan without them, 403 saying
/// so. Any other refusal is in the relay's words.
fn no_links(e: Error) -> Error {
    match e {
        Error::Server {
            status: 404 | 405, ..
        } => Error::NoLinks("this relay is too old for links; it needs 0.9 or later".into()),
        Error::Server {
            status: 403,
            message,
        } if message == NO_DROPS_ON_PLAN => Error::NoLinks(LINKS_UNAVAILABLE.into()),
        e => e,
    }
}

/// What a link made with "Send as link" holds: the relay and the secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropLink {
    pub relay: String,
    pub secret: DropSecret,
}

impl DropLink {
    /// `None` if `input` isn't such a link.
    pub fn parse(input: &str) -> Option<Self> {
        let mut url = url::Url::parse(input.trim()).ok()?;
        if !matches!(url.scheme(), "http" | "https") {
            return None;
        }
        let fragment = url.fragment().unwrap_or_default().to_owned();
        let secret = url::form_urlencoded::parse(fragment.as_bytes())
            .find(|(key, _)| key == "drop")
            .and_then(|(_, value)| value.parse().ok())?;
        url.set_fragment(None);
        Some(Self {
            relay: normalize_relay(url.as_str()),
            secret,
        })
    }

    /// A [`Client`] that reads the link (see [`Client::drop_reader`]).
    pub fn reader(&self) -> Result<Client> {
        Client::drop_reader(&self.relay, self.secret.pairing())
    }

    /// What the link holds, before downloading anything (free): its terms,
    /// and its preview if the sender left one that opens.
    pub async fn status(&self) -> Result<(DropStatus, Option<DropPreview>)> {
        let status = self.reader()?.drop_status().await.map_err(no_such_link)?;
        let preview = status
            .preview
            .as_deref()
            .and_then(|p| DropPreview::open(p, &self.secret.pairing()).ok());
        Ok((status, preview))
    }

    /// The link's clip: `None` if it's not uploaded yet. Fetching it counts
    /// against the link's downloads.
    pub async fn fetch(&self) -> Result<(Client, ClipMeta, Payload)> {
        let reader = self.reader()?;
        let clips = reader.list().await.map_err(no_such_link)?;
        let meta = clips.into_iter().next().ok_or(Error::NoSuchLink)?;
        let (meta, payload) = reader
            .get(&meta.id)
            .await
            .map_err(no_such_link)?
            .ok_or(Error::NoSuchLink)?;
        Ok((reader, meta, payload))
    }
}

fn no_such_link(e: Error) -> Error {
    match e {
        Error::Server { status: 404, .. } => Error::NoSuchLink,
        e => e,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_plan_without_links_says_so() {
        let refused = |message: &str| Error::Server {
            status: 403,
            message: message.into(),
        };
        assert!(matches!(
            no_links(refused(NO_DROPS_ON_PLAN)),
            Error::NoLinks(m) if m == LINKS_UNAVAILABLE
        ));
        // A self-hosted relay's own reason stays its own.
        assert!(matches!(
            no_links(refused("only the owner's spaces")),
            Error::Server { status: 403, message } if message == "only the owner's spaces"
        ));
        assert!(matches!(
            no_links(Error::Server { status: 405, message: String::new() }),
            Error::NoLinks(m) if m.contains("too old")
        ));
    }

    #[test]
    fn links_round_trip() {
        let secret = DropSecret::generate().unwrap();
        let url = drop_url("https://clip.example.com/yacs/", &secret);
        assert_eq!(url, format!("https://clip.example.com/yacs/#drop={secret}"));
        assert_eq!(
            DropLink::parse(&format!(" {url}\n")),
            Some(DropLink {
                relay: "https://clip.example.com/yacs".into(),
                secret,
            })
        );
        for bad in [
            "v1.abc",
            "https://clip.example.com/",
            "https://clip.example.com/#drop=v1.nope",
            "https://clip.example.com/#join=v2.AAAA",
            "ftp://clip.example.com/#drop=v1.AAAA",
        ] {
            assert_eq!(DropLink::parse(bad), None, "{bad}");
        }
    }
}
