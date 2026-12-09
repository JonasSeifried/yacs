//! `yacs share`, `fetch`, `links` and `unshare`: links ("Send as link") for
//! people without YACS, who open them in a browser, or with `yacs fetch`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use yacs_client::{DropLink, stream_of};
use yacs_core::api::DropLimits;
use yacs_core::{ChannelId, Clip, DropNote, Payload};

use crate::content::{self, Content};
use crate::{Cli, big, connect, human_duration, human_size, now_ms, write_clip};

/// Longest a link works unless asked: a day, or less if the plan says so.
const DEFAULT_EXPIRY: Duration = Duration::from_secs(24 * 3600);

pub struct ShareArgs {
    pub file: Option<PathBuf>,
    pub text: Option<String>,
    pub as_file: bool,
    pub downloads: u32,
    pub expires: Option<Duration>,
}

pub async fn share(cli: &Cli, args: ShareArgs) -> Result<()> {
    let (_, client) = connect(cli)?;
    let (config, limits) = client.check().await?;
    let Some(plan) = limits.as_ref().and_then(|l| l.drops) else {
        bail!(match limits {
            Some(_) => "links aren't available on this plan",
            None => "this relay is too old for links; it needs 0.9 or later",
        });
    };
    let expires = args.expires.unwrap_or(DEFAULT_EXPIRY);
    check_request(&plan, args.downloads, expires);
    // No device name: the recipient isn't in the space.
    let clip = |items| Clip {
        created_at_ms: now_ms() as i64,
        device_name: String::new(),
        items,
    };
    let (items, what) = match (args.text, args.file) {
        (Some(text), _) => {
            let (item, what) = content::from_text(text);
            (vec![item], what)
        }
        (None, Some(path)) if path != Path::new("-") => {
            match content::from_file(&path, args.as_file, config.inline_file_limit())? {
                Content::Inline(items, what) => (items, what),
                Content::Big(files, extra, what) => {
                    let share = client.start_share(args.downloads, expires, &what).await?;
                    let sent = big::send(
                        &share.client,
                        &config,
                        files,
                        extra,
                        what,
                        String::new(),
                        None,
                    )
                    .await;
                    if sent.is_err() {
                        let _ = client.revoke_drop(&share.client.pairing().channel_id).await;
                    }
                    let (_, what) = sent?;
                    print_share(&share.url, &what, &share.created);
                    return Ok(());
                }
            }
        }
        (None, _) => {
            let (item, what) = content::from_stdin(config.inline_max(limits.as_ref()))?;
            (vec![item], what)
        }
    };
    let payload = Payload::Clip(clip(items));
    let (share, _) = client
        .share(&payload, args.downloads, expires, &what)
        .await?;
    print_share(&share.url, &what, &share.created);
    Ok(())
}

/// Says when the plan cuts a request short; the relay clamps it.
fn check_request(plan: &DropLimits, downloads: u32, expires: Duration) {
    if downloads > plan.max_downloads {
        eprintln!(
            "note: links here allow at most {} downloads",
            plan.max_downloads
        );
    }
    if expires.as_secs() > plan.max_ttl_secs {
        eprintln!(
            "note: links here work for at most {}",
            human_duration(plan.max_ttl_secs * 1000)
        );
    }
}

/// The link on stdout, for scripts; its terms on stderr.
fn print_share(url: &str, what: &str, created: &yacs_core::api::DropCreated) {
    println!("{url}");
    let downloads = match created.downloads {
        1 => "once".to_owned(),
        n => format!("{n} times"),
    };
    eprintln!(
        "{what} can be downloaded {downloads} within {}, by anyone with the link, in a browser or with `yacs fetch`.",
        // Rounded up to the second: a day just made isn't 23h.
        human_duration(
            created
                .expires_at_ms
                .saturating_sub(now_ms())
                .div_ceil(1000)
                * 1000
        )
    );
}

/// Downloads what a link holds; needs no space.
pub async fn fetch(link: &str, output: Option<&Path>) -> Result<()> {
    let link = DropLink::parse(link)
        .context("that isn't a link from \"Send as link\" (https://…/#drop=…)")?;
    let (reader, meta, Payload::Clip(clip)) = link.fetch().await?;
    match stream_of(&clip) {
        Some(stream) => {
            let empty = clip.empty_folders();
            big::recv(&reader, &meta.id, stream, &empty, output).await
        }
        None => write_clip(&clip, output),
    }
}

/// The space's open links.
pub async fn links(cli: &Cli) -> Result<()> {
    let (_, client) = connect(cli)?;
    let drops = client.list_drops().await?;
    if drops.is_empty() {
        eprintln!("no open links");
        return Ok(());
    }
    let now = now_ms();
    for drop in drops {
        let note = drop.note.as_deref().and_then(|note| {
            let channel: ChannelId = drop.channel.parse().ok()?;
            DropNote::open(note, client.pairing(), &channel).ok()
        });
        let (label, link) = match &note {
            Some(note) => (note.label.as_str(), note.link.as_str()),
            None => ("(made elsewhere)", drop.channel.as_str()),
        };
        let state = match drop.size {
            Some(size) => format!(
                "{}/{} downloads, {}",
                drop.downloaded,
                drop.downloads,
                human_size(size)
            ),
            None => "uploading".to_owned(),
        };
        let left = human_duration(drop.expires_at_ms.saturating_sub(now));
        println!("{label}  {state}  ends in {left}\n  {link}");
    }
    Ok(())
}

/// Takes one of the space's links back, by its URL or channel.
pub async fn unshare(cli: &Cli, link: &str) -> Result<()> {
    let (_, client) = connect(cli)?;
    let channel = match DropLink::parse(link) {
        Some(link) => link.secret.pairing().channel_id,
        None => link
            .trim()
            .parse()
            .context("that isn't a link from `yacs share` or `yacs links`")?,
    };
    if !client.revoke_drop(&channel).await? {
        bail!("this space has no open link like that");
    }
    eprintln!("taken back: the link doesn't work anymore");
    Ok(())
}
