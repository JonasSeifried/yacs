//! `yacs space upgrade` / `move-premium` / `downgrade`, `yacs premium`, and
//! the relay owner's `yacs admin key …`.

use std::io::IsTerminal;

use anyhow::{Context, Result, bail};
use chrono::{NaiveDate, TimeZone, Utc};
use yacs_client::spaces::normalize_relay;
use yacs_client::{Client, Error};
use yacs_core::api::{NewPremiumKey, PremiumKeyInfo, PremiumStatus};

use crate::share::when;
use crate::{Cli, config, connect, now_ms, pick, prompt_secret};

/// The premium key given, or asked for.
fn key(given: Option<&str>) -> Result<String> {
    let key = match given {
        Some(key) => key.to_owned(),
        None if std::io::stdin().is_terminal() => {
            prompt_secret("Premium key (yacs_acct_…; it's not saved): ")?
        }
        None => bail!("give the premium key with --key or YACS_PREMIUM_KEY"),
    };
    Ok(yacs_client::premium_key(&key)?)
}

/// The space's name here, its relay and a client for it (registering it
/// again, should the relay have forgotten it).
async fn this_space(cli: &Cli) -> Result<(String, String, Client)> {
    let (relay, client) = connect(cli)?;
    client
        .check()
        .await
        .with_context(|| format!("couldn't reach {relay}"))?;
    let saved = config::load(&config::path()?)?;
    let name = pick(&saved, cli.space.as_deref())?
        .map(|i| &saved.spaces[i])
        .filter(|s| s.pairing().ok().as_ref() == Some(client.pairing()))
        .map_or_else(|| "this space".to_owned(), |s| format!("\"{}\"", s.name));
    Ok((name, relay, client))
}

/// Explains what the relay's answer means for the person typing.
fn explained(e: Error) -> anyhow::Error {
    match e {
        Error::NoPremiumSlot => anyhow::anyhow!(
            "{e}: `yacs premium` lists them, and `yacs space move-premium --from SPACE_ID` moves premium from one to this space"
        ),
        Error::NoPremium => anyhow::anyhow!(
            "{e}: premium is for the free YACS relay, or a public relay with an account key; a relay older than this yacs needs an update first (`yacs relay update` on its machine)"
        ),
        e => e.into(),
    }
}

/// `yacs space upgrade` (with `from`: `move-premium`).
pub async fn upgrade(cli: &Cli, given: Option<&str>, from: Option<&str>) -> Result<()> {
    let key = key(given)?;
    let (name, relay, client) = this_space(cli).await?;
    let channel = client.pairing().channel_id;
    let status = yacs_client::upgrade(&relay, &key, &channel, from)
        .await
        .map_err(explained)?;
    let moved = from
        .map(|id| format!(", moved from {id}"))
        .unwrap_or_default();
    eprintln!(
        "{name} is premium now, for everyone in it{moved}. This key upgrades {} of its {} spaces.",
        status.attached.len(),
        status.spaces
    );
    Ok(())
}

/// `yacs space downgrade [SPACE_ID]`: this space, or the key's space `id`.
pub async fn downgrade(cli: &Cli, given: Option<&str>, id: Option<&str>) -> Result<()> {
    let key = key(given)?;
    let (name, relay, id) = match id {
        Some(id) => {
            let relay = relay_of(cli)?;
            (format!("the space {id}"), relay, id.to_owned())
        }
        None => {
            let (name, relay, client) = this_space(cli).await?;
            (name, relay, client.pairing().channel_id.space_id())
        }
    };
    let status = yacs_client::downgrade(&relay, &key, &id)
        .await
        .map_err(explained)?;
    eprintln!(
        "{name} is on the free plan again; nothing in it was deleted. This key upgrades {} of its {} spaces.",
        status.attached.len(),
        status.spaces
    );
    Ok(())
}

/// `yacs premium`: what the key upgrades, by space id and, where they're saved
/// here, by name.
pub async fn status(cli: &Cli, given: Option<&str>) -> Result<()> {
    let key = key(given)?;
    let relay = relay_of(cli)?;
    let status = yacs_client::premium_status(&relay, &key)
        .await
        .map_err(explained)?;
    let saved = config::load(&config::path()?)?;
    let names: Vec<(String, String)> = saved
        .spaces
        .iter()
        .filter(|s| s.relay == relay)
        .filter_map(|s| Some((s.pairing().ok()?.channel_id.space_id(), s.name.clone())))
        .collect();
    print!("{}", describe(&status, &names, now_ms()));
    Ok(())
}

fn describe(status: &PremiumStatus, names: &[(String, String)], now_ms: u64) -> String {
    let mut out = format!(
        "key          {} ({} of {} spaces)\n",
        status.id,
        status.attached.len(),
        status.spaces
    );
    match (status.ended, status.until_ms) {
        (true, _) => out.push_str("ended        its spaces are on the free plan\n"),
        (false, Some(until)) => out.push_str(&format!("until        {}\n", when(until, now_ms))),
        (false, None) => {}
    }
    for id in &status.attached {
        let name = names
            .iter()
            .find(|(i, _)| i == id)
            .map_or("(not on this machine)", |(_, name)| name.as_str());
        out.push_str(&format!("{id}  {name}\n"));
    }
    out
}

/// The relay `--relay` names, or else the saved space's.
fn relay_of(cli: &Cli) -> Result<String> {
    if let Some(relay) = &cli.server {
        return Ok(normalize_relay(relay));
    }
    let saved = config::load(&config::path()?)?;
    let space = pick(&saved, cli.space.as_deref())?
        .map(|i| &saved.spaces[i])
        .context("say which relay with --relay")?;
    Ok(space.relay.clone())
}

