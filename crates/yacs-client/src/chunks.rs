//! Big files as chunks: uploaded a few at a time (from disk, or from another
//! clip on the relay) and downloaded in order, so no more than a few chunks
//! are ever in memory.

use std::convert::Infallible;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use futures_util::{StreamExt, TryStreamExt, stream};
use http_body::{Frame, SizeHint};
use reqwest::StatusCode;
use yacs_core::api::{ClipMeta, ENVELOPE_CONTENT_TYPE, UploadCreated};
use yacs_core::{CHUNK_TAG_LEN, Clip, ClipItem, Envelope, Payload, Stream, StreamCipher};

use crate::{Client, Error, Result};

/// Chunks on the wire at once, each way.
const IN_FLIGHT: usize = 3;
/// Attempts per chunk before the transfer fails. With the backoff below
/// that's about a minute of trying.
const ATTEMPTS: u32 = 6;
const BACKOFF_MIN: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(20);
/// One chunk over a slow connection (4 MiB at 100 kB/s is 40 s).
const CHUNK_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// How often progress is reported while bytes move.
const PROGRESS_EVERY: Duration = Duration::from_millis(100);
/// Pieces an upload's chunk is handed to the connection in, counted as they go.
const PIECE: usize = 64 * 1024;

/// Called with the plaintext bytes done and the total: `(0, total)` before
/// any byte moved, then as bytes cross the network (a few times a second),
/// and `(total, total)` once all are through.
pub type Progress<'a> = &'a (dyn Fn(u64, u64) + Send + Sync);

/// The bytes of a transfer that crossed the network so far, counted as they
/// go rather than per finished chunk: with 4 MiB chunks, a few in flight at
/// once, a slow connection would show nothing for long and then jump.
/// Counted in sealed bytes, reported as the same share of the plaintext.
#[derive(Debug)]
struct Tally {
    sealed: u64,
    total: u64,
    moved: AtomicU64,
}

impl Tally {
    fn new(stream: &Stream) -> Self {
        Self {
            sealed: stream.sealed_len(),
            total: stream.total(),
            moved: AtomicU64::new(0),
        }
    }

    fn add(&self, n: u64) {
        self.moved.fetch_add(n, Ordering::Relaxed);
    }

    /// What a failed attempt had counted: it goes again.
    fn take_back(&self, n: u64) {
        self.moved.fetch_sub(n, Ordering::Relaxed);
    }

    /// Plaintext bytes done, never more than the total.
    fn done(&self) -> u64 {
        let moved = self.moved.load(Ordering::Relaxed).min(self.sealed);
        match self.sealed {
            0 => 0,
            sealed => (u128::from(moved) * u128::from(self.total) / u128::from(sealed)) as u64,
        }
    }

    /// Runs `work`, reporting this tally a few times a second meanwhile.
    async fn report<T>(&self, progress: Progress<'_>, work: impl Future<Output = T>) -> T {
        progress(0, self.total);
        let mut work = std::pin::pin!(work);
        let mut tick = tokio::time::interval(PROGRESS_EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut reported = 0;
        loop {
            tokio::select! {
                result = &mut work => return result,
                _ = tick.tick() => {
                    let done = self.done();
                    if done != reported {
                        reported = done;
                        progress(done, self.total);
                    }
                }
            }
        }
    }
}

/// A sealed chunk as a request body, counted into a [`Tally`] a piece at a
/// time as the connection takes it.
struct Metered {
    data: Bytes,
    at: usize,
    attempt: Arc<Attempt>,
}

/// One try at sending a chunk: what it counted into the tally, until it
/// failed. The body may still be polled after that (HTTP/2 sends it from
/// another task), and must count no more then, or the retry counts twice.
struct Attempt {
    tally: Arc<Tally>,
    /// None once it failed.
    sent: std::sync::Mutex<Option<u64>>,
}

impl Attempt {
    fn new(tally: Arc<Tally>) -> Arc<Self> {
        Arc::new(Self {
            tally,
            sent: std::sync::Mutex::new(Some(0)),
        })
    }

    fn count(&self, n: u64) {
        if let Some(sent) = &mut *self.sent.lock().expect("attempt lock poisoned") {
            *sent += n;
            self.tally.add(n);
        }
    }

