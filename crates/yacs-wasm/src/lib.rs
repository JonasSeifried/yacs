//! `yacs-core` for the PWA. The browser only ever sees opaque envelopes and
//! plaintext clips; keys stay inside this module's memory except when a
//! pairing is exported with `secret()` to be stored.
//!
//! Clips cross into JS through serde, so a clip looks like
//! `{ created_at_ms, device_name, items: [{ Text: "…" }, { Image: { mime, data: Uint8Array } }] }`.
//! Big files are a `{ Stream: { salt: Uint8Array, chunk_size, files: [{ name, mime, size }] } }`
//! item, whose chunks a [`WasmStreamCipher`] seals and opens one at a time.

use serde::Serialize;
use wasm_bindgen::prelude::*;
use yacs_core::{
    ChannelId, Clip, ClipItem, Code, CodeInviter, CodeJoiner, CodeKey, DropNote, DropPreview,
    DropSecret, Envelope, Invite, InviteSecret, Payload, Stream, StreamCipher, StreamFile,
};

#[wasm_bindgen(js_name = Pairing)]
pub struct WasmPairing(yacs_core::Pairing);

#[wasm_bindgen(js_class = Pairing)]
impl WasmPairing {
    /// A new space with a random key.
    pub fn generate() -> Result<WasmPairing, JsError> {
        Ok(Self(yacs_core::Pairing::generate()?))
    }

    /// From `secret()` or a pairing link: instant.
    #[wasm_bindgen(js_name = fromSecret)]
    pub fn from_secret(secret: &str) -> Result<WasmPairing, JsError> {
        Ok(Self(yacs_core::Pairing::from_secret(secret)?))
    }

    /// For API paths. Not secret from the relay, but don't publish it.
    #[wasm_bindgen(getter, js_name = channelId)]
    pub fn channel_id(&self) -> String {
        self.0.channel_id.to_string()
    }

    /// The space's id, which isn't a credential
    /// (`yacs_core::ChannelId::space_id`); a premium key's spaces are named
    /// by it.
    #[wasm_bindgen(getter, js_name = spaceId)]
    pub fn space_id(&self) -> String {
        self.0.channel_id.space_id()
    }

    /// Channel id and key, to store the space.
    pub fn secret(&self) -> String {
        self.0.to_secret()
    }

    /// Encrypt a clip into envelope bytes, ready to POST.
    pub fn seal(&self, clip: JsValue) -> Result<Vec<u8>, JsError> {
        let clip: Clip = serde_wasm_bindgen::from_value(clip)?;
        Ok(Envelope::seal(&self.0, &Payload::Clip(clip))?.to_bytes())
    }

    /// Decrypt envelope bytes as fetched from the relay. Items of kinds newer
    /// than this build (`ClipItem::Ext`) are left out: the web app's types
    /// know only the others. Copied folders' empty folders come as the
    /// clip's `empty_folders` instead (paths named like the files).
    pub fn open(&self, envelope: &[u8]) -> Result<JsValue, JsError> {
        let Payload::Clip(mut clip) = Envelope::from_bytes(envelope)?.open(&self.0)?;
        let empty_folders = clip.empty_folders();
        clip.items.retain(|item| !matches!(item, ClipItem::Ext(_)));
        let opened = Opened {
            created_at_ms: clip.created_at_ms,
            device_name: clip.device_name,
            items: clip.items,
            empty_folders,
        };
        Ok(serde_wasm_bindgen::to_value(&opened)?)
    }

    /// A new one-time invite to this space: `{ secret, slot, sealed }`. PUT
    /// `sealed` to the relay under `slot`; the link carries `secret`.
    pub fn invite(
        &self,
        space_name: &str,
        inviter: &str,
        token: Option<String>,
    ) -> Result<JsValue, JsError> {
        let secret = InviteSecret::generate()?;
        let invite = Invite::new(space_name, inviter, token.as_deref(), &self.0);
        let sealed = NewInvite {
            secret: secret.to_string(),
            slot: secret.slot().to_string(),
            sealed: secret.seal(&invite)?,
        };
        Ok(serde_wasm_bindgen::to_value(&sealed)?)
    }

