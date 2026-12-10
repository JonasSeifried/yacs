//! "Send as link": a clip of a space for someone without YACS, in a link
//! of its own that the relay serves a few times (see `yacs_client::share`).

use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, State};
use yacs_client::{linked_clip, stream_of};
use yacs_core::{ChannelId, Clip, ClipItem, DropNote, DropPreview, Payload};

use super::{CmdResult, client_in};
use crate::clipboard;
use crate::clips;
use crate::state::AppState;
use crate::transfers::{self, Direction, Transfer};

/// A link just made.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedLink {
    url: String,
    expires_at_ms: u64,
    /// After the relay clamped them to the space's plan.
    downloads: u32,
    /// Big files: the link works once this upload is done.
    upload: Option<Transfer>,
}

/// One of a space's open links (or one opened today), for Settings.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkView {
    channel: String,
    created_at_ms: u64,
    expires_at_ms: u64,
    /// Once its clip is uploaded.
    uploaded: bool,
    /// What it holds, from its note: the relay only knows the sealed size.
    size: Option<u64>,
    downloads: u32,
    downloaded: u32,
    /// From the link's note, which only the space's devices can open; `None`
    /// for links made without one, or by a device whose note this can't read.
    url: Option<String>,
    label: Option<String>,
    /// When it was opened for the last time it allowed: it's used up.
    used_up_at_ms: Option<u64>,
}

/// Shares the space's clip `id` as a link that `downloads` people may
/// download within `ttl_secs` (both clamped to the plan). Small clips go
/// right away; a clip whose files travel as chunks is sealed again for the
/// link from the relay, in the background (see `transfers`), so its files
/// needn't be on this computer.
#[tauri::command]
pub async fn share_clip(
    app: AppHandle,
    state: State<'_, AppState>,
    space: String,
    id: String,
    downloads: u32,
    ttl_secs: u64,
) -> CmdResult<SharedLink> {
    let client = client_in(&state, &space)?;
    let entry = clips::load(&client.client, &state.clips, &client.space, &id)
        .await?
        .ok_or("this clip expired or was deleted")?;
    let label = link_label(&entry.clip);
    let ttl = Duration::from_secs(ttl_secs.max(1));
    // Whoever opens it sees it's from this device's name, if it was given
    // one: the host name isn't for strangers.
    let name = state.settings().device_name.clone();
    let host = gethostname::gethostname().to_string_lossy().into_owned();
    let from = (name != host).then_some(name);
    let preview = DropPreview::of(&entry.clip, from.clone());
    if let Some(stream) = stream_of(&entry.clip) {
        let total = stream.total();
        let share = client
            .client
            .start_share(downloads, ttl, &label, Some(&preview))
            .await
            .map_err(|e| e.to_string())?;
        let (url, created) = (share.url.clone(), share.created.clone());
        let channel = share.client.pairing().channel_id;
        let parent = client.client.clone();
        let clip = entry.clip.clone();
        let name = label.clone();
        let upload = transfers::start(
            &app,
            &client.space,
            Direction::Upload,
            label,
            total,
            move |reporter, cancel| async move {
                let progress = |done, total| reporter.report(done, total);
                let sent = parent
                    .share_stream(&share, &id, &clip, &progress, cancel.notified())
                    .await;
                sent.map_err(|e| match e {
                    yacs_client::Error::Cancelled => "Link stopped.".to_owned(),
                    e => format!("Sending {name} as a link failed: {e}"),
                })?;
                Ok(format!("The link to {name} works now."))
            },
        );
        let upload = match upload {
            Ok(upload) => upload,
            Err(e) => {
                let _ = client.client.revoke_drop(&channel).await;
                return Err(e);
            }
        };
        return Ok(SharedLink {
            url,
            expires_at_ms: created.expires_at_ms,
            downloads: created.downloads,
            upload: Some(upload),
        });
    }
    let payload = Payload::Clip(linked_clip(&entry.clip).map_err(|e| e.to_string())?);
    let (share, _) = client
        .client
        .share(&payload, downloads, ttl, &label, from)
        .await
        .map_err(|e| e.to_string())?;
    Ok(SharedLink {
        url: share.url,
        expires_at_ms: share.created.expires_at_ms,
        downloads: share.created.downloads,
        upload: None,
    })
}