    /// Takes back what it counted; nothing more counts after this.
    fn failed(&self) {
        if let Some(sent) = self.sent.lock().expect("attempt lock poisoned").take() {
            self.tally.take_back(sent);
        }
    }
}

impl http_body::Body for Metered {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<std::result::Result<Frame<Bytes>, Infallible>>> {
        if self.at >= self.data.len() {
            return Poll::Ready(None);
        }
        let end = (self.at + PIECE).min(self.data.len());
        let piece = self.data.slice(self.at..end);
        self.at = end;
        self.attempt.count(piece.len() as u64);
        Poll::Ready(Some(Ok(Frame::data(piece))))
    }

    fn is_end_stream(&self) -> bool {
        self.at >= self.data.len()
    }

    /// Exact, so the request has a `content-length` rather than chunked
    /// encoding.
    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact((self.data.len() - self.at) as u64)
    }
}

/// Where an upload's plaintext comes from, a chunk at a time.
pub trait ChunkSource: Send + Sync {
    /// Chunk `index` of `stream`: [`Stream::chunk_len`] bytes from where
    /// the chunk starts in the stream.
    fn chunk(&self, stream: &Stream, index: u64) -> impl Future<Output = Result<Vec<u8>>> + Send;
}

/// The files of a [`Stream`], on disk, in stream order.
pub struct LocalFiles(Arc<Vec<(PathBuf, u64)>>);

impl LocalFiles {
    /// Each path with the size the stream announces for it.
    pub fn new(files: Vec<(PathBuf, u64)>) -> Self {
        Self(Arc::new(files))
    }

    /// `len` bytes of the concatenated files, from `offset`, with room for
    /// the tag. Blocking.
    #[cfg(test)]
    fn read(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        read_files(&self.0, offset, len)
    }
}

impl ChunkSource for LocalFiles {
    async fn chunk(&self, stream: &Stream, index: u64) -> Result<Vec<u8>> {
        let offset = index * u64::from(stream.chunk_size);
        let len = stream.chunk_len(index);
        let files = self.0.clone();
        tokio::task::spawn_blocking(move || read_files(&files, offset, len))
            .await
            .map_err(|e| Error::Io(io::Error::other(e)))?
            .map_err(Error::from)
    }
}

/// The chunks of a clip already on the relay, opened with its own key: to
/// upload its files again under another key (a link to it, see
/// `Client::share_stream`) without the files themselves, which may be on
/// another device. Each chunk read is a download of it.
pub struct RelayedChunks<'a> {
    client: &'a Client,
    id: String,
    cipher: Arc<StreamCipher>,
}

impl Client {
    /// The chunks of this space's clip `id`, whose `Stream` item is `stream`.
    pub fn relayed_chunks(&self, id: &str, stream: &Stream) -> Result<RelayedChunks<'_>> {
        Ok(RelayedChunks {
            client: self,
            id: id.to_owned(),
            cipher: Arc::new(stream.cipher(&self.pairing)?),
        })
    }
}

impl ChunkSource for RelayedChunks<'_> {
    async fn chunk(&self, stream: &Stream, index: u64) -> Result<Vec<u8>> {
        if stream.chunk_size != self.cipher.stream().chunk_size
            || stream.total() != self.cipher.stream().total()
        {
            return Err(yacs_core::Error::Malformed.into());
        }
        let sealed = self
            .client
            .fetch_chunk(&self.id, self.cipher.stream(), index, None)
            .await?;
        let cipher = self.cipher.clone();
        tokio::task::spawn_blocking(move || cipher.open(index, sealed))
            .await
            .map_err(|e| Error::Io(io::Error::other(e)))?
            .map_err(Error::from)
    }
}

/// See [`LocalFiles::read`].
fn read_files(files: &[(PathBuf, u64)], mut offset: u64, len: usize) -> io::Result<Vec<u8>> {
    let mut out = Vec::with_capacity(len + CHUNK_TAG_LEN);
    out.resize(len, 0);
    let mut filled = 0;
    for (path, size) in files {
        if filled == len {
            break;
        }
        if offset >= *size {
            offset -= size;
            continue;
        }
        let take = (len - filled).min((size - offset) as usize);
        let mut file = File::open(path)?;
        file.seek(SeekFrom::Start(offset))?;
        file.read_exact(&mut out[filled..filled + take])
            .map_err(|e| match e.kind() {
                io::ErrorKind::UnexpectedEof => io::Error::other(format!(
                    "{} got shorter while it was being sent",
                    path.display()
                )),
                _ => e,
            })?;
        filled += take;
        offset = 0;
    }
    if filled < len {
        return Err(io::Error::other("the files are shorter than announced"));
    }
    Ok(out)
}

