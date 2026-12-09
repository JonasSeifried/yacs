//! The spaces a device takes part in, as the desktop app (`spaces.json`) and
//! the `yacs` command store them, in one file readable only by the user: it
//! holds every space's key. `yacs` uses the desktop app's file if the app is
//! on the computer, else its own `cli.json`.
//!
//! The list holds several spaces, possibly on different relays, in the
//! user's order; the first is the default. Access tokens are kept per relay, apart from the
//! spaces, so an invite never has to carry one.

use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;
use sha2::{Digest, Sha256};
use yacs_core::{InviteSecret, Pairing};

/// What a device calls its first space. Names are each device's own label:
/// they never go to the relay, and renaming one doesn't rename it elsewhere.
pub const DEFAULT_SPACE_NAME: &str = "My devices";
/// What a device calls a space it starts after the first.
pub const NEW_SPACE_NAME: &str = "New space";
/// Long enough for "Anna & me (work laptop)", short enough for Spotlight.
pub const MAX_NAME_CHARS: usize = 64;
/// The file format builds from 0.9 write. Builds before it don't write
/// `format` at all (and drop it when they save), which is how a list saved by
/// an older `yacs` is recognized: see [`Spaces::restore_after_old_client`].
pub const FORMAT: u32 = 2;
/// The shortest prefix of a space id or channel id [`Spaces::find`] takes.
pub const MIN_ID_PREFIX: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Space {
    pub name: String,
    /// Base URL, normalized by [`normalize_relay`].
    pub relay: String,
    /// `Pairing::to_secret`.
    secret: String,
    /// Fields this build doesn't know, from a newer one: kept when saving.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Space {
    pub fn new(name: &str, relay: &str, pairing: &Pairing) -> Self {
        Self {
            name: clean_name(name).unwrap_or_else(|| DEFAULT_SPACE_NAME.into()),
            relay: normalize_relay(relay),
            secret: pairing.to_secret(),
            extra: BTreeMap::new(),
        }
    }

    pub fn pairing(&self) -> Result<Pairing, yacs_core::Error> {
        Pairing::from_secret(&self.secret)
    }

    /// For `YACS_SPACE`: as secret as the key.
    pub fn secret(&self) -> &str {
        &self.secret
    }

    /// The channel id as the relay knows it (base64url), from the secret
    /// `v1.<channel>.<key>`.
    pub fn channel(&self) -> &str {
        let rest = self.secret.strip_prefix("v1.").unwrap_or(&self.secret);
        rest.split_once('.').map_or(rest, |(channel, _)| channel)
    }

    /// A short name for the space that isn't a credential: the first 16 hex
    /// characters of the SHA-256 of its channel id. The apps keep it in their
    /// settings (the active space, what was seen) and `yacs spaces` prints it.
    pub fn id(&self) -> String {
        let digest = match self.pairing() {
            Ok(pairing) => Sha256::digest(pairing.channel_id.as_bytes()),
            Err(_) => Sha256::digest(self.secret.as_bytes()),
        };
        digest[..8].iter().map(|b| format!("{b:02x}")).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spaces {
    /// [`FORMAT`] when written; what the file said when read (0 if nothing).
    #[serde(default, serialize_with = "write_format")]
    pub format: u32,
    /// In the user's order. The first is the default: what `yacs` uses
    /// without `--space`, and what builds before 0.9 show.
    #[serde(default)]
    pub spaces: Vec<Space>,
    /// Access token by relay URL.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tokens: BTreeMap<String, String>,
    /// Fields this build doesn't know, from a newer one: kept when saving.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

fn write_format<S: Serializer>(_: &u32, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_u32(FORMAT)
}

impl Default for Spaces {
    fn default() -> Self {
        Self {
            format: FORMAT,
            spaces: Vec::new(),
            tokens: BTreeMap::new(),
            extra: BTreeMap::new(),
        }
    }
}

/// Why [`Spaces::find`] found no single space.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FindError {
    #[error("there's no space called \"{0}\"")]
    NotFound(String),
    /// Every match's name and space id.
    #[error("more than one space is called \"{query}\": pick one by its id ({})", list_matches(.matches))]
    Ambiguous {
        query: String,
        matches: Vec<(String, String)>,
    },
}

fn list_matches(matches: &[(String, String)]) -> String {
    matches
        .iter()
        .map(|(name, id)| format!("{name}: {id}"))
        .collect::<Vec<_>>()
        .join(", ")
}

impl Spaces {
    /// Reads a spaces file one space at a time: a space that can't be read
    /// (a damaged entry, a broken secret) is skipped, and of two with the same
    /// channel the first is kept. Returns how many were skipped, so the caller
    /// can keep the file before saving over it. Only a file that isn't a
    /// spaces list at all is an error.
    pub fn from_json(json: &str) -> Result<(Self, usize), serde_json::Error> {
        #[derive(Deserialize)]
        struct Raw {
            #[serde(default)]
            format: u32,
            #[serde(default)]
            spaces: Vec<Value>,
            #[serde(default)]
            tokens: BTreeMap<String, String>,
            #[serde(flatten)]
            extra: BTreeMap<String, Value>,
        }
        let raw: Raw = serde_json::from_str(json)?;
        let mut skipped = 0;
        let mut channels = HashSet::new();
        let mut spaces = Vec::with_capacity(raw.spaces.len());
        for entry in raw.spaces {
            let Ok(space) = serde_json::from_value::<Space>(entry) else {
                skipped += 1;
                continue;
            };
            let Ok(pairing) = space.pairing() else {
                skipped += 1;
                continue;
            };
            if !channels.insert(pairing.channel_id) {
                skipped += 1;
                continue;
            }
            spaces.push(space);
        }
        Ok((
            Self {
                format: raw.format,
                spaces,
                tokens: raw.tokens,
                extra: raw.extra,
            },
            skipped,
        ))
    }

    /// The default space: the first one.
    pub fn current(&self) -> Option<&Space> {
        self.spaces.first()
    }

    pub fn token(&self, relay: &str) -> Option<&str> {
        self.tokens.get(&normalize_relay(relay)).map(String::as_str)
    }

    /// Where the space with this [`Space::id`] is in the list.
    pub fn index_of(&self, id: &str) -> Option<usize> {
        self.spaces.iter().position(|s| s.id() == id)
    }

    /// Where the space with `space`'s channel is in the list.
    fn index_of_channel(&self, space: &Space) -> Option<usize> {
        self.spaces
            .iter()
            .position(|s| s.channel() == space.channel())
    }

    /// Adds `space` at the end, or, if the list has its channel already,
    /// updates that entry where it is (keeping its name). Returns its place.
    /// A token is stored for the space's relay; `None` keeps the one there.
    pub fn add(&mut self, space: Space, token: Option<String>) -> usize {
        if let Some(token) = token {
            self.tokens.insert(space.relay.clone(), token);
        }
        let i = match self.index_of_channel(&space) {
            Some(i) => {
                let old = &mut self.spaces[i];
                old.relay = space.relay;
                old.secret = space.secret;
                i
            }
            None => {
                self.spaces.push(space);
                self.spaces.len() - 1
            }
        };
        self.forget_unused_tokens();
        i
    }

    /// Makes `space` the only one. Only for files from before spaces were a
    /// list.
    pub fn set_current(&mut self, space: Space, token: Option<String>) {
        match token {
            Some(token) => {
                self.tokens.insert(space.relay.clone(), token);
            }
            None => {
                self.tokens.remove(&space.relay);
            }
        }
        self.spaces = vec![space];
        self.forget_unused_tokens();
    }

    /// Puts `space` in place of the one at `i` (a reset space: new channel,
    /// same place in the list). Returns the one it replaced.
    pub fn replace(&mut self, i: usize, space: Space) -> Option<Space> {
        let slot = self.spaces.get_mut(i)?;
        let old = std::mem::replace(slot, space);
        self.forget_unused_tokens();
        Some(old)
    }

    /// Finds a space by its name (ignoring case), or else by the start of its
    /// [`Space::id`] or channel id, at least [`MIN_ID_PREFIX`] characters.
    pub fn find(&self, query: &str) -> Result<usize, FindError> {
        let query = query.trim();
        let wanted = query.to_lowercase();
        let by_name: Vec<usize> = (0..self.spaces.len())
            .filter(|&i| self.spaces[i].name.to_lowercase() == wanted)
            .collect();
        let found = if by_name.is_empty() && query.chars().count() >= MIN_ID_PREFIX {
            (0..self.spaces.len())
                .filter(|&i| {
                    let space = &self.spaces[i];
                    space.id().starts_with(&wanted) || space.channel().starts_with(query)
                })
                .collect()
        } else {
            by_name
        };
        match found[..] {
            [] => Err(FindError::NotFound(query.to_owned())),
            [i] => Ok(i),
            _ => Err(FindError::Ambiguous {
                query: query.to_owned(),
                matches: found
                    .iter()
                    .map(|&i| (self.spaces[i].name.clone(), self.spaces[i].id()))
                    .collect(),
            }),
        }
    }

    /// Returns the new name, or `None` if there's no such space or the name
    /// is blank.
    pub fn rename(&mut self, i: usize, name: &str) -> Option<String> {
        let name = clean_name(name)?;
        let space = self.spaces.get_mut(i)?;
        space.name.clone_from(&name);
        Some(name)
    }

    /// Renames the default space.
    pub fn rename_current(&mut self, name: &str) -> Option<String> {
        self.rename(0, name)
    }

    /// Forgets the space at `i` (and its relay's token, if no other space
    /// uses that relay). Returns it, if there was one.
    pub fn remove(&mut self, i: usize) -> Option<Space> {
        if i >= self.spaces.len() {
            return None;
        }
        let left = self.spaces.remove(i);
        self.forget_unused_tokens();
        Some(left)
    }

    /// Forgets the default space.
    pub fn leave_current(&mut self) -> Option<Space> {
        self.remove(0)
    }

    /// `yacs join` before 0.9 replaces the whole list with the space it
    /// joins. When `next` was written by such a build (no `format`), has a
    /// space `prev` didn't, and lost spaces `prev` had, the lost ones are put
    /// back after it, with their tokens. A list that only lost spaces is left
    /// alone: that's an older `yacs leave`. Returns whether it put any back.
    pub fn restore_after_old_client(prev: &Self, next: &mut Self) -> bool {
        if next.format >= FORMAT {
            return false;
        }
        let gained = next
            .spaces
            .iter()
            .any(|s| prev.index_of_channel(s).is_none());
        let lost: Vec<Space> = prev
            .spaces
            .iter()
            .filter(|s| next.index_of_channel(s).is_none())
            .cloned()
            .collect();
        if !gained || lost.is_empty() {
            return false;
        }
        for space in lost {
            if let Some(token) = prev.tokens.get(&space.relay) {
                next.tokens
                    .entry(space.relay.clone())
                    .or_insert_with(|| token.clone());
            }
            next.spaces.push(space);
        }
        true
    }

    fn forget_unused_tokens(&mut self) {
        let spaces = &self.spaces;
        self.tokens
            .retain(|relay, _| spaces.iter().any(|s| s.relay == *relay));
    }
}

/// A one-time invite's link, `https://relay/#join=v2.<secret>`: shown as a QR
/// code and link by the apps and printed by `yacs invite`. Browsers never send
/// the fragment to the relay.
pub fn invite_url(relay: &str, secret: &InviteSecret) -> String {
    format!("{}/#join={secret}", normalize_relay(relay))
}

/// What an invite link or QR code holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    /// A one-time invite, parked on the relay (see [`invite_url`]).
    Invite { relay: String, secret: InviteSecret },
    /// The space itself, as YACS 0.3 showed it.
    Space(SpaceLink),
}

/// `https://relay/#pair=v1.<channel>.<key>&token=…&name=…`: a space's key in
/// the fragment, working for as long as the space exists. Only for handing a
/// space to this device's own `yacs` command now, and read for links made by
/// YACS 0.3.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceLink {
    pub relay: String,
    pub pairing: Pairing,
    /// The relay's access token, which the other device needs as well.
    pub token: Option<String>,
    /// The name for the space, suggested to the other device.
    pub name: Option<String>,
}