    /// A note for one of this space's links (`drops` in the relay's
    /// `POST …/drops`), which only the space's devices can open; `size` is
    /// what it holds, in bytes (the preview's `bytes`), if known.
    #[wasm_bindgen(js_name = sealDropNote)]
    pub fn seal_drop_note(
        &self,
        drop: &str,
        link: &str,
        label: &str,
        size: Option<f64>,
    ) -> Result<String, JsError> {
        let drop: ChannelId = drop.parse()?;
        let note = DropNote {
            link: link.to_owned(),
            label: label.to_owned(),
            size: size
                .filter(|s| s.is_finite() && *s >= 0.0)
                .map(|s| s as u64),
        };
        Ok(note.seal(&self.0, &drop)?)
    }

    /// `{ link, label, size }` from a link's note, as the relay lists it
    /// (`size` null when the note doesn't say).
    #[wasm_bindgen(js_name = openDropNote)]
    pub fn open_drop_note(&self, drop: &str, note: &str) -> Result<JsValue, JsError> {
        let drop: ChannelId = drop.parse()?;
        let note = DropNote::open(note, &self.0, &drop)?;
        let opened = OpenedNote {
            link: note.link.clone(),
            label: note.label.clone(),
            // A JS number holds it exactly up to 2^53 (and serde_wasm_bindgen
            // refuses more): a bigger one, from a buggy or hostile device,
            // is no size rather than a link that can't be listed.
            size: note.size.filter(|s| *s < 1 << 53),
        };
        Ok(serde_wasm_bindgen::to_value(&opened)?)
    }

    /// For a link's own channel (`Pairing.fromSecret(dropSpace(secret))`, or
    /// `newDrop().space`): `preview` (`{ kind, bytes, chars, files, from }`)
    /// sealed for whoever has the link (`preview` in `POST …/drops`).
    #[wasm_bindgen(js_name = sealDropPreview)]
    pub fn seal_drop_preview(&self, preview: JsValue) -> Result<String, JsError> {
        let preview: DropPreview = serde_wasm_bindgen::from_value(preview)?;
        Ok(preview.seal(&self.0)?)
    }

    /// The link's preview from its status (`GET /api/v1/drops/{drop}`).
    #[wasm_bindgen(js_name = openDropPreview)]
    pub fn open_drop_preview(&self, sealed: &str) -> Result<JsValue, JsError> {
        let preview = DropPreview::open(sealed, &self.0)?;
        Ok(serde_wasm_bindgen::to_value(&preview)?)
    }

    /// For a clip's `Stream` item: seals the chunks to upload, or opens the
    /// downloaded ones.
    #[wasm_bindgen(js_name = streamCipher)]
    pub fn stream_cipher(&self, stream: JsValue) -> Result<WasmStreamCipher, JsError> {
        let stream: Stream = serde_wasm_bindgen::from_value(stream)?;
        Ok(WasmStreamCipher(stream.cipher(&self.0)?))
    }
}

#[derive(Serialize)]
struct NewInvite {
    secret: String,
    slot: String,
    #[serde(with = "serde_bytes")]
    sealed: Vec<u8>,
}

#[derive(Serialize)]
struct OpenedNote {
    link: String,
    label: String,
    size: Option<u64>,
}

/// A new link: `{ secret, space, channelId }`. The link carries `secret`;
/// `space` is the drop's own channel for `Pairing.fromSecret`, to send its
/// clip with; `channelId` registers it (`POST …/drops`).
#[derive(Serialize)]
struct NewDrop {
    secret: String,
    space: String,
    #[serde(rename = "channelId")]
    channel_id: String,
}

/// A [`Clip`] for JS, see `open`.
#[derive(Serialize)]
struct Opened {
    created_at_ms: i64,
    device_name: String,
    items: Vec<ClipItem>,
    empty_folders: Vec<String>,
}