/// Where downloaded files go. Gets every file of the stream in order:
/// `start_file`, then its bytes (none for an empty file).
pub trait Sink {
    fn start_file(&mut self, index: usize) -> io::Result<()>;
    fn write(&mut self, data: &[u8]) -> io::Result<()>;
}

/// The clip's [`Stream`], if its files travel as chunks.
pub fn stream_of(clip: &Clip) -> Option<&Stream> {
    clip.items.iter().find_map(|item| match item {
        ClipItem::Stream(stream) => Some(stream),
        _ => None,
    })
}

impl Client {
    /// Encrypt and upload a clip whose [`Stream`] item's files are read from
    /// `files`. Only relays with [`ServerConfig::chunked`] take this.
    /// Resolving `cancel` stops it with [`Error::Cancelled`].
    ///
    /// [`ServerConfig::chunked`]: yacs_core::api::ServerConfig::chunked
    pub async fn push_stream(
        &self,
        clip: &Clip,
        files: impl ChunkSource,
        ttl: Option<Duration>,
        progress: Progress<'_>,
        cancel: impl Future<Output = ()>,
    ) -> Result<ClipMeta> {
        let stream = stream_of(clip).ok_or(yacs_core::Error::Malformed)?;
        let cipher = Arc::new(stream.cipher(&self.pairing)?);
        let header = Envelope::seal(&self.pairing, &Payload::Clip(clip.clone()))?.to_bytes();
        let chunk_size = u64::from(stream.chunk_size) + CHUNK_TAG_LEN as u64;
        let mut query = vec![("length", stream.sealed_len()), ("chunk_size", chunk_size)];
        if let Some(ttl) = ttl {
            query.push(("ttl", ttl.as_secs().max(1)));
        }
        let req = self
            .http
            .post(self.uploads_url.clone())
            .query(&query)
            .header(reqwest::header::CONTENT_TYPE, ENVELOPE_CONTENT_TYPE)
            .body(header);
        let res = self.send(req).await?;
        let id = res
            .json::<UploadCreated>()
            .await
            .map_err(|_| Error::BadResponse)?
            .id;

        let result = tokio::select! {
            result = self.upload_chunks(&id, cipher, &files, progress) => result,
            () = cancel => Err(Error::Cancelled),
        };
        let result = match result {
            // Retried like the chunks, or one bad gateway loses all of them.
            // Safe: the relay makes the clip once, and answers a retry after
            // that with the same clip (relays before 0.7.2: no such upload).
            Ok(()) => {
                let url = self.upload_url(&id, &["complete"]);
                retry(|| async {
                    let res = self.send(self.http.post(url.clone())).await?;
                    res.json().await.map_err(|_| Error::BadResponse)
                })
                .await
            }
            Err(e) => Err(e),
        };
        if result.is_err() {
            // Frees the relay's quota now rather than in a day.
            let _ = self.send(self.http.delete(self.upload_url(&id, &[]))).await;
        }
        result
    }

    async fn upload_chunks(
        &self,
        id: &str,
        cipher: Arc<StreamCipher>,
        files: &impl ChunkSource,
        progress: Progress<'_>,
    ) -> Result<()> {
        let stream = cipher.stream();
        let tally = Arc::new(Tally::new(stream));
        let chunks = stream::iter(0..stream.chunk_count())
            .map(|index| {
                let cipher = cipher.clone();
                let tally = tally.clone();
                let url = self.upload_url(id, &["chunks", &index.to_string()]);
                async move {
                    let plaintext = files.chunk(cipher.stream(), index).await?;
                    // Sealed once and kept for retries: sealing the chunk
                    // again could reuse its nonce for changed data.
                    let sealed = tokio::task::spawn_blocking(move || {
                        cipher.seal(index, plaintext).map_err(Error::from)
                    })
                    .await
                    .map_err(|e| Error::Io(io::Error::other(e)))??;
                    let body = Bytes::from(sealed);
                    retry(|| {
                        let attempt = Attempt::new(tally.clone());
                        let metered = Metered {
                            data: body.clone(),
                            at: 0,
                            attempt: attempt.clone(),
                        };
                        let req = self
                            .stream_http
                            .put(url.clone())
                            .timeout(CHUNK_TIMEOUT)
                            .header(reqwest::header::CONTENT_TYPE, ENVELOPE_CONTENT_TYPE)
                            .body(reqwest::Body::wrap(metered));
                        async move {
                            let result = self.send(req).await.map(drop);
                            if result.is_err() {
                                attempt.failed();
                            }
                            result
                        }
                    })
                    .await
                }
            })
            .buffer_unordered(IN_FLIGHT)
            .try_collect::<()>();
        tally.report(progress, chunks).await?;
        progress(tally.total, tally.total);
        Ok(())
    }

