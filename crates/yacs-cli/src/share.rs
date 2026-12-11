//! `yacs share`, `fetch` and `links`: links ("Send as link") for people
//! without YACS, who open them in a browser, or with `yacs fetch`.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Local, TimeZone};
use yacs_client::{DropLink, stream_of};

/// `yacs_client::LINKS_UNAVAILABLE`, pointing to the command instead of
/// Settings.
const LINKS_UNAVAILABLE_HERE: &str = "links aren't available in this space yet. On the free relay, premium spaces can create them: `yacs space upgrade` with a premium key";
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
            Some(_) => LINKS_UNAVAILABLE_HERE,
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
                    let label = note_label(&what, preview.size());
                    let share = client
                        .start_share(args.downloads, expires, &label, Some(&preview))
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
    let clip = clip(items);
    let label = note_label(&what, DropPreview::of(&clip, None).size());
    let payload = Payload::Clip(clip);
    let (share, _) = client
        .share(&payload, args.downloads, expires, &label, args.from)
        .await?;
    print_share(&share.url, &what, &share.created);
    Ok(())
}

/// What the space's devices call a link: `what` ("notes.txt (2.1 KB)")
/// without the size, which the note keeps apart for them to show once.
fn note_label(what: &str, size: Option<u64>) -> String {
    let Some(size) = size else {
        return what.to_owned();
    };
    let size = human_size(size);
    if let Some(name) = what.strip_suffix(&format!(" ({size})")) {
        return name.to_owned();
    }
    match what.strip_suffix(&format!(", {size})")) {
        // "photos (3 files)".
        Some(start) => format!("{start})"),
        None => what.to_owned(),
    }
}