/// The space's open links, and those opened today, newest first, with
/// what their notes say.
#[tauri::command]
pub async fn list_links(state: State<'_, AppState>, space: String) -> CmdResult<Vec<LinkView>> {
    let client = client_in(&state, &space)?;
    let drops = client
        .client
        .list_drops()
        .await
        .map_err(|e| e.to_string())?;
    let pairing = client.client.pairing();
    Ok(drops
        .into_iter()
        .map(|drop| {
            let note = drop.note.as_deref().and_then(|note| {
                let channel: ChannelId = drop.channel.parse().ok()?;
                DropNote::open(note, pairing, &channel).ok()
            });
            let (url, label, size) = note.map_or((None, None, None), |n| {
                (Some(n.link.clone()), Some(n.label.clone()), n.size)
            });
            LinkView {
                channel: drop.channel,
                created_at_ms: drop.created_at_ms,
                expires_at_ms: drop.expires_at_ms,
                uploaded: drop.size.is_some(),
                size,
                downloads: drop.downloads,
                downloaded: drop.downloaded,
                url,
                label,
                used_up_at_ms: drop.used_up_at_ms,
            }
        })
        .collect())
}

/// Stops one of the space's links: nobody who hasn't opened it yet can.
#[tauri::command]
pub async fn revoke_link(
    state: State<'_, AppState>,
    space: String,
    channel: String,
) -> CmdResult<()> {
    let client = client_in(&state, &space)?;
    let channel: ChannelId = channel.parse().map_err(|_| "that's not a link")?;
    client
        .client
        .revoke_drop(&channel)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Puts a link on the clipboard, as plain text.
#[tauri::command]
pub async fn copy_link(url: String) -> CmdResult<()> {
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err("that's not a link".into());
    }
    tauri::async_runtime::spawn_blocking(move || clipboard::write(&[ClipItem::Text(url)]))
        .await
        .map_err(|e| e.to_string())?
}

/// What the space's other devices see for a link: its files' names, the
/// start of its text, or what kind of clip it is.
fn link_label(clip: &Clip) -> String {
    let names: Vec<&str> = clip
        .items
        .iter()
        .flat_map(|item| match item {
            ClipItem::File(file) => vec![file.name.as_str()],
            ClipItem::Stream(stream) => stream.files.iter().map(|f| f.name.as_str()).collect(),
            _ => Vec::new(),
        })
        .collect();
    if !names.is_empty() {
        return transfers::label(names.iter().copied());
    }
    let text = clip.items.iter().find_map(|item| match item {
        ClipItem::Text(text) => Some(text),
        _ => None,
    });
    if let Some(text) = text {
        let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let cut: String = line.chars().take(60).collect();
        if !cut.is_empty() {
            return if cut.len() < line.len() {
                format!("{cut}…")
            } else {
                cut
            };
        }
    }
    if clip.items.iter().any(|i| matches!(i, ClipItem::Image(_))) {
        return "Image".into();
    }
    "Formatted text".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(items: Vec<ClipItem>) -> Clip {
        Clip {
            created_at_ms: 1,
            device_name: "Mac".into(),
            items,
        }
    }

    #[test]
    fn labels_say_what_a_link_holds() {
        assert_eq!(
            link_label(&clip(vec![ClipItem::Text("  hello\n world ".into())])),
            "hello world"
        );
        let long = "a".repeat(70);
        assert_eq!(
            link_label(&clip(vec![ClipItem::Text(long)])),
            format!("{}…", "a".repeat(60))
        );
        assert_eq!(
            link_label(&clip(vec![ClipItem::Html("<b>x</b>".into())])),
            "Formatted text"
        );
    }
}