    /// Download and decrypt a chunked clip's files into `sink`, in order.
    pub async fn fetch_stream(
        &self,
        id: &str,
        stream: &Stream,
        sink: &mut (dyn Sink + Send),
        progress: Progress<'_>,
    ) -> Result<()> {
        let cipher = Arc::new(stream.cipher(&self.pairing)?);
        let tally = Tally::new(stream);
        let total = tally.total;
        let tally = &tally;
        let chunks = std::pin::pin!(
            stream::iter(0..stream.chunk_count())
                .map(|index| {
                    let cipher = cipher.clone();
                    async move {
                        let sealed = self.fetch_chunk(id, stream, index, Some(tally)).await?;
                        tokio::task::spawn_blocking(move || cipher.open(index, sealed))
                            .await
                            .map_err(|e| Error::Io(io::Error::other(e)))?
                            .map_err(Error::from)
                    }
                })
                .buffered(IN_FLIGHT)
        );

        tally
            .report(progress, write_chunks(stream, chunks, sink))
            .await?;
        progress(total, total);
        Ok(())
    }

    /// Chunk `index` of clip `id`, sealed as the relay keeps it, counted
    /// into `tally` as it arrives. Retried.
    async fn fetch_chunk(
        &self,
        id: &str,
        stream: &Stream,
        index: u64,
        tally: Option<&Tally>,
    ) -> Result<Vec<u8>> {
        let url = self.clip_chunk_url(id, index);
        let len = stream.sealed_chunk_len(index);
        retry(|| {
            let req = self.stream_http.get(url.clone()).timeout(CHUNK_TIMEOUT);
            async move {
                // Exactly the chunk's size: growing buffers bloat the heap.
                let mut sealed = Vec::with_capacity(len);
                let result = async {
                    let mut res = self.send(req).await?;
                    while let Some(bytes) = res.chunk().await? {
                        if sealed.len() + bytes.len() > len {
                            return Err(Error::BadResponse);
                        }
                        sealed.extend_from_slice(&bytes);
                        if let Some(tally) = tally {
                            tally.add(bytes.len() as u64);
                        }
                    }
                    Ok(())
                }
                .await;
                match result {
                    Ok(()) => Ok(sealed),
                    Err(e) => {
                        if let Some(tally) = tally {
                            tally.take_back(sealed.len() as u64);
                        }
                        Err(e)
                    }
                }
            }
        })
        .await
    }

    fn upload_url(&self, id: &str, rest: &[&str]) -> reqwest::Url {
        let mut url = self.uploads_url.clone();
        url.path_segments_mut()
            .expect("http(s) URLs have path segments")
            .push(id)
            .extend(rest);
        url
    }

    fn clip_chunk_url(&self, id: &str, index: u64) -> reqwest::Url {
        let mut url = self.clip_url(id);
        url.path_segments_mut()
            .expect("http(s) URLs have path segments")
            .push("chunks")
            .push(&index.to_string());
        url
    }
}

/// Writes a stream's opened chunks, in order, into `sink` file by file.
async fn write_chunks(
    stream: &Stream,
    mut chunks: impl futures_util::Stream<Item = Result<Vec<u8>>> + Unpin,
    sink: &mut (dyn Sink + Send),
) -> Result<()> {
    let files = &stream.files;
    let mut file = 0;
    let mut left = files.first().map_or(0, |f| f.size);
    if !files.is_empty() {
        sink.start_file(0)?;
    }
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk?;
        let mut data = &chunk[..];
        while !data.is_empty() {
            while left == 0 {
                file += 1;
                sink.start_file(file)?;
                left = files[file].size;
            }
            let n = data.len().min(left as usize);
            sink.write(&data[..n])?;
            (data, left) = (&data[n..], left - n as u64);
        }
    }
    // Empty files at the end.
    while file + 1 < files.len() {
        file += 1;
        sink.start_file(file)?;
    }
    Ok(())
}

