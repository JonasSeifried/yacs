//! Files too big for one clip: sent and received in chunks, straight from
//! and to disk, with a progress line on stderr.

use std::fs::File;
use std::io::{BufWriter, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use yacs_client::{Client, LocalFiles, Sink};
use yacs_core::api::{ClipMeta, ServerConfig};
use yacs_core::{Clip, ClipItem, Stream, StreamFile};

use crate::human_size;

pub async fn send(
    client: &Client,
    config: &ServerConfig,
    files: Vec<(PathBuf, StreamFile)>,
    extra: Vec<ClipItem>,
    label: String,
    device_name: String,
    ttl: Option<Duration>,
) -> Result<(ClipMeta, String)> {
    let Some(chunked) = &config.chunked else {
        bail!(
            "{label} is more than this relay takes per clip ({}); relays from 0.3.0 take files of any size",
            human_size(config.inline_file_limit())
        );
    };
    let sources = LocalFiles::new(
        files
            .iter()
            .map(|(path, f)| (path.clone(), f.size))
            .collect(),
    );
    let mut stream = Stream::new(files.into_iter().map(|(_, f)| f).collect())?;
    stream.chunk_size = chunked.chunk_size();
    let clip = Clip {
        created_at_ms: crate::now_ms() as i64,
        device_name,
        items: std::iter::once(ClipItem::Stream(stream))
            .chain(extra)
            .collect(),
    };
    let line = ProgressLine::new(format!("sending {label}"));
    let sent = client
        .push_stream(
            &clip,
            sources,
            ttl,
            &|done, total| line.update(done, total),
            // Frees the relay's quota right away instead of in a day.
            async {
                let _ = tokio::signal::ctrl_c().await;
            },
        )
        .await;
    line.clear();
    Ok((sent?, label))
}

/// Like `write_files` for inline files: into `output` (a folder keeps the
/// names), or one file to a piped stdout.
/// `empty`: copied folders' empty folders, made only in an `--output` folder.
/// `fresh`: what's in that folder already is numbered around (see
/// `fresh_roots`) rather than stopping it.
pub async fn recv(
    client: &Client,
    id: &str,
    stream: &Stream,
    empty: &[String],
    output: Option<&Path>,
    fresh: bool,
) -> Result<()> {
    let files = &stream.files;
    let mut empty = empty.to_vec();
    let listing = crate::listing(files.iter().map(|f| (f.name.as_str(), f.size)));
    let targets = match (output, &files[..]) {
        (Some(dir), _) if dir.is_dir() => {
            let mut paths: Vec<Vec<String>> = files.iter().map(StreamFile::safe_path).collect();
            if fresh {
                (paths, empty) = crate::fresh_roots(dir, &paths, &empty);
            }
            Some(crate::folder_targets(dir, &paths, &empty)?)
        }
        (Some(path), [_]) => Some(vec![path.to_owned()]),
        (Some(path), _) => bail!(
            "clip has {} files; --output must be an existing folder, not {}",
            files.len(),
            path.display()
        ),
        (None, [_]) if !std::io::stdout().is_terminal() => None,
        (None, _) => bail!("clip holds {listing}; use --output FOLDER (or FILE)"),
    };

    let line = ProgressLine::new(format!("receiving {listing}"));
    let saved = targets.is_some();
    let mut sink = CliSink {
        targets: targets.unwrap_or_default(),
        current: None,
        done: Vec::new(),
    };
    let result = client
        .fetch_stream(id, stream, &mut sink, &|done, total| {
            line.update(done, total)
        })
        .await
        .map_err(anyhow::Error::from)
        .and_then(|()| sink.finish());
    line.clear();
    if let Err(e) = result {
        sink.discard();
        return Err(e);
    }
    if saved {
        for path in &sink.done {
            eprintln!("saved {}", path.display());
        }
    }
    match output {
        Some(dir) if dir.is_dir() => crate::create_empty_folders(dir, &empty),
        _ => Ok(()),
    }
}

/// Writes each file to `{target}.part`, renamed once it's complete. No
/// targets means stdout.
struct CliSink {
    targets: Vec<PathBuf>,
    current: Option<(Box<dyn Write + Send>, Option<PathBuf>)>,
    done: Vec<PathBuf>,
}

impl CliSink {
    fn part(target: &Path) -> PathBuf {
        let mut name = target.as_os_str().to_owned();
        name.push(".part");
        PathBuf::from(name)
    }

    fn finish(&mut self) -> Result<()> {
        let Some((mut out, target)) = self.current.take() else {
            return Ok(());
        };
        out.flush()?;
        drop(out);
        if let Some(target) = target {
            std::fs::rename(Self::part(&target), &target)
                .with_context(|| format!("writing {}", target.display()))?;
            self.done.push(target);
        }
        Ok(())
    }

    fn discard(&mut self) {
        if let Some((_, Some(target))) = self.current.take() {
            let _ = std::fs::remove_file(Self::part(&target));
        }
    }
}

impl Sink for CliSink {
    fn start_file(&mut self, index: usize) -> std::io::Result<()> {
        self.finish().map_err(std::io::Error::other)?;
        let out: (Box<dyn Write + Send>, Option<PathBuf>) = match self.targets.get(index) {
            Some(target) => {
                crate::create_parent(target).map_err(std::io::Error::other)?;
                let part = Self::part(target);
                // Never over a file that's there, even one received just before.
                let file = File::create_new(&part).map_err(|e| {
                    std::io::Error::new(e.kind(), format!("creating {}: {e}", part.display()))
                })?;
                (Box::new(BufWriter::new(file)), Some(target.clone()))
            }
            None => (Box::new(BufWriter::new(std::io::stdout())), None),
        };
        self.current = Some(out);
        Ok(())
    }

    fn write(&mut self, data: &[u8]) -> std::io::Result<()> {
        let (out, _) = self.current.as_mut().expect("start_file comes first");
        out.write_all(data)
    }
}

/// `sending disk.iso (4.7 GB)  42%  2.0 GB`, redrawn in place a few times a
/// second. Nothing when stderr isn't a terminal.
/// "starting…" until the first bytes move (the relay is asked, the first
/// chunk read and sealed), then the share done, and "finishing…" while the
/// relay puts the clip together.
fn progress_text(done: u64, total: u64) -> String {
    if done == 0 && total > 0 {
        "starting…".into()
    } else if done >= total {
        "finishing…".into()
    } else {
        format!("{}%  {}", done * 100 / total, human_size(done))
    }
}

struct ProgressLine {
    label: String,
    last: Mutex<Option<Instant>>,
    shown: bool,
}

impl ProgressLine {
    fn new(label: String) -> Self {
        Self {
            label,
            last: Mutex::new(None),
            shown: std::io::stderr().is_terminal(),
        }
    }

    fn update(&self, done: u64, total: u64) {
        if !self.shown {
            return;
        }
        let mut last = self.last.lock().expect("progress lock poisoned");
        if last.is_some_and(|t| t.elapsed() < Duration::from_millis(200)) && done < total {
            return;
        }
        *last = Some(Instant::now());
        eprint!("\r\x1b[2K{}  {}", self.label, progress_text(done, total));
    }

    fn clear(&self) {
        if self.shown {
            eprint!("\r\x1b[2K");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::progress_text;

    #[test]
    fn progress_says_what_happens_before_and_after_the_bytes() {
        assert_eq!(progress_text(0, 40_000_000), "starting…");
        assert_eq!(progress_text(10_000_000, 40_000_000), "25%  10.0 MB");
        assert_eq!(progress_text(40_000_000, 40_000_000), "finishing…");
        assert_eq!(progress_text(0, 0), "finishing…");
    }
}