/// What a taken invite holds: `{ space, name, inviter, token }`, `space`
/// being the space's secret for `Pairing.fromSecret`.
#[derive(Serialize)]
struct OpenedInvite {
    space: String,
    name: String,
    inviter: String,
    token: Option<String>,
}

/// Joining with a typed code (see `yacs_core::code`): read `a/0` from the
/// relay's rendezvous at `nameplate`, write `answer(…)` to `b/0`, then open
/// what arrives in `a/1`.
#[wasm_bindgen(js_name = CodeJoiner)]
pub struct WasmCodeJoiner {
    joiner: Option<CodeJoiner>,
    key: Option<CodeKey>,
    nameplate: u16,
}

#[wasm_bindgen(js_class = CodeJoiner)]
impl WasmCodeJoiner {
    /// Throws if `code` isn't a code.
    #[wasm_bindgen(constructor)]
    pub fn new(code: &str) -> Result<WasmCodeJoiner, JsError> {
        let code: Code = code.parse()?;
        Ok(Self {
            joiner: Some(CodeJoiner::start(&code)),
            key: None,
            nameplate: code.nameplate(),
        })
    }

    #[wasm_bindgen(getter)]
    pub fn nameplate(&self) -> u16 {
        self.nameplate
    }

    /// The answer to the inviter's message; call it once.
    pub fn answer(&mut self, message: &[u8], device_name: &str) -> Result<Vec<u8>, JsError> {
        let joiner = self
            .joiner
            .take()
            .ok_or_else(|| JsError::new("already answered"))?;
        let (answer, key) = joiner.answer(message, device_name)?;
        self.key = Some(key);
        Ok(answer)
    }

    /// The invite from `a/1`, like `openInvite`. Throws if the code was wrong.
    #[wasm_bindgen(js_name = openInvite)]
    pub fn open_invite(&self, sealed: &[u8]) -> Result<JsValue, JsError> {
        let key = self
            .key
            .as_ref()
            .ok_or_else(|| JsError::new("answer first"))?;
        opened(&key.open_invite(sealed)?)
    }
}

/// Showing a code for another device to type (see `yacs_core::code`): POST
/// `message` to the space's rendezvous, show `code(nameplate)`, read `b/0`,
/// `finish(…)` with it, then PUT `sealInvite(…)` to `a/1`.
#[wasm_bindgen(js_name = CodeInviter)]
pub struct WasmCodeInviter {
    inviter: Option<CodeInviter>,
    message: Vec<u8>,
    key: Option<CodeKey>,
}

#[wasm_bindgen(js_class = CodeInviter)]
impl WasmCodeInviter {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Result<WasmCodeInviter, JsError> {
        let (inviter, message) = CodeInviter::start()?;
        Ok(Self {
            inviter: Some(inviter),
            message,
            key: None,
        })
    }

    /// For `a/0`, which opens the rendezvous.
    #[wasm_bindgen(getter)]
    pub fn message(&self) -> Vec<u8> {
        self.message.clone()
    }

    /// What to show, e.g. `7-tulip-apple`, once the relay said the nameplate.
    pub fn code(&self, nameplate: u16) -> Result<String, JsError> {
        let inviter = self
            .inviter
            .as_ref()
            .ok_or_else(|| JsError::new("already finished"))?;
        Ok(inviter.code(nameplate).to_string())
    }

    /// The answer from `b/0`; returns the joining device's name. Throws if
    /// they typed a wrong code, which uses this one up.
    pub fn finish(&mut self, nameplate: u16, answer: &[u8]) -> Result<String, JsError> {
        let inviter = self
            .inviter
            .take()
            .ok_or_else(|| JsError::new("already finished"))?;
        let (device, key) = inviter.finish(nameplate, answer)?;
        self.key = Some(key);
        Ok(device)
    }