/// Retries network trouble and server errors with backoff; anything the
/// relay refused on purpose fails right away.
pub(crate) async fn retry<T, F: Future<Output = Result<T>>>(
    mut attempt: impl FnMut() -> F,
) -> Result<T> {
    let mut delay = BACKOFF_MIN;
    for _ in 1..ATTEMPTS {
        match attempt().await {
            Err(e) if transient(&e) => {
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(BACKOFF_MAX);
            }
            result => return result,
        }
    }
    attempt().await
}

pub(crate) fn transient(e: &Error) -> bool {
    match e {
        Error::Http(_) | Error::RateLimited => true,
        Error::Server { status, .. } => {
            *status >= 500 || *status == StatusCode::REQUEST_TIMEOUT.as_u16()
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_across_file_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, data: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, data).unwrap();
            (path, data.len() as u64)
        };
        let files = LocalFiles::new(vec![
            file("a", b"hello"),
            file("empty", b""),
            file("b", b" world"),
        ]);
        assert_eq!(files.read(0, 11).unwrap(), b"hello world");
        assert_eq!(files.read(3, 5).unwrap(), b"lo wo");
        assert_eq!(files.read(5, 6).unwrap(), b" world");
        assert!(files.read(8, 5).is_err());

        let shrunk = LocalFiles::new(vec![(dir.path().join("a"), 9)]);
        let err = shrunk.read(0, 9).unwrap_err().to_string();
        assert!(err.contains("got shorter"), "{err}");
    }

    #[derive(Default)]
    struct Calls {
        completes: AtomicU64,
        deletes: AtomicU64,
    }

    /// Takes an upload, but answers its `complete` with `status` the first
    /// `fails` times, as a proxy in front of a relay might.
    async fn flaky_relay(status: StatusCode, fails: u64) -> (String, Arc<Calls>) {
        use axum::http::Method;
        use axum::response::IntoResponse;

        let calls = Arc::new(Calls::default());
        let counted = calls.clone();
        let app = axum::Router::new().fallback(move |method: Method, uri: axum::http::Uri| {
            let calls = counted.clone();
            async move {
                let path = uri.path();
                match method {
                    Method::POST if path.ends_with("/uploads") => (
                        StatusCode::CREATED,
                        axum::Json(UploadCreated { id: "u".into() }),
                    )
                        .into_response(),
                    Method::PUT => StatusCode::NO_CONTENT.into_response(),
                    Method::POST if path.ends_with("/complete") => {
                        if calls.completes.fetch_add(1, Ordering::SeqCst) < fails {
                            return status.into_response();
                        }
                        let meta = ClipMeta {
                            id: "c".into(),
                            created_at_ms: 1,
                            expires_at_ms: 2,
                            size: 3,
                            chunked: true,
                        };
                        (StatusCode::CREATED, axum::Json(meta)).into_response()
                    }
                    Method::DELETE => {
                        calls.deletes.fetch_add(1, Ordering::SeqCst);
                        StatusCode::NO_CONTENT.into_response()
                    }
                    _ => StatusCode::NOT_FOUND.into_response(),
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, calls)
    }

    async fn push(relay: &str) -> Result<ClipMeta> {
        push_reporting(relay, b"hello", &|_, _| {}).await
    }

    async fn push_reporting(relay: &str, data: &[u8], progress: Progress<'_>) -> Result<ClipMeta> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        std::fs::write(&path, data).unwrap();
        let size = data.len() as u64;
        let file = yacs_core::StreamFile {
            name: "f".into(),
            mime: "application/octet-stream".into(),
            size,
        };
        let clip = Clip {
            created_at_ms: 1,
            device_name: "test".into(),
            items: vec![ClipItem::Stream(Stream::new(vec![file]).unwrap())],
        };
        let pairing = yacs_core::Pairing {
            channel_id: yacs_core::ChannelId::from_bytes([1; 32]),
            key: yacs_core::ChannelKey::from_bytes([2; 32]),
        };
        let client = Client::new(relay, None, pairing).unwrap();
        let files = LocalFiles::new(vec![(path, size)]);
        let pending = std::future::pending();
        client
            .push_stream(&clip, files, None, progress, pending)
            .await
    }

    fn stream_of_size(size: u64, chunk_size: u32) -> Stream {
        let file = yacs_core::StreamFile {
            name: "f".into(),
            mime: "application/octet-stream".into(),
            size,
        };
        let mut stream = Stream::new(vec![file]).unwrap();
        stream.chunk_size = chunk_size;
        stream
    }

    /// Sealed bytes count as their share of the plaintext, never past it,
    /// and an attempt that failed is taken back.
    #[test]
    fn a_tally_counts_bytes_as_they_move() {
        // 3 chunks of 100 plaintext bytes: 348 sealed.
        let tally = Tally::new(&stream_of_size(300, 100));
        assert_eq!(tally.done(), 0);
        tally.add(58);
        assert_eq!(tally.done(), 50);
        tally.add(290);
        assert_eq!(tally.done(), 300);
        tally.add(10); // a retried piece counted twice for a moment
        assert_eq!(tally.done(), 300);
        tally.take_back(10 + 116);
        assert_eq!(tally.done(), 200);

        let empty = Tally::new(&stream_of_size(0, 100));
        empty.add(16);
        assert_eq!(empty.done(), 0);
    }

    /// A chunk's body counts in pieces as the connection takes them, not
    /// only once it's all sent.
    #[test]
    fn a_metered_body_counts_each_piece() {
        use http_body::Body as _;

        let tally = Arc::new(Tally::new(&stream_of_size(150 * 1024, 4 << 20)));
        let attempt = Attempt::new(tally.clone());
        let mut body = Metered {
            data: Bytes::from(vec![7; 150 * 1024 + CHUNK_TAG_LEN]),
            at: 0,
            attempt: attempt.clone(),
        };
        assert_eq!(body.size_hint().exact(), Some(150 * 1024 + 16));
        let waker = futures_util::task::noop_waker();
        let mut cx = Context::from_waker(&waker);
        let mut pieces = Vec::new();
        while let Poll::Ready(Some(frame)) = Pin::new(&mut body).poll_frame(&mut cx) {
            let piece = frame.unwrap().into_data().unwrap().len();
            pieces.push(piece);
            assert_eq!(
                *attempt.sent.lock().unwrap(),
                Some(pieces.iter().sum::<usize>() as u64)
            );
            if pieces.len() == 1 {
                assert!(tally.done() > 0 && tally.done() < tally.total);
            }
        }
        assert_eq!(pieces, [PIECE, PIECE, 22 * 1024 + 16]);
        assert!(body.is_end_stream());
        assert_eq!(tally.done(), tally.total);
    }

    /// A failed attempt takes back what it counted, and a body still sent
    /// after that (HTTP/2 does so from another task) counts no more.
    #[test]
    fn a_failed_attempt_counts_nothing_more() {
        let tally = Arc::new(Tally::new(&stream_of_size(300, 100)));
        let attempt = Attempt::new(tally.clone());
        attempt.count(58);
        assert_eq!(tally.done(), 50);
        attempt.failed();
        assert_eq!(tally.done(), 0);
        attempt.count(58);
        attempt.failed();
        assert_eq!(tally.done(), 0);
    }

    /// Progress starts at nothing, never goes back on a clean run, and
    /// ends at everything before the upload completes.
    #[tokio::test]
    async fn an_upload_reports_from_zero_to_all() {
        let (relay, _) = flaky_relay(StatusCode::BAD_GATEWAY, 0).await;
        let seen = std::sync::Mutex::new(Vec::new());
        let data = vec![1; 300 * 1024];
        push_reporting(&relay, &data, &|done, total| {
            seen.lock().unwrap().push((done, total));
        })
        .await
        .unwrap();
        let seen = seen.into_inner().unwrap();
        let total = data.len() as u64;
        assert_eq!(seen.first(), Some(&(0, total)));
        assert_eq!(seen.last(), Some(&(total, total)));
        assert!(seen.windows(2).all(|w| w[0].0 <= w[1].0), "{seen:?}");
    }

    /// Losing every chunk of a big file to one bad gateway would be a waste.
    #[tokio::test]
    async fn completing_an_upload_is_retried() {
        let (relay, calls) = flaky_relay(StatusCode::BAD_GATEWAY, 1).await;
        assert_eq!(push(&relay).await.unwrap().id, "c");
        assert_eq!(calls.completes.load(Ordering::SeqCst), 2);
        assert_eq!(calls.deletes.load(Ordering::SeqCst), 0);
    }

    /// A refusal isn't retried, and the upload is dropped to free its quota.
    #[tokio::test]
    async fn a_refused_upload_is_dropped() {
        let (relay, calls) = flaky_relay(StatusCode::CONFLICT, u64::MAX).await;
        assert!(push(&relay).await.is_err());
        assert_eq!(calls.completes.load(Ordering::SeqCst), 1);
        assert_eq!(calls.deletes.load(Ordering::SeqCst), 1);
    }
}