/// What joining a space takes, from either kind of link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accepted {
    pub relay: String,
    pub pairing: Pairing,
    pub token: Option<String>,
    pub name: Option<String>,
    /// The inviting device, for a one-time invite.
    pub inviter: Option<String>,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    #[error("that isn't an invite link")]
    NotALink,
    #[error("that link has no invite in it")]
    NoSpace,
    #[error("the invite in that link is damaged")]
    Damaged,
}

impl Link {
    pub fn parse(input: &str) -> Result<Self, LinkError> {
        let mut url = url::Url::parse(input.trim()).map_err(|_| LinkError::NotALink)?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(LinkError::NotALink);
        }
        let fragment = url.fragment().unwrap_or_default().to_owned();
        let (mut join, mut secret, mut token, mut name) = (None, None, None, None);
        for (key, value) in url::form_urlencoded::parse(fragment.as_bytes()) {
            let value = Some(value.into_owned()).filter(|v| !v.is_empty());
            match &*key {
                "join" => join = value,
                "pair" => secret = value,
                "token" => token = value,
                "name" => name = value.as_deref().and_then(clean_name),
                _ => {}
            }
        }
        url.set_fragment(None);
        let relay = normalize_relay(url.as_str());
        if let Some(join) = join {
            let secret = join.parse().map_err(|_| LinkError::Damaged)?;
            return Ok(Self::Invite { relay, secret });
        }
        let pairing = Pairing::from_secret(&secret.ok_or(LinkError::NoSpace)?)
            .map_err(|_| LinkError::Damaged)?;
        Ok(Self::Space(SpaceLink {
            relay,
            pairing,
            token,
            name,
        }))
    }

    /// For an invite, takes it from the relay, which uses it up.
    pub async fn accept(self) -> crate::Result<Accepted> {
        match self {
            Self::Space(link) => Ok(Accepted {
                relay: link.relay,
                pairing: link.pairing,
                token: link.token,
                name: link.name,
                inviter: None,
            }),
            Self::Invite { relay, secret } => {
                let invite = crate::take_invite(&relay, &secret)
                    .await?
                    .ok_or(crate::Error::InviteGone)?;
                Ok(Accepted {
                    pairing: invite.pairing(),
                    token: invite.token.clone(),
                    name: clean_name(&invite.space_name),
                    inviter: clean_name(&invite.inviter),
                    relay,
                })
            }
        }
    }
}

