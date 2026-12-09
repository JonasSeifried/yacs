//! The dots on spaces with new clips: Spotlight asks when it opens and after
//! each switch, and every space it doesn't show is listed (a few at a time,
//! briefly cached), rather than keeping an event stream open per space.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::Semaphore;

use crate::settings::has_new;
use crate::state::SpaceClient;

/// Spaces listed at once.
const CONCURRENT: usize = 4;
/// A relay that doesn't answer by then shows no dot this time.
const TIMEOUT: Duration = Duration::from_secs(5);
/// How long a space's listing counts as current.
const FRESH: Duration = Duration::from_secs(15);

/// By `Space::id`: when its relay was last asked, and the newest clip id
/// it listed then.
pub type Newest = HashMap<String, (Instant, Option<String>)>;

/// Which of `spaces` have clips newer than `seen` (see `has_new`), in their
/// order. Spaces checked for the first time get an entry in `seen`. A relay
/// that can't be reached counts as nothing new.
pub async fn unseen(
    spaces: Vec<SpaceClient>,
    cache: &Mutex<Newest>,
    seen: &mut BTreeMap<String, String>,
) -> Vec<String> {
    let stale: Vec<SpaceClient> = {
        let cache = cache.lock().expect("lock poisoned");
        spaces
            .iter()
            .filter(|c| {
                cache
                    .get(&c.space)
                    .is_none_or(|(at, _)| at.elapsed() > FRESH)
            })
            .cloned()
            .collect()
    };
    let limit = Arc::new(Semaphore::new(CONCURRENT));
    let tasks: Vec<_> = stale
        .into_iter()
        .map(|c| {
            let limit = limit.clone();
            tokio::spawn(async move {
                let _permit = limit.acquire_owned().await.ok()?;
                let listed = tokio::time::timeout(TIMEOUT, c.client.list())
                    .await
                    .ok()?
                    .inspect_err(|e| tracing::debug!(error = %e, "can't list a space"))
                    .ok()?;
                let newest = listed.into_iter().map(|m| m.id).max();
                Some((c.space, newest))
            })
        })
        .collect();
    for task in tasks {
        if let Ok(Some((space, newest))) = task.await {
            let entry = (Instant::now(), newest);
            cache.lock().expect("lock poisoned").insert(space, entry);
        }
    }

    let cache = cache.lock().expect("lock poisoned");
    let mut dots = Vec::new();
    for client in &spaces {
        let Some((_, newest)) = cache.get(&client.space) else {
            continue;
        };
        let (dot, baseline) = has_new(
            newest.as_deref(),
            seen.get(&client.space).map(String::as_str),
        );
        if let Some(baseline) = baseline {
            seen.insert(client.space.clone(), baseline);
        }
        if dot {
            dots.push(client.space.clone());
        }
    }
    dots
}

#[cfg(test)]
mod tests {
    use yacs_client::Client;
    use yacs_client::spaces::Space;
    use yacs_core::{ClipItem, Pairing, Payload};

    use super::*;
    use crate::test_support::relay;

    async fn send(client: &Client, text: &str) -> String {
        let payload = Payload::Clip(yacs_core::Clip {
            created_at_ms: 1,
            device_name: "PC".into(),
            items: vec![ClipItem::Text(text.into())],
        });
        client.push(&payload, None).await.unwrap().id
    }

    #[tokio::test]
    async fn dots_spaces_with_clips_newer_than_seen() {
        let (url, _data) = relay(&[]).await;
        let spaces: Vec<SpaceClient> = (0..3)
            .map(|_| {
                let pairing = Pairing::generate().unwrap();
                let space = Space::new("S", &url, &pairing);
                SpaceClient::new(&space, Client::new(&url, None, pairing).unwrap())
            })
            .collect();
        let early = send(&spaces[0].client, "before").await;
        let cache = Mutex::new(Newest::new());
        let mut seen = BTreeMap::new();

        // First look: what's there is seen, empty spaces too.
        assert!(unseen(spaces.clone(), &cache, &mut seen).await.is_empty());
        assert_eq!(seen[&spaces[0].space], early);
        assert_eq!(seen[&spaces[1].space], "");

        send(&spaces[1].client, "new").await;
        // Cached for a moment: nothing asked again yet.
        assert!(unseen(spaces.clone(), &cache, &mut seen).await.is_empty());
        cache.lock().unwrap().clear();
        assert_eq!(
            unseen(spaces.clone(), &cache, &mut seen).await,
            [spaces[1].space.clone()]
        );

        // A relay that isn't there shows no dot.
        let gone = Pairing::generate().unwrap();
        let down = SpaceClient::new(
            &Space::new("Down", "http://127.0.0.1:9", &gone),
            Client::new("http://127.0.0.1:9", None, gone).unwrap(),
        );
        cache.lock().unwrap().clear();
        let dots = unseen(vec![down.clone(), spaces[1].clone()], &cache, &mut seen).await;
        assert_eq!(dots, [spaces[1].space.clone()]);
        assert!(!seen.contains_key(&down.space));
    }
}