/// The relay and its account key, from the flags or the saved spaces.
fn admin(cli: &Cli) -> Result<(String, String)> {
    let relay = relay_of(cli)?;
    let saved = config::load(&config::path()?)?;
    let account_key = match cli
        .token
        .clone()
        .or_else(|| saved.token(&relay).map(str::to_owned))
    {
        Some(key) => key,
        None if std::io::stdin().is_terminal() => prompt_secret("The relay's account key: ")?,
        None => bail!("give the relay's account key with --account-key or YACS_TOKEN"),
    };
    Ok((relay, account_key))
}

/// `yacs admin key new`.
pub async fn new_key(
    cli: &Cli,
    spaces: u32,
    note: Option<&str>,
    until: Option<&str>,
) -> Result<()> {
    let (relay, account_key) = admin(cli)?;
    let until_ms = until.map(end_of_day).transpose()?;
    let new = NewPremiumKey {
        spaces,
        note: note.map(str::to_owned),
        until_ms,
    };
    let made = yacs_client::make_key(&relay, &account_key, &new)
        .await
        .map_err(explained)?;
    println!("{}", made.key);
    let until = match made.info.until_ms {
        Some(until) => format!(", until {}", when(until, now_ms())),
        None => String::new(),
    };
    eprintln!(
        "Premium key {} for {} space{} on {relay}{until}. It's shown only now: give it to whoever it's for.\nIn a space's Settings, or with `yacs space upgrade`, it makes that space premium for everyone in it.",
        made.info.id,
        made.info.spaces,
        if made.info.spaces == 1 { "" } else { "s" },
    );
    Ok(())
}

/// `yacs admin keys`.
pub async fn list_keys(cli: &Cli) -> Result<()> {
    let (relay, account_key) = admin(cli)?;
    let keys = yacs_client::list_keys(&relay, &account_key)
        .await
        .map_err(explained)?;
    if keys.is_empty() {
        eprintln!("No premium keys yet; make one with `yacs admin key new --spaces N`.");
    }
    let now = now_ms();
    for key in &keys {
        println!("{}", key_line(key, now));
    }
    Ok(())
}

fn key_line(key: &PremiumKeyInfo, now_ms: u64) -> String {
    let state = match (key.revoked_ms, key.until_ms) {
        (Some(at), _) => format!("revoked {}", when(at, now_ms)),
        (None, Some(until)) if until <= now_ms => format!("ended {}", when(until, now_ms)),
        (None, Some(until)) => format!("until {}", when(until, now_ms)),
        (None, None) => "no end".to_owned(),
    };
    let note = key.note.as_deref().unwrap_or("");
    format!(
        "{}  {}/{} spaces  {state}  made {}  {note}",
        key.id,
        key.used,
        key.spaces,
        when(key.created_ms, now_ms)
    )
    .trim_end()
    .to_owned()
}

/// `yacs admin key revoke ID`.
pub async fn revoke_key(cli: &Cli, id: &str) -> Result<()> {
    let (relay, account_key) = admin(cli)?;
    let key = yacs_client::revoke_key(&relay, &account_key, id)
        .await
        .map_err(explained)?;
    eprintln!(
        "Revoked {}: its {} space{} are on the free plan again; nothing in them was deleted.",
        key.id,
        key.used,
        if key.used == 1 { "" } else { "s" }
    );
    Ok(())
}

/// `2027-06-30`: the key works through that day (UTC).
fn end_of_day(date: &str) -> Result<u64> {
    let day = NaiveDate::parse_from_str(date.trim(), "%Y-%m-%d")
        .with_context(|| format!("{date:?} isn't a date like 2027-06-30"))?;
    let next = day.succ_opt().context("that date is too far off")?;
    let start = next.and_hms_opt(0, 0, 0).expect("midnight exists");
    Ok(Utc.from_utc_datetime(&start).timestamp_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_ends_after_the_day_given() {
        // 2027-07-01T00:00:00Z.
        assert_eq!(end_of_day("2027-06-30").unwrap(), 1_814_400_000_000);
        assert!(end_of_day("30.6.2027").is_err());
        assert!(end_of_day("2027-02-30").is_err());
    }

    #[test]
    fn the_status_names_the_spaces_saved_here() {
        let status = PremiumStatus {
            id: "k_1".into(),
            spaces: 2,
            until_ms: None,
            ended: false,
            attached: vec!["aaaa".into(), "bbbb".into()],
        };
        let names = [("bbbb".to_owned(), "Work".to_owned())];
        let out = describe(&status, &names, 0);
        assert!(out.contains("k_1 (2 of 2 spaces)"));
        assert!(out.contains("aaaa  (not on this machine)"));
        assert!(out.contains("bbbb  Work"));
        let ended = PremiumStatus {
            ended: true,
            ..status
        };
        assert!(describe(&ended, &names, 0).contains("free plan"));
    }

    #[test]
    fn a_key_line_says_whether_it_still_works() {
        let mut key = PremiumKeyInfo {
            id: "k_1".into(),
            spaces: 3,
            used: 1,
            note: Some("Anna".into()),
            created_ms: 0,
            until_ms: None,
            revoked_ms: None,
        };
        assert!(key_line(&key, 10).contains("1/3 spaces  no end"));
        assert!(key_line(&key, 10).ends_with("Anna"));
        key.until_ms = Some(5);
        assert!(key_line(&key, 10).contains("ended"));
        key.revoked_ms = Some(1);
        assert!(key_line(&key, 10).contains("revoked"));
    }
}