impl SpaceLink {
    pub fn new(space: &Space, token: Option<&str>) -> Result<Self, yacs_core::Error> {
        Ok(Self {
            relay: space.relay.clone(),
            pairing: space.pairing()?,
            token: token.map(str::to_owned),
            name: Some(space.name.clone()),
        })
    }

    pub fn to_url(&self) -> String {
        let mut fragment = url::form_urlencoded::Serializer::new(String::new());
        // The secret is base64url and a dot: nothing to escape.
        let mut url = format!("{}/#pair={}", self.relay, self.pairing.to_secret());
        if let Some(token) = &self.token {
            fragment.append_pair("token", token);
        }
        if let Some(name) = &self.name {
            fragment.append_pair("name", name);
        }
        let rest = fragment.finish();
        if !rest.is_empty() {
            url.push('&');
            url.push_str(&rest);
        }
        url
    }
}

/// Trimmed, whitespace collapsed, at most [`MAX_NAME_CHARS`]; `None` if blank.
pub fn clean_name(name: &str) -> Option<String> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let name: String = name.chars().take(MAX_NAME_CHARS).collect();
    let name = name.trim_end();
    (!name.is_empty()).then(|| name.to_owned())
}

/// Trimmed, without a trailing slash, so one relay always has one key in `tokens`.
pub fn normalize_relay(url: &str) -> String {
    url.trim().trim_end_matches('/').to_owned()
}