    /// The invite to `space` for `a/1`.
    #[wasm_bindgen(js_name = sealInvite)]
    pub fn seal_invite(
        &self,
        space: &WasmPairing,
        space_name: &str,
        inviter: &str,
        token: Option<String>,
    ) -> Result<Vec<u8>, JsError> {
        let key = self
            .key
            .as_ref()
            .ok_or_else(|| JsError::new("finish first"))?;
        let invite = Invite::new(space_name, inviter, token.as_deref(), &space.0);
        Ok(key.seal_invite(&invite)?)
    }
}

/// `text` as a QR code, an SVG document (dark on white, for any camera).
#[wasm_bindgen(js_name = qrSvg)]
pub fn qr_svg(text: &str) -> Result<String, JsError> {
    let code = qrcode::QrCode::new(text).map_err(|e| JsError::new(&e.to_string()))?;
    Ok(code
        .render::<qrcode::render::svg::Color>()
        .min_dimensions(240, 240)
        .quiet_zone(true)
        .build())
}

fn opened(invite: &Invite) -> Result<JsValue, JsError> {
    let opened = OpenedInvite {
        space: invite.pairing().to_secret(),
        name: invite.space_name.clone(),
        inviter: invite.inviter.clone(),
        token: invite.token.clone(),
    };
    Ok(serde_wasm_bindgen::to_value(&opened)?)
}

/// Where the relay keeps the invite behind `secret` (from a `#join=` link).
#[wasm_bindgen(js_name = inviteSlot)]
pub fn invite_slot(secret: &str) -> Result<String, JsError> {
    Ok(secret.parse::<InviteSecret>()?.slot().to_string())
}

/// Opens the sealed invite fetched from the relay.
#[wasm_bindgen(js_name = openInvite)]
pub fn open_invite(secret: &str, sealed: &[u8]) -> Result<JsValue, JsError> {
    opened(&secret.parse::<InviteSecret>()?.open(sealed)?)
}

/// A new link to send something with, see [`NewDrop`].
#[wasm_bindgen(js_name = newDrop)]
pub fn new_drop() -> Result<JsValue, JsError> {
    let secret = DropSecret::generate()?;
    let pairing = secret.pairing();
    let made = NewDrop {
        secret: secret.to_string(),
        space: pairing.to_secret(),
        channel_id: pairing.channel_id.to_string(),
    };
    Ok(serde_wasm_bindgen::to_value(&made)?)
}

/// The drop's channel behind `secret` (from a `#drop=` link), as a space
/// secret for `Pairing.fromSecret`, to read its clip with.
#[wasm_bindgen(js_name = dropSpace)]
pub fn drop_space(secret: &str) -> Result<String, JsError> {
    Ok(secret.parse::<DropSecret>()?.pairing().to_secret())
}

/// A new `Stream` item for `files` (`[{ name, mime, size }]`, in the order
/// their bytes follow each other), with a fresh salt.
#[wasm_bindgen(js_name = newStream)]
pub fn new_stream(files: JsValue, chunk_size: u32) -> Result<JsValue, JsError> {
    let files: Vec<StreamFile> = serde_wasm_bindgen::from_value(files)?;
    let mut stream = Stream::new(files)?;
    stream.chunk_size = chunk_size;
    Ok(serde_wasm_bindgen::to_value(&stream)?)
}

#[wasm_bindgen(js_name = StreamCipher)]
pub struct WasmStreamCipher(StreamCipher);

#[wasm_bindgen(js_class = StreamCipher)]
impl WasmStreamCipher {
    /// Chunk `index` (exactly its plaintext length) to upload. Seal each
    /// chunk once: sealing it again with other bytes would reuse a nonce.
    pub fn seal(&self, index: u32, chunk: Vec<u8>) -> Result<Vec<u8>, JsError> {
        Ok(self.0.seal(index.into(), chunk)?)
    }

    /// Chunk `index` as downloaded, decrypted. Throws if it was tampered
    /// with, reordered or cut short.
    pub fn open(&self, index: u32, chunk: Vec<u8>) -> Result<Vec<u8>, JsError> {
        Ok(self.0.open(index.into(), chunk)?)
    }
}