/// Says when the plan cuts a request short; the relay clamps it.
fn check_request(plan: &DropLimits, downloads: u32, expires: Duration) {
    if downloads > plan.max_downloads {
        eprintln!(
            "note: links here can be opened at most {}",
            times(plan.max_downloads)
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
fn print_share(url: &str, what: &str, created: &yacs_core::api::DropCreated) {
    println!("{url}");
    let now = now_ms();
    eprintln!(
        "{what} can be opened {}, until {} (for another {}), by anyone with the link, in a browser or with `yacs fetch`.",
        times(created.downloads),
        when(created.expires_at_ms, now),
        human_left(created.expires_at_ms.saturating_sub(now))
    );
}

fn times(n: u32) -> String {
    match n {
        1 => "once".into(),
        2 => "twice".into(),
        n => format!("{n} times"),
    }
}

/// How long is left, never more than there is (but to the nearest minute,
/// so a day just made is 24 h): "5 min", "1 h 10 min", "23 h", "3 days";
/// never "1 d". Like the apps' `formatLeft`.
pub fn human_left(ms: u64) -> String {
    const MIN: u64 = 60_000;
    const HOUR: u64 = 60;
    if ms < MIN {
        return "less than a minute".into();
    }
    let min = (ms + MIN / 2) / MIN;
    match min {
        0..HOUR => format!("{min} min"),
        // Minutes only while they matter.
        HOUR..600 if !min.is_multiple_of(HOUR) => format!("{} h {} min", min / HOUR, min % HOUR),
        // Up to two days in hours: "a day" would say 24 h or 47 h alike.
        HOUR..2880 => format!("{} h", min / HOUR),
        _ => format!("{} days", min / (24 * HOUR)),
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
    let who = preview
        .from
        .as_deref()
        .map(str::trim)
        .filter(|from| !from.is_empty())
        .unwrap_or("Someone");
    let size = human_size(preview.bytes);
    match preview.kind {
        PreviewKind::Text => {
            let chars = match preview.chars {
                1 => "1 character".to_owned(),
                n => format!("{n} characters"),
            };
            format!("{who} sent you a text · {chars}")
        }
        PreviewKind::Image => format!("{who} sent you an image · {size}"),
        PreviewKind::Files if preview.files == 1 => format!("{who} sent you a file · {size}"),
        PreviewKind::Files => format!("{who} sent you {} files · {size}", preview.files),
        PreviewKind::Other => format!("{who} sent you something"),
    }
}

/// Downloads what a link holds; needs no space. With `output`, a folder
/// (made if it isn't there) to save it in: its files under their names,
/// text as `text.txt`, an image as `image.png`, each numbered next to what's
/// there already; else text, or one file or image, to stdout.
///
/// Whatever can stop it is checked before the download, which uses up an
/// open: the folder, and, from the link's free preview, what it holds.
pub async fn fetch(link: &str, output: Option<&Path>) -> Result<()> {
    let link = DropLink::parse(link)
        .context("that isn't a link from \"Send as link\" (https://…/#drop=…)")?;
    if let Some(dir) = output {
        if dir.exists() && !dir.is_dir() {
            bail!(
                "{} isn't a folder; -o takes a folder to save in",
                dir.display()
            );
        }
        std::fs::create_dir_all(dir).with_context(|| format!("making {}", dir.display()))?;
    }
    let preview = link.status().await.ok().and_then(|(_, preview)| preview);
    if let Some(preview) = &preview {
        eprintln!("{}", preview_summary(preview));
        if output.is_none() {
            let terminal = std::io::stdout().is_terminal();
            match preview.kind {
                PreviewKind::Image if terminal => {
                    bail!("it's an image; save it with -o FOLDER, or pipe it to a file")
                }
                PreviewKind::Files if terminal || preview.files > 1 => {
                    bail!("save it with -o FOLDER")
                }
                _ => {}
            }
        }
    }
    let (reader, meta, Payload::Clip(clip)) = link.fetch().await?;
    match stream_of(&clip) {
        Some(stream) => {
            let empty = clip.empty_folders();
            big::recv(&reader, &meta.id, stream, &empty, output, true).await
        }
        None => match output {
            Some(dir) => save_in(&clip, dir),
            None => to_stdout(&clip),
        },
    }
}

/// An inline clip without `-o`: like `recv`, but an image goes to a piped
/// stdout too.
fn to_stdout(clip: &Clip) -> Result<()> {
    // Text or files go as `recv` has them.
    let has_text = clip.items.iter().any(|i| {
        matches!(
            i,
            ClipItem::Text(_) | ClipItem::Html(_) | ClipItem::Rtf(_) | ClipItem::File(_)
        )
    });
    let image = clip.items.iter().find_map(|i| match i {
        ClipItem::Image(image) => Some(image),
        _ => None,
    });
    match image {
        Some(image) if !has_text && !std::io::stdout().is_terminal() => {
            Ok(std::io::stdout().lock().write_all(&image.data)?)
        }
        Some(_) if !has_text => {
            bail!("it's an image; save it with -o FOLDER, or pipe it to a file")
        }
        // Files were checked against the preview before.
        _ => write_clip(clip, None),
    }
}

/// An inline clip into the folder `dir`: its files under their names, else
/// its image or text under a name of its kind, numbered next to what's
/// there already.
fn save_in(clip: &Clip, dir: &Path) -> Result<()> {
    let files: Vec<&yacs_core::File> = clip
        .items
        .iter()
        .filter_map(|i| match i {
            ClipItem::File(file) => Some(file),
            _ => None,
        })
        .collect();
    let empty = clip.empty_folders();
    if !files.is_empty() || !empty.is_empty() {
        let paths: Vec<Vec<String>> = files.iter().map(|f| f.safe_path()).collect();
        let (paths, empty) = crate::fresh_roots(dir, &paths, &empty);
        for (file, path) in files
            .iter()
            .zip(crate::folder_targets(dir, &paths, &empty)?)
        {
            crate::create_parent(&path)?;
            crate::write_new_file(&path, &file.data)?;
            eprintln!("saved {}", path.display());
        }
        return crate::create_empty_folders(dir, &empty);
    }
    let image = clip.items.iter().find_map(|i| match i {
        ClipItem::Image(image) => Some(image),
        _ => None,
    });
    let (name, data) = match image {
        Some(image) => {
            // The sender's say: only a plain extension.
            let ext = image.mime.strip_prefix("image/").unwrap_or("png");
            let ext = match ext {
                "jpeg" => "jpg",
                "svg+xml" => "svg",
                ext if !ext.is_empty() && ext.chars().all(|c| c.is_ascii_alphanumeric()) => ext,
                _ => "png",
            };
            (format!("image.{ext}"), image.data.as_slice())
        }
        None => {
            let text = [0, 1, 2].iter().find_map(|&rank| {
                clip.items.iter().find_map(|i| match (rank, i) {
                    (0, ClipItem::Text(t)) => Some(("text.txt", t)),
                    (1, ClipItem::Html(t)) => Some(("text.html", t)),
                    (2, ClipItem::Rtf(t)) => Some(("text.rtf", t)),
                    _ => None,
                })
            });
            let (name, text) = text.context("this link holds nothing this CLI can save")?;
            (name.to_owned(), text.as_bytes())
        }
    };
    let path = crate::numbered(&name)
        .map(|n| dir.join(n))
        .find(|p| p.symlink_metadata().is_err())
        .expect("some number is free");
    crate::write_new_file(&path, data)?;
    eprintln!("saved {}", path.display());
    Ok(())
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
            // Out of bytes before every open finished, it's used up all the same.
            let what = if drop.downloaded >= drop.downloads {
                "opened"
            } else {
                "used up"
            };
            println!("{label}  {what} {}\n  {link}", when(at, now));
            continue;
        }
        // The size its note gives: the relay's is the encrypted one.
        let left = drop.downloads - drop.downloaded.min(drop.downloads);
        let state = match (drop.size, note.as_ref().and_then(|n| n.size)) {
            (None, _) => "uploading".to_owned(),
            (Some(_), Some(size)) => {
                format!("{left} of {} left, {}", drop.downloads, human_size(size))
            }
            (Some(_), None) => format!("{left} of {} left", drop.downloads),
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
        assert_eq!(human_left(61 * 60_000), "1 h 1 min");
        assert_eq!(human_left(70 * 60_000 + 20_000), "1 h 10 min");
        assert_eq!(human_left(119 * 60_000), "1 h 59 min");
        assert_eq!(human_left(10 * 3_600_000 + 59 * 60_000), "10 h");
        // A day just made, a moment ago.
        assert_eq!(human_left(24 * 3_600_000 - 900), "24 h");
        assert_eq!(human_left(24 * 3_600_000 - 5 * 60_000), "23 h");
        assert_eq!(human_left(47 * 3_600_000 + 59 * 60_000), "47 h");
        assert_eq!(human_left(7 * 24 * 3_600_000), "7 days");
    }

    #[test]
    fn link_labels_leave_the_size_to_the_note() {
        let size = Some(2_300_000);
        assert_eq!(note_label("video.mp4 (2.3 MB)", size), "video.mp4");
        assert_eq!(
            note_label("photos (3 files, 2.3 MB)", size),
            "photos (3 files)"
        );
        assert_eq!(
            note_label("photos (empty folder)", Some(0)),
            "photos (empty folder)"
        );
        assert_eq!(note_label("text (13 B)", Some(14)), "text (13 B)");
        assert_eq!(note_label("text (13 B)", None), "text (13 B)");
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
            "Someone sent you an image · 2.3 MB"
        );
        assert_eq!(
            says(preview(PreviewKind::Text, 0, Some(" "))),
            "Someone sent you a text · 75 characters"
        );
        assert_eq!(
            says(preview(PreviewKind::Files, 3, None)),
            "Someone sent you 3 files · 2.3 MB"
        );
    }
}
