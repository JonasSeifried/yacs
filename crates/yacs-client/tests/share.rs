//! Links against a real relay on a random local port.

use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use tempfile::TempDir;
use yacs_client::{Client, DropLink, Error, LocalFiles, Sink, stream_of};
use yacs_core::{Clip, ClipItem, DropPreview, Pairing, Payload, PreviewKind, Stream, StreamFile};
use yacs_server::{Config, SystemClock};

async fn relay() -> (String, TempDir) {
    let data = TempDir::new().unwrap();
    let dir = data.path().to_str().unwrap().to_owned();
    let config = Config::try_parse_from(["yacs-server", "--data-dir", &dir])
        .unwrap()
        .validate()
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        yacs_server::run(
            listener,
            config,
            Arc::new(SystemClock),
            std::future::pending(),
        )
        .await
        .unwrap();
    });
    (url, data)
}

#[derive(Default)]
struct Bytes(Vec<u8>);

impl Sink for Bytes {
    fn start_file(&mut self, _: usize) -> std::io::Result<()> {
        Ok(())
    }
    fn write(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.0.extend_from_slice(data);
        Ok(())
    }
}

/// A chunked clip shared as a link comes from the relay, not the disk: the
/// file can be gone, and the recipient gets the same bytes under the link's
/// own key, once.
#[tokio::test(flavor = "multi_thread")]
async fn shares_a_chunked_clip_from_the_relay() {
    let (url, _data) = relay().await;
    let space = Client::new(&url, None, Pairing::from_root(&[7; 32])).unwrap();
    space.limits().await.unwrap();

    let dir = TempDir::new().unwrap();
    let path = dir.path().join("big.bin");
    let data: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&path, &data).unwrap();
    let mut stream = Stream::new(vec![StreamFile {
        name: "big.bin".into(),
        mime: "application/octet-stream".into(),
        size: data.len() as u64,
    }])
    .unwrap();
    stream.chunk_size = yacs_core::MIN_CHUNK_SIZE;
    let clip = Clip {
        created_at_ms: 1,
        device_name: "MacBook".into(),
        items: vec![ClipItem::Stream(stream.clone())],
    };
    let files = LocalFiles::new(vec![(path.clone(), data.len() as u64)]);
    let never = std::future::pending();
    let meta = space
        .push_stream(&clip, files, None, &|_, _| {}, never)
        .await
        .unwrap();
    std::fs::remove_file(&path).unwrap();

    let preview = DropPreview::of(&clip, Some("Alex".into()));
    let share = space
        .start_share(1, Duration::from_secs(3600), "big.bin", Some(&preview))
        .await
        .unwrap();
    let link = DropLink::parse(&share.url).unwrap();
    let (status, _) = link.status().await.unwrap();
    assert!(!status.ready);
    // Only the sender sends its clip: not whoever has the link.
    let stranger = Client::new(&url, None, link.secret.pairing()).unwrap();
    let text = Payload::Clip(Clip {
        created_at_ms: 1,
        device_name: String::new(),
        items: vec![ClipItem::Text("not from the sender".into())],
    });
    assert!(matches!(
        stranger.push(&text, None).await,
        Err(Error::Unauthorized)
    ));
    let progress = std::sync::Mutex::new(0);
    let report = |done, _| *progress.lock().unwrap() = done;
    space
        .share_stream(&share, &meta.id, &clip, &report, std::future::pending())
        .await
        .unwrap();
    assert_eq!(*progress.lock().unwrap(), data.len() as u64);

    // Before downloading: what it is, from whom, how big.
    let (status, opened) = link.status().await.unwrap();
    assert!(status.ready);
    assert_eq!((status.downloads, status.downloaded), (1, 0));
    let opened = opened.unwrap();
    assert_eq!(opened.kind, PreviewKind::Files);
    assert_eq!((opened.files, opened.bytes), (1, data.len() as u64));
    assert_eq!(opened.from.as_deref(), Some("Alex"));
    let (reader, got, Payload::Clip(linked)) = link.fetch().await.unwrap();
    assert_eq!(linked.device_name, "");
    let linked_stream = stream_of(&linked).unwrap();
    assert_eq!(linked_stream.files, stream.files);
    assert_ne!(linked_stream.salt, stream.salt);
    let mut sink = Bytes::default();
    reader
        .fetch_stream(&got.id, linked_stream, &mut sink, &|_, _| {})
        .await
        .unwrap();
    assert!(sink.0 == data);

    // Used up, though a retry of a piece still passes for a while; the
    // space's own clip stays.
    let listed = space.list_drops().await.unwrap();
    assert!(listed[0].used_up_at_ms.is_some());
    let again = reader
        .fetch_stream(&got.id, linked_stream, &mut Bytes::default(), &|_, _| {})
        .await;
    assert!(again.is_err());
    assert!(matches!(link.fetch().await, Err(Error::LinkGone(_))));
    assert_eq!(space.list().await.unwrap().len(), 1);
}

/// A failed re-upload takes the link back.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_share_takes_the_link_back() {
    let (url, _data) = relay().await;
    let space = Client::new(&url, None, Pairing::from_root(&[8; 32])).unwrap();
    space.limits().await.unwrap();
    let mut stream = Stream::new(vec![StreamFile {
        name: "gone.bin".into(),
        mime: "application/octet-stream".into(),
        size: 100_000,
    }])
    .unwrap();
    stream.chunk_size = yacs_core::MIN_CHUNK_SIZE;
    let clip = Clip {
        created_at_ms: 1,
        device_name: "MacBook".into(),
        items: vec![ClipItem::Stream(stream)],
    };
    let share = space
        .start_share(1, Duration::from_secs(3600), "gone.bin", None)
        .await
        .unwrap();
    assert_eq!(space.list_drops().await.unwrap().len(), 1);
    // No such clip in the space.
    let id = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
    let sent = space
        .share_stream(&share, id, &clip, &|_, _| {}, std::future::pending())
        .await;
    assert!(sent.is_err());
    assert!(space.list_drops().await.unwrap().is_empty());
}

/// A small clip's link says what it holds, opens once, and can't be written
/// with a wrong token.
#[tokio::test(flavor = "multi_thread")]
async fn shares_text_with_a_preview() {
    let (url, _data) = relay().await;
    let space = Client::new(&url, None, Pairing::from_root(&[9; 32])).unwrap();
    space.limits().await.unwrap();
    let payload = Payload::Clip(Clip {
        created_at_ms: 1,
        device_name: String::new(),
        items: vec![ClipItem::Text("hello there".into())],
    });
    let (share, _) = space
        .share(
            &payload,
            1,
            Duration::from_secs(600),
            "hello",
            Some("Sam".into()),
        )
        .await
        .unwrap();
    let link = DropLink::parse(&share.url).unwrap();
    let (_, preview) = link.status().await.unwrap();
    let preview = preview.unwrap();
    assert_eq!((preview.kind, preview.chars), (PreviewKind::Text, 11));
    assert_eq!(preview.from.as_deref(), Some("Sam"));
    let wrong = Client::new(&url, Some("0".repeat(64)), link.secret.pairing()).unwrap();
    assert!(matches!(
        wrong.push(&payload, None).await,
        Err(Error::Server { status: 403, .. })
    ));
    let (_, _, got) = link.fetch().await.unwrap();
    assert_eq!(got, payload);
    // Fetched again at once, say after a lost connection: still there.
    assert!(link.fetch().await.is_ok());
    assert!(matches!(link.fetch().await, Err(Error::LinkGone(_))));
}
