//! `yacs share`, `fetch` and `links`: links ("Send as link") for people
//! without YACS, who open them in a browser, or with `yacs fetch`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Local, TimeZone};
use yacs_client::{DropLink, LINKS_UNAVAILABLE, stream_of};
use yacs_core::api::DropLimits;
use yacs_core::{ChannelId, Clip, ClipItem, DropNote, DropPreview, Payload, PreviewKind};

use crate::content::{self, Content};
use crate::{Cli, big, connect, human_size, now_ms, write_clip};

/// Longest a link works unless asked: a day, or less if the plan says so.
const DEFAULT_EXPIRY: Duration = Duration::from_secs(24 * 3600);

pub struct ShareArgs {
    pub file: Option<PathBuf>,
    pub text: Option<String>,
    pub as_file: bool,
    pub downloads: u32,
    pub expires: Option<Duration>,
    /// Who the link says it's from.
    pub from: Option<String>,
}

pub async fn share(cli: &Cli, args: ShareArgs) -> Result<()> {
    let (_, client) = connect(cli)?;
    let (config, limits) = client.check().await?;
    let Some(plan) = limits.as_ref().and_then(|l| l.drops) else {
        bail!(match limits {
            Some(_) => LINKS_UNAVAILABLE,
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
                    let mut items = extra.clone();
                    let names = files.iter().map(|(_, f)| f.clone()).collect();
                    items.push(ClipItem::Stream(yacs_core::Stream::new(names)?));
                    let preview = DropPreview::of(&clip(items), args.from.clone());
                    let share = client
                        .start_share(args.downloads, expires, &what, Some(&preview))
                        .await?;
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
                    print_share(&share.url, &what, &preview, &share.created);
                    return Ok(());
                }
            }
        }
        (None, _) => {
            let (item, what) = content::from_stdin(config.inline_max(limits.as_ref()))?;
            (vec![item], what)
        }
    };
    let clip = clip(items);
    let preview = DropPreview::of(&clip, None);
    let payload = Payload::Clip(clip);
    let (share, _) = client
        .share(&payload, args.downloads, expires, &what, args.from)
        .await?;
    print_share(&share.url, &what, &preview, &share.created);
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
            human_left(plan.max_ttl_secs * 1000)
        );
    }
}

/// The link on stdout, for scripts; its terms on stderr.
fn print_share(
    url: &str,
    what: &str,
    preview: &DropPreview,
    created: &yacs_core::api::DropCreated,
) {
    println!("{url}");
    let now = now_ms();
    eprintln!(
        "{what} can be {} {}, until {} (for another {}), by anyone with the link, in a browser or with `yacs fetch`.",
        if preview.kind == PreviewKind::Text {
            "opened"
        } else {
            "downloaded"
        },
        times(created.downloads),
        when(created.expires_at_ms, now),
        // Rounded up to the second: a day just made isn't 23 h.
        human_left(created.expires_at_ms.saturating_sub(now).div_ceil(1000) * 1000)
    );
}

fn times(n: u32) -> String {
    match n {
        1 => "once".into(),
        2 => "twice".into(),
        n => format!("{n} times"),
    }
}

/// How long is left, roughly: "5 min", "5 h", "3 days"; never "1 d".
pub fn human_left(ms: u64) -> String {
    const MIN: u64 = 60_000;
    const HOUR: u64 = 60 * MIN;
    match ms {
        0..MIN => "less than a minute".into(),
        MIN..HOUR => format!("{} min", ms / MIN),
        // Up to two days in hours: "a day" would say 24 h or 47 h alike.
        HOUR..172_800_000 => format!("{} h", ms.div_ceil(HOUR).min(48)),
        _ => format!("{} days", ms / (24 * HOUR)),
    }
}

/// `at` in local time, for people: "today 23:49", "tomorrow 08:00",
/// "Thu 12 Dec, 23:49".
pub fn when(at_ms: u64, now_ms: u64) -> String {
    let local = |ms: u64| -> DateTime<Local> {
        Local
            .timestamp_millis_opt(ms as i64)
            .single()
            .unwrap_or_default()
    };
    format_when(local(at_ms), local(now_ms))
}

fn format_when<Tz: TimeZone>(at: DateTime<Tz>, now: DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let time = at.format("%H:%M");
    let days = (at.date_naive() - now.date_naive()).num_days();
    match days {
        0 => format!("today {time}"),
        1 => format!("tomorrow {time}"),
        -1 => format!("yesterday {time}"),
        _ => format!("{}, {time}", at.format("%a %-d %b")),
    }
}