/// Moves a spaces file that couldn't be read to `<name>.corrupt-<unix secs>`
/// beside it, so saving a space afterwards can't overwrite keys that may
/// still be in it. `None` if there's no file.
pub fn set_aside(path: &Path) -> io::Result<Option<PathBuf>> {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut aside = path.as_os_str().to_owned();
    aside.push(format!(".corrupt-{secs}"));
    let aside = PathBuf::from(aside);
    match std::fs::rename(path, &aside) {
        Ok(()) => Ok(Some(aside)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use yacs_core::{ChannelId, ChannelKey};

    use super::*;

    fn pairing(n: u8) -> Pairing {
        Pairing {
            channel_id: ChannelId::from_bytes([n; 32]),
            key: ChannelKey::from_bytes([n + 1; 32]),
        }
    }

    #[test]
    fn names_are_cleaned_and_default() {
        assert_eq!(clean_name("  Anna \t &  me "), Some("Anna & me".into()));
        assert_eq!(clean_name(" \n "), None);
        assert_eq!(clean_name(&"x".repeat(100)).unwrap().len(), MAX_NAME_CHARS);
        assert_eq!(
            clean_name(&format!("{} y", "x".repeat(MAX_NAME_CHARS - 1))),
            Some("x".repeat(MAX_NAME_CHARS - 1))
        );
        let space = Space::new("  ", "https://relay.example/ ", &pairing(1));
        assert_eq!(space.name, DEFAULT_SPACE_NAME);
        assert_eq!(space.relay, "https://relay.example");
        assert_eq!(space.pairing().unwrap(), pairing(1));
    }

    #[test]
    fn set_rename_and_leave() {
        let mut spaces = Spaces::default();
        assert_eq!(spaces.rename_current("Work"), None);
        assert_eq!(spaces.leave_current(), None);

        spaces.set_current(
            Space::new("Home", "https://a.example", &pairing(1)),
            Some("t".into()),
        );
        assert_eq!(spaces.token("https://a.example/"), Some("t"));
        assert_eq!(spaces.rename_current("  "), None);
        assert_eq!(spaces.rename_current(" Work "), Some("Work".into()));
        assert_eq!(spaces.current().unwrap().name, "Work");

        // Another relay: the first one's token goes with its space.
        spaces.set_current(Space::new("B", "https://b.example", &pairing(2)), None);
        assert_eq!(spaces.spaces.len(), 1);
        assert!(spaces.tokens.is_empty());

        spaces.set_current(
            Space::new("B", "https://b.example", &pairing(2)),
            Some("u".into()),
        );
        assert_eq!(spaces.leave_current().unwrap().name, "B");
        assert_eq!(spaces, Spaces::default());
    }

    #[test]
    fn links_round_trip() {
        let space = Space::new("Anna & me", "https://clip.example.com/yacs/", &pairing(1));
        let link = SpaceLink::new(&space, Some("s3cret &x")).unwrap();
        let url = link.to_url();
        let secret = pairing(1).to_secret();
        assert_eq!(
            url,
            format!(
                "https://clip.example.com/yacs/#pair={secret}&token=s3cret+%26x&name=Anna+%26+me"
            )
        );
        assert_eq!(Link::parse(&format!(" {url}\n")), Ok(Link::Space(link)));

        let Ok(Link::Space(bare)) = Link::parse(&format!("http://10.0.0.2:8080/#pair={secret}"))
        else {
            panic!("not a space link");
        };
        assert_eq!(bare.relay, "http://10.0.0.2:8080");
        assert_eq!((bare.token, bare.name), (None, None));
        let no_extras = SpaceLink {
            relay: "http://10.0.0.2:8080".into(),
            pairing: pairing(1),
            token: None,
            name: None,
        };
        assert_eq!(
            no_extras.to_url(),
            format!("http://10.0.0.2:8080/#pair={secret}")
        );

        for (bad, err) in [
            ("tundra velvet anchor", LinkError::NotALink),
            ("ftp://clip.example.com/#pair=x", LinkError::NotALink),
            ("https://clip.example.com/", LinkError::NoSpace),
            ("https://clip.example.com/#pair=v1.nope", LinkError::Damaged),
            ("https://clip.example.com/#join=v2.nope", LinkError::Damaged),
        ] {
            assert_eq!(Link::parse(bad), Err(err), "{bad}");
        }

        let secret = InviteSecret::generate().unwrap();
        let url = invite_url("https://clip.example.com/yacs/", &secret);
        assert_eq!(url, format!("https://clip.example.com/yacs/#join={secret}"));
        assert_eq!(
            Link::parse(&url),
            Ok(Link::Invite {
                relay: "https://clip.example.com/yacs".into(),
                secret
            })
        );
    }

    #[test]
    fn round_trips_through_json() {
        let mut spaces = Spaces::default();
        spaces.add(
            Space::new("Anna & me", "https://a.example", &pairing(1)),
            Some("t".into()),
        );
        let json = serde_json::to_string(&spaces).unwrap();
        assert!(json.contains("\"format\":2"), "{json}");
        assert_eq!(Spaces::from_json(&json).unwrap(), (spaces, 0));
        assert_eq!(
            Spaces::from_json("{}").unwrap().0,
            Spaces {
                format: 0,
                ..Spaces::default()
            }
        );
        assert!(Spaces::from_json("[]").is_err());
        assert!(Spaces::from_json("{\"spaces\": 3}").is_err());
    }

    #[test]
    fn unknown_fields_survive_a_save() {
        let secret = pairing(1).to_secret();
        let json = format!(
            r#"{{"format":3,"rooms":[1],"spaces":[{{"name":"A","relay":"https://a.example","secret":"{secret}","kind":"room","expires_at_ms":5}}]}}"#
        );
        let (spaces, skipped) = Spaces::from_json(&json).unwrap();
        assert_eq!((spaces.format, skipped), (3, 0));
        assert_eq!(spaces.spaces[0].extra["kind"], "room");
        let saved = serde_json::to_value(&spaces).unwrap();
        assert_eq!(saved["format"], FORMAT);
        assert_eq!(saved["rooms"], serde_json::json!([1]));
        assert_eq!(saved["spaces"][0]["kind"], "room");
        assert_eq!(saved["spaces"][0]["expires_at_ms"], 5);
    }

    #[test]
    fn bad_and_duplicate_entries_are_skipped() {
        let (one, two) = (pairing(1).to_secret(), pairing(2).to_secret());
        let json = format!(
            r#"{{"spaces":[
                {{"name":"A","relay":"https://a.example","secret":"{one}"}},
                {{"name":"broken","relay":"https://a.example","secret":"v1.nope"}},
                {{"name":"no secret","relay":"https://a.example"}},
                7,
                {{"name":"A again","relay":"https://a.example","secret":"{one}"}},
                {{"name":"B","relay":"https://b.example","secret":"{two}"}}
            ],"tokens":{{"https://a.example":"t"}}}}"#
        );
        let (spaces, skipped) = Spaces::from_json(&json).unwrap();
        assert_eq!(skipped, 4);
        let names: Vec<_> = spaces.spaces.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["A", "B"]);
        assert_eq!(spaces.token("https://a.example"), Some("t"));
    }

    #[test]
    fn a_file_from_0_8_reads() {
        let secret = pairing(1).to_secret();
        let json = format!(
            r#"{{"spaces":[{{"name":"My devices","relay":"https://a.example","secret":"{secret}"}}],"tokens":{{"https://a.example":"t"}}}}"#
        );
        let (spaces, skipped) = Spaces::from_json(&json).unwrap();
        assert_eq!((spaces.format, skipped), (0, 0));
        assert_eq!(spaces.current().unwrap().pairing().unwrap(), pairing(1));
        assert_eq!(spaces.token("https://a.example"), Some("t"));
    }

    #[test]
    fn adding_appends_and_keeps_tokens() {
        let mut spaces = Spaces::default();
        let a = Space::new("A", "https://a.example", &pairing(1));
        assert_eq!(spaces.add(a.clone(), Some("t".into())), 0);
        let b = Space::new("B", "https://a.example", &pairing(3));
        assert_eq!(spaces.add(b, None), 1);
        assert_eq!(spaces.token("https://a.example"), Some("t"));

        // The same space again updates it where it is, keeping its name.
        let again = Space::new("Other", "https://a.example/", &pairing(1));
        assert_eq!(spaces.add(again, Some("u".into())), 0);
        assert_eq!(spaces.spaces.len(), 2);
        assert_eq!(spaces.spaces[0].name, "A");
        assert_eq!(spaces.token("https://a.example"), Some("u"));

        assert_eq!(spaces.rename(1, " Work "), Some("Work".into()));
        assert_eq!(spaces.rename(5, "Work"), None);
        assert_eq!(spaces.index_of(&a.id()), Some(0));
        assert_eq!(spaces.remove(0).unwrap().name, "A");
        assert_eq!(spaces.token("https://a.example"), Some("u"));
        assert_eq!(spaces.remove(0).unwrap().name, "Work");
        assert!(spaces.tokens.is_empty());
        assert_eq!(spaces.remove(0), None);
    }

    #[test]
    fn ids_are_short_and_stable() {
        let a = Space::new("A", "https://a.example", &pairing(1));
        let renamed = Space::new("B", "https://b.example", &pairing(1));
        assert_eq!(a.id().len(), 16);
        assert!(a.id().chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(a.id(), renamed.id());
        assert_ne!(
            a.id(),
            Space::new("A", "https://a.example", &pairing(2)).id()
        );
        assert_eq!(a.channel(), pairing(1).channel_id.to_string());
    }

    #[test]
    fn finds_by_name_or_id() {
        let mut spaces = Spaces::default();
        for (name, n) in [("Home", 1), ("Work", 3), ("work", 5)] {
            spaces.add(Space::new(name, "https://a.example", &pairing(n)), None);
        }
        assert_eq!(spaces.find(" home "), Ok(0));
        let Err(FindError::Ambiguous { matches, .. }) = spaces.find("WORK") else {
            panic!("not ambiguous");
        };
        assert_eq!(matches.len(), 2);
        assert_eq!(matches[1], ("work".into(), spaces.spaces[2].id()));

        let id = spaces.spaces[2].id();
        assert_eq!(spaces.find(&id[..MIN_ID_PREFIX]), Ok(2));
        assert_eq!(spaces.find(&id.to_uppercase()), Ok(2));
        let channel = spaces.spaces[1].channel().to_owned();
        assert_eq!(spaces.find(&channel[..8]), Ok(1));
        // Too short for an id.
        assert_eq!(
            spaces.find(&id[..MIN_ID_PREFIX - 1]),
            Err(FindError::NotFound(id[..MIN_ID_PREFIX - 1].into()))
        );
        assert!(matches!(spaces.find("Nope"), Err(FindError::NotFound(_))));
    }

    #[test]
    fn replace_keeps_the_place() {
        let mut spaces = Spaces::default();
        spaces.add(Space::new("A", "https://a.example", &pairing(1)), None);
        spaces.add(
            Space::new("B", "https://b.example", &pairing(3)),
            Some("t".into()),
        );
        let old = spaces
            .replace(1, Space::new("B", "https://b.example", &pairing(5)))
            .unwrap();
        assert_eq!(old.pairing().unwrap(), pairing(3));
        assert_eq!(spaces.spaces[1].pairing().unwrap(), pairing(5));
        assert_eq!(spaces.token("https://b.example"), Some("t"));
        assert_eq!(spaces.replace(2, old), None);
    }

    #[test]
    fn spaces_an_old_join_dropped_come_back() {
        let a = Space::new("A", "https://a.example", &pairing(1));
        let b = Space::new("B", "https://b.example", &pairing(3));
        let c = Space::new("C", "https://c.example", &pairing(5));
        let mut prev = Spaces::default();
        prev.add(a.clone(), Some("ta".into()));
        prev.add(b.clone(), None);

        // An old `yacs join C`: only C, no format.
        let old_join = |spaces: Vec<Space>| Spaces {
            format: 0,
            spaces,
            ..Spaces::default()
        };
        let mut next = old_join(vec![c.clone()]);
        assert!(Spaces::restore_after_old_client(&prev, &mut next));
        let names: Vec<_> = next.spaces.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["C", "A", "B"]);
        assert_eq!(next.token("https://a.example"), Some("ta"));

        // An old `yacs leave`: a subset, left alone.
        let mut next = old_join(vec![b.clone()]);
        assert!(!Spaces::restore_after_old_client(&prev, &mut next));
        assert_eq!(next.spaces, std::slice::from_ref(&b));

        // A new build's file is never touched.
        let mut next = Spaces::default();
        next.add(c, None);
        assert!(!Spaces::restore_after_old_client(&prev, &mut next));
        assert_eq!(next.spaces.len(), 1);
    }
}