/// What a link's preview says, for its recipient: "Alex sent you a text ·
/// 75 characters".
pub fn preview_summary(preview: &DropPreview) -> String {
    let who = preview.from.as_deref().unwrap_or("Someone");
    let size = human_size(preview.bytes);
    match preview.kind {
        PreviewKind::Text => {
            let chars = match preview.chars {
                1 => "1 character".to_owned(),
                n => format!("{n} characters"),
            };
            format!("{who} sent you a text · {chars}")
        }
        PreviewKind::Image => format!("{who} sent you a photo · {size}"),
        PreviewKind::Files if preview.files == 1 => format!("{who} sent you a file · {size}"),
        PreviewKind::Files => format!("{who} sent you {} files · {size}", preview.files),
        PreviewKind::Other => format!("{who} sent you something"),
    }
}

/// Downloads what a link holds; needs no space.
pub async fn fetch(link: &str, output: Option<&Path>) -> Result<()> {
    let link = DropLink::parse(link)
        .context("that isn't a link from \"Send as link\" (https://…/#drop=…)")?;
    if let Ok((_, Some(preview))) = link.status().await {
        eprintln!("{}", preview_summary(&preview));
    }
    let (reader, meta, Payload::Clip(clip)) = link.fetch().await?;
    match stream_of(&clip) {
        Some(stream) => {
            let empty = clip.empty_folders();
            big::recv(&reader, &meta.id, stream, &empty, output).await
        }
        None => write_clip(&clip, output),
    }
}

/// What a link is called where nothing says more.
pub const UNNAMED_LINK: &str = "Unnamed link";

/// The space's open links, and those opened today.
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
            None => (UNNAMED_LINK, drop.channel.as_str()),
        };
        if let Some(at) = drop.used_up_at_ms {
            println!("{label}  opened {}\n  {link}", when(at, now));
            continue;
        }
        let state = match drop.size {
            Some(size) => format!(
                "{} of {} left, {}",
                drop.downloads - drop.downloaded.min(drop.downloads),
                drop.downloads,
                human_size(size)
            ),
            None => "uploading".to_owned(),
        };
        let until = when(drop.expires_at_ms, now);
        println!("{label}  {state}  until {until}\n  {link}");
    }
    Ok(())
}

/// Stops one of the space's links, by its URL or channel.
pub async fn stop(cli: &Cli, link: &str) -> Result<()> {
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
    eprintln!("stopped: anyone who hasn't opened the link yet can't anymore");
    Ok(())
}

#[cfg(test)]
mod tests {
    use chrono::{FixedOffset, TimeZone};

    use super::*;

    #[test]
    fn times_are_said_like_people_say_them() {
        let tz = FixedOffset::east_opt(3600).unwrap();
        let now = tz.with_ymd_and_hms(2026, 12, 10, 9, 0, 0).unwrap();
        let at = |d, h, m| tz.with_ymd_and_hms(2026, 12, d, h, m, 0).unwrap();
        assert_eq!(format_when(at(10, 23, 49), now), "today 23:49");
        assert_eq!(format_when(at(11, 8, 5), now), "tomorrow 08:05");
        assert_eq!(format_when(at(17, 23, 49), now), "Thu 17 Dec, 23:49");
        assert_eq!(human_left(30_000), "less than a minute");
        assert_eq!(human_left(5 * 60_000), "5 min");
        assert_eq!(human_left(5 * 3_600_000), "5 h");
        assert_eq!(human_left(24 * 3_600_000), "24 h");
        assert_eq!(human_left(7 * 24 * 3_600_000), "7 days");
    }

    #[test]
    fn previews_say_what_was_sent() {
        let preview = |kind, files, from: Option<&str>| DropPreview {
            kind,
            bytes: 2_300_000,
            chars: 75,
            files,
            from: from.map(Into::into),
        };
        let says = |p| preview_summary(&p);
        assert_eq!(
            says(preview(PreviewKind::Text, 0, Some("Alex"))),
            "Alex sent you a text · 75 characters"
        );
        assert_eq!(
            says(preview(PreviewKind::Image, 1, None)),
            "Someone sent you a photo · 2.3 MB"
        );
        assert_eq!(
            says(preview(PreviewKind::Files, 3, None)),
            "Someone sent you 3 files · 2.3 MB"
        );
    }
}
