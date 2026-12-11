use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use yacs_client::spaces::{
    Accepted, DEFAULT_SPACE_NAME, FindError, Link, LinkError, NEW_SPACE_NAME, Space, Spaces,
    clean_name, invite_url, normalize_relay,
};
use yacs_client::{Client, CodeOutcome, PUBLIC_RELAY, join_with_code, stream_of};
use yacs_core::api::{ClipMeta, Plan, ServerConfig, SpaceLimits};

use crate::content::Content;
use yacs_core::{Clip, ClipItem, Pairing, Payload};

mod big;
mod config;
mod content;
mod premium;
mod relay;
mod share;
mod update;

const EXAMPLES: &str = "\
Examples:
  yacs join 12-panda-tulip           once: a code or invite link from another device
  yacs space new                     or start a space on the free relay, then `yacs invite` other devices
  yacs space new --relay URL         the same on your own relay
  yacs send ~/.ssh/id_ed25519.pub    a text file arrives as text, an image as an image
  yacs send report.pdf               other files arrive as files
  yacs send disk.iso                 big files too, in chunks, with a progress line
  cat notes.txt | yacs send
  yacs send --text \"hello\"
  yacs recv > clip.txt
  yacs recv -o ~/Downloads           a file clip keeps its name in that folder
  yacs send --space Work notes.txt   another saved space than the first (`yacs spaces` lists them)
  yacs share report.pdf              a link for someone without YACS, to open twice within a day
  yacs fetch LINK -o ~/Downloads     saves what such a link holds in that folder
  yacs space upgrade                 make the space premium with a premium key (asks for it)
  yacs update                        get the newest version
  yacs relay update                  on the relay's machine: update the relay (Docker)";

/// Share your clipboard with your other devices through a YACS relay.
#[derive(Parser)]
#[command(name = "yacs", version, after_help = EXAMPLES)]
struct Cli {
    /// Relay URL, e.g. https://clip.example.com. Not needed after `yacs join`;
    /// new spaces default to the free relay. The older names, `--server` and
    /// YACS_SERVER, work too.
    #[arg(
        long = "relay",
        value_name = "URL",
        visible_alias = "server",
        env = "YACS_RELAY",
        global = true
    )]
    server: Option<String>,

    /// Your relay's account key (YACS_ACCESS_TOKEN on the relay): creating a
    /// space there needs it, joining one doesn't.
    #[arg(
        long = "account-key",
        visible_alias = "token",
        env = "YACS_TOKEN",
        hide_env_values = true,
        global = true
    )]
    token: Option<String>,

    /// A space's secret from `yacs space export`, instead of the saved space.
    /// Prefer the env var over the flag so it doesn't end up in your shell history.
    #[arg(long, env = "YACS_SPACE", hide_env_values = true, global = true)]
    space_secret: Option<String>,

    /// Which saved space to use, by its name or the start of its id (see
    /// `yacs spaces`). Defaults to the first one.
    #[arg(
        long,
        value_name = "NAME",
        global = true,
        conflicts_with = "space_secret"
    )]
    space: Option<String>,

    /// Name shown to your other devices. Defaults to the host name.
    #[arg(long, env = "YACS_DEVICE_NAME", global = true)]
    device_name: Option<String>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Join a space once, so other commands need no flags.
    ///
    /// Takes an invite link or code (on a computer in the space: Settings →
    /// Invite a device…, or `yacs invite`), asking for it if not given, checks
    /// it with the relay and adds the space to the ones saved, readable only
    /// by you. The first one saved is the default; --space picks another.
    #[command(alias = "pair")]
    Join {
        /// The invite link or code. A code can have spaces instead of dashes.
        invite: Vec<String>,
        /// What to call the space here. Defaults to the name in the link.
        #[arg(long)]
        name: Option<String>,
    },
    /// Leave the space: forget its key on this machine. Its clips stay for its
    /// other devices. With several spaces saved, --space says which.
    #[command(alias = "unpair")]
    Leave,
    /// List the spaces this machine is in: name, relay and id; `*` marks the
    /// default, which commands use without --space.
    Spaces,
    /// Invite another device: prints a link that works once, within 24
    /// hours, and in a terminal also shows a code to type on the other device,
    /// waiting until it's used.
    Invite {
        /// Only the code, and wait for it even when not in a terminal.
        #[arg(long)]
        code: bool,
    },
    /// Start, rename, export or upgrade a space.
    Space {
        #[command(subcommand)]
        command: SpaceCommand,
    },
    /// Send a file, a folder, text, or stdin.
    Send {
        /// File or folder to send; `-` or nothing reads stdin. Text files
        /// arrive as text, images (png, jpg, gif, webp) as images, other
        /// files as files (piped ones as stdin.bin). A folder arrives as a
        /// folder (on phones, as a zip).
        file: Option<PathBuf>,
        /// Send this text instead of a file.
        #[arg(short, long, conflicts_with = "file")]
        text: Option<String>,
        /// Send the file as a file, even if it's text or an image.
        #[arg(short = 'f', long, requires = "file")]
        as_file: bool,
        /// How long the relay keeps it, e.g. 5m, 1h, 24h. Defaults to the relay's default.
        #[arg(long, value_parser = humantime::parse_duration)]
        ttl: Option<Duration>,
    },
    /// List the space's clips, newest first.
    List,
    /// Print the newest clip, or the one with the given id.
    Recv {
        id: Option<String>,
        /// Write to a file instead of stdout. Required for images, and for
        /// files unless stdout is piped. An existing folder keeps the names
        /// of the clip's files.
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Delete one clip for all devices.
    Delete { id: String },
    /// Delete the space's whole history.
    Clear,
    /// Show the relay and its limits.
    Info,
    /// Update yacs to the latest release (checked against the release signature).
    Update {
        /// Only say whether there's a newer version.
        #[arg(long)]
        check: bool,
    },
    /// Make a link to a file, a folder, text or stdin, for someone without
    /// YACS: they can open it in a browser (or with `yacs fetch`) as often
    /// as --downloads allows, until it expires. Prints the link. With
    /// --device-name, the link says it's from that name.
    Share {
        /// File or folder to send; `-` or nothing reads stdin.
        file: Option<PathBuf>,
        /// Send this text instead of a file.
        #[arg(short, long, conflicts_with = "file")]
        text: Option<String>,
        /// Send the file as a file, even if it's text or an image.
        #[arg(short = 'f', long, requires = "file")]
        as_file: bool,
        /// How often it may be opened (the space's plan may allow fewer).
        #[arg(long, default_value_t = 2)]
        downloads: u32,
        /// How long the link works, e.g. 1h, 24h (the plan may allow less).
        /// Defaults to a day.
        #[arg(long, value_parser = humantime::parse_duration)]
        expires: Option<Duration>,
    },
    /// Open a link from `yacs share` (or "Send as link"): text to stdout, or
    /// what it holds saved in a folder with -o. Needs no space.
    Fetch {
        link: String,
        /// Save it in this folder, made if it isn't there, instead of
        /// writing text to stdout.
        #[arg(short, long, value_name = "DIR")]
        output: Option<PathBuf>,
    },
    /// List the space's open links, and those opened today; `yacs links
    /// stop <link>` stops one.
    Links {
        #[command(subcommand)]
        command: Option<LinksCommand>,
    },
    /// Stop one of the space's links (now `yacs links stop`).
    #[command(hide = true)]
    Unshare {
        /// The link, or its channel as `yacs links` shows it.
        link: String,
    },
    /// Manage a relay running on this machine.
    /// What a premium key upgrades: its spaces by space id, and by name where
    /// they're saved here. Asks for the key unless given.
    Premium {
        #[command(flatten)]
        key: PremiumKeyArg,
    },
    /// For the relay's owner: make, list and revoke premium keys, with the
    /// relay's account key (--account-key, or the one saved for --relay).
    Admin {
        #[command(subcommand)]
        command: AdminCommand,
    },
    Relay {
        #[command(subcommand)]
        command: RelayCommand,
    },
}

#[derive(Subcommand)]
enum LinksCommand {
    /// Stop a link, so nobody who hasn't opened it yet can.
    Stop {
        /// The link, or its channel as `yacs links` shows it.
        link: String,
    },
}

#[derive(Subcommand)]
enum SpaceCommand {
    /// Start a new space, on the relay given with --relay or else the free
    /// one, and add it to the ones saved.
    New {
        /// What to call the space here: "My devices" for the first one,
        /// "New space" after that.
        #[arg(long)]
        name: Option<String>,
    },
    /// Rename the space on this machine. Other devices keep their own name for it.
    Rename { name: String },
    /// Print the space's secret, for YACS_SPACE in scripts and containers
    /// (with YACS_RELAY). Anyone with it can read and send the space's clips.
    Export,
    /// Make the space premium with a premium key, for everyone in it; they
    /// don't need the key. The key isn't saved.
    Upgrade {
        #[command(flatten)]
        key: PremiumKeyArg,
    },
    /// Move premium to this space from another of the key's spaces (its
    /// space id, from `yacs premium`).
    MovePremium {
        #[arg(long, value_name = "SPACE_ID")]
        from: String,
        #[command(flatten)]
        key: PremiumKeyArg,
    },
    /// Put the space back on the free plan, freeing the key's slot; nothing
    /// in it is deleted. With a SPACE_ID from `yacs premium`, that space instead.
    Downgrade {
        space_id: Option<String>,
        #[command(flatten)]
        key: PremiumKeyArg,
    },
}

#[derive(clap::Args)]
struct PremiumKeyArg {
    /// The premium key (yacs_acct_…). Asked for if not given; prefer the
    /// env var over the flag, so it doesn't end up in your shell history.
    #[arg(long = "key", env = "YACS_PREMIUM_KEY", hide_env_values = true)]
    key: Option<String>,
}

#[derive(Subcommand)]
enum AdminCommand {
    /// Make or revoke a premium key.
    Key {
        #[command(subcommand)]
        command: AdminKeyCommand,
    },
    /// List the premium keys: id, spaces upgraded of how many, until when,
    /// and the note.
    Keys,
}

#[derive(Subcommand)]
enum AdminKeyCommand {
    /// Make a premium key and print it, once.
    New {
        /// How many spaces it upgrades at once (1 to 100).
        #[arg(long, default_value_t = 1)]
        spaces: u32,
        /// For you, e.g. who it's for. Only the admin commands show it.
        #[arg(long)]
        note: Option<String>,
        /// Last day it works (UTC), e.g. 2027-06-30. Without: until revoked.
        #[arg(long, value_name = "DATE")]
        until: Option<String>,
    },
    /// End a key: its spaces are on the free plan again, nothing deleted.
    Revoke {
        /// Its id, from `yacs admin keys` (k_…).
        id: String,
    },
}

#[derive(Subcommand)]
enum RelayCommand {
    /// Pull the newest relay image and restart the relay with it, using the
    /// compose files it was started with. Run it on the relay's machine.
    Update,
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let mut cli = Cli::parse();
    if cli.server.is_none() {
        cli.server = std::env::var("YACS_SERVER").ok().filter(|s| !s.is_empty());
    }
    match run(cli).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            std::process::ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<()> {
    if cli.token.as_deref().is_some_and(yacs_core::is_premium_key) {
        bail!(
            "that's a premium key, not the relay's account key: use it with `yacs space upgrade --key …`"
        );
    }
    match &cli.command {
        Command::Space {
            command: SpaceCommand::Upgrade { key },
        } => return premium::upgrade(&cli, key.key.as_deref(), None).await,
        Command::Space {
            command: SpaceCommand::MovePremium { from, key },
        } => return premium::upgrade(&cli, key.key.as_deref(), Some(from)).await,
        Command::Space {
            command: SpaceCommand::Downgrade { space_id, key },
        } => return premium::downgrade(&cli, key.key.as_deref(), space_id.as_deref()).await,
        Command::Premium { key } => return premium::status(&cli, key.key.as_deref()).await,
        Command::Admin { command } => {
            return match command {
                AdminCommand::Keys => premium::list_keys(&cli).await,
                AdminCommand::Key {
                    command:
                        AdminKeyCommand::New {
                            spaces,
                            note,
                            until,
                        },
                } => premium::new_key(&cli, *spaces, note.as_deref(), until.as_deref()).await,
                AdminCommand::Key {
                    command: AdminKeyCommand::Revoke { id },
                } => premium::revoke_key(&cli, id).await,
            };
        }
        Command::Join { invite, name } => {
            return join(&cli, &invite.join(" "), name.as_deref()).await;
        }
        Command::Space {
            command: SpaceCommand::New { name },
        } => return new_space(&cli, name.as_deref()).await,
        Command::Update { check } => return update::run(*check).await,
        Command::Relay {
            command: RelayCommand::Update,
        } => return relay::update(),
        Command::Leave | Command::Spaces | Command::Space { .. } => {
            return manage(&cli.command, cli.space.as_deref());
        }
        Command::Share { .. }
        | Command::Fetch { .. }
        | Command::Links { .. }
        | Command::Unshare { .. } => {
            return links(cli).await;
        }
        _ => {}
    }
    let (server, client) = connect(&cli)?;
    let device_name = device_name(&cli);

    match cli.command {
        Command::Join { .. }
        | Command::Leave
        | Command::Spaces
        | Command::Space { .. }
        | Command::Update { .. }
        | Command::Relay { .. }
        | Command::Share { .. }
        | Command::Fetch { .. }
        | Command::Links { .. }
        | Command::Unshare { .. }
        | Command::Premium { .. }
        | Command::Admin { .. } => {
            unreachable!("handled above")
        }
        Command::Invite { code } => {
            let saved = config::load(&config::path()?)?;
            let name = pick(&saved, cli.space.as_deref())?
                .map(|i| &saved.spaces[i])
                .filter(|s| {
                    s.relay == server && s.pairing().ok().as_ref() == Some(client.pairing())
                })
                .map_or(DEFAULT_SPACE_NAME, |s| s.name.as_str());
            if !code {
                let secret = client.invite(name, &device_name).await?;
                println!("{}", invite_url(&server, &secret));
                eprintln!(
                    "Works once, within 24 hours: open it on a phone, or paste it into Settings on a computer or into `yacs join`.\nWhoever opens it first joins \"{name}\", so only send it to the device you mean."
                );
            }
            if code || std::io::stderr().is_terminal() {
                offer_codes(&client, &server, name, &device_name, code).await?;
            }
        }
        Command::Send {
            file,
            text,
            as_file,
            ttl,
        } => {
            let (items, what) = match (text, file) {
                (Some(text), _) => {
                    let (item, what) = content::from_text(text);
                    (vec![item], what)
                }
                (None, Some(path)) if path != Path::new("-") => {
                    let config = client.config().await?;
                    match content::from_file(&path, as_file, config.inline_file_limit())? {
                        Content::Inline(items, what) => (items, what),
                        Content::Big(files, extra, what) => {
                            let (meta, what) =
                                big::send(&client, &config, files, extra, what, device_name, ttl)
                                    .await?;
                            print_sent(&what, &meta);
                            return Ok(());
                        }
                    }
                }
                (None, _) => {
                    let (config, limits) = client.check().await?;
                    let (item, what) = content::from_stdin(config.inline_max(limits.as_ref()))?;
                    (vec![item], what)
                }
            };
            let clip = Clip {
                created_at_ms: now_ms() as i64,
                device_name,
                items,
            };
            let meta = client.push(&Payload::Clip(clip), ttl).await?;
            print_sent(&what, &meta);
        }
        Command::List => print_list(&client.list().await?),
        Command::Recv { id, output } => {
            let found = match &id {
                Some(id) => client.get(id).await?,
                None => client.latest().await?,
            };
            let Some((meta, Payload::Clip(clip))) = found else {
                bail!("no clip found");
            };
            match stream_of(&clip) {
                Some(stream) => {
                    let empty = clip.empty_folders();
                    big::recv(&client, &meta.id, stream, &empty, output.as_deref(), false).await?
                }
                None => write_clip(&clip, output.as_deref())?,
            }
        }
        Command::Delete { id } => {
            if !client.delete(&id).await? {
                bail!("no clip with id {id}");
            }
        }
        Command::Clear => client.clear().await?,
        Command::Info => {
            let (c, limits) = client.check().await?;
            let version = c.version.as_deref().unwrap_or("before 0.2.0");
            println!("relay        {server} ({version})");
            match limits {
                Some(limits) => print_limits(&limits),
                None => {
                    println!("default ttl  {}", human_duration(c.default_ttl_secs * 1000));
                    println!("max ttl      {}", human_duration(c.max_ttl_secs * 1000));
                    println!("max clip     {}", human_size(c.max_size_bytes));
                    println!("history      {} clips", c.max_clips);
                }
            }
            match &c.chunked {
                Some(chunked) => println!(
                    "big files    yes, in chunks of {}",
                    human_size(chunked.chunk_size().into())
                ),
                None => println!("big files    no (relays from 0.3.0 take them)"),
            }
        }
    }
    Ok(())
}

/// `yacs share`, `fetch` and `links`.
async fn links(cli: Cli) -> Result<()> {
    match &cli.command {
        Command::Share {
            file,
            text,
            as_file,
            downloads,
            expires,
        } => {
            let args = share::ShareArgs {
                file: file.clone(),
                text: text.clone(),
                as_file: *as_file,
                downloads: *downloads,
                expires: *expires,
                // Only a name given: the host name isn't for strangers.
                from: cli.device_name.clone(),
            };
            share::share(&cli, args).await
        }
        Command::Fetch { link, output } => share::fetch(link, output.as_deref()).await,
        Command::Links { command: None } => share::links(&cli).await,
        Command::Links {
            command: Some(LinksCommand::Stop { link }),
        }
        | Command::Unshare { link } => share::stop(&cli, link).await,
        _ => unreachable!("only links"),
    }
}

fn print_limits(limits: &SpaceLimits) {
    let plan = match limits.plan {
        Plan::Free => "free",
        Plan::Unlimited => "the relay's own limits",
        Plan::Premium => "premium",
        Plan::Other => "other (update yacs to see it)",
    };
    println!("plan         {plan}");
    println!(
        "default ttl  {}",
        human_duration(limits.default_ttl_secs * 1000)
    );
    println!(
        "max ttl      {}",
        human_duration(limits.max_ttl_secs * 1000)
    );
    if let Some(max) = limits.max_clip_bytes {
        println!("max clip     {}", human_size(max));
    }
    if let Some(daily) = limits.daily_transfer_bytes {
        println!(
            "transfer     {} of {} today",
            human_size(limits.transfer_used_bytes),
            human_size(daily)
        );
    }
    println!("history      {} clips", limits.max_clips);
}

/// Shows codes until one is used (or Ctrl+C): a new one after a wrong guess
/// or when one expires.
async fn offer_codes(
    client: &Client,
    server: &str,
    space_name: &str,
    device_name: &str,
    only_code: bool,
) -> Result<()> {
    let mut first = true;
    loop {
        let offer = client.offer_code().await?;
        let nameplate = offer.nameplate();
        let code = offer.code();
        if only_code {
            println!("{code}");
        } else {
            eprintln!(
                "{}Or type this code on the other device: {code}",
                if first { "\n" } else { "" }
            );
        }
        if first {
            eprintln!(
                "It works while this runs (Ctrl+C stops it). The other device also needs the relay: {server}"
            );
            first = false;
        }
        let outcome = tokio::select! {
            outcome = client.complete_code(offer, space_name, device_name) => outcome?,
            _ = tokio::signal::ctrl_c() => {
                client.close_code(nameplate).await;
                return Ok(());
            }
        };
        match outcome {
            CodeOutcome::Joined { device } => {
                eprintln!("{device} joined \"{space_name}\".");
                return Ok(());
            }
            CodeOutcome::WrongCode => eprintln!("Someone typed a wrong code, so here's a new one."),
            CodeOutcome::Expired => {}
        }
    }
}

/// Shown to other devices. Defaults to the host name.
fn device_name(cli: &Cli) -> String {
    cli.device_name
        .clone()
        .unwrap_or_else(|| gethostname::gethostname().to_string_lossy().into_owned())
}

fn print_sent(what: &str, meta: &ClipMeta) {
    eprintln!(
        "sent {what}, expires in {}",
        human_duration(meta.expires_at_ms.saturating_sub(meta.created_at_ms))
    );
}

const NOT_IN_A_SPACE: &str =
    "not in a space: run `yacs join` with an invite link or code, or set YACS_RELAY and YACS_SPACE";

/// Flags and env vars win over the saved space, which is only used for its
/// own relay: a token never goes to a relay it wasn't saved for.
fn connect(cli: &Cli) -> Result<(String, Client)> {
    let flag_server = cli.server.as_deref().map(normalize_relay);
    let saved = config::load(&config::path()?)?;
    let space = pick(&saved, cli.space.as_deref())?.map(|i| &saved.spaces[i]);
    let (server, pairing) = match (&cli.space_secret, space) {
        (Some(secret), _) => {
            let pairing = Pairing::from_secret(secret.trim())
                .context("YACS_SPACE isn't a space's secret; print one with `yacs space export`")?;
            let server = flag_server.or_else(|| space.map(|s| s.relay.clone()));
            (server.context(NOT_IN_A_SPACE)?, pairing)
        }
        (None, Some(space)) => {
            if let Some(url) = flag_server.filter(|url| *url != space.relay) {
                bail!(
                    "this machine's space \"{}\" is on {}, not {url}; pick another with --space, or set YACS_SPACE",
                    space.name,
                    space.relay
                );
            }
            (space.relay.clone(), space.pairing()?)
        }
        (None, None) if std::env::var_os("YACS_PHRASE").is_some() => bail!(
            "YACS_PHRASE is no longer used: set YACS_SPACE to what `yacs space export` prints on a machine in the space"
        ),
        (None, None) => bail!(NOT_IN_A_SPACE),
    };
    let token = cli
        .token
        .clone()
        .or_else(|| saved.token(&server).map(str::to_owned));
    let client = Client::new(&server, token, pairing)?;
    Ok((server, client))
}

/// The saved space `--space` names, or else the first one; `None` if none
/// is saved.
fn pick(saved: &Spaces, query: Option<&str>) -> Result<Option<usize>> {
    let Some(query) = query else {
        return Ok((!saved.spaces.is_empty()).then_some(0));
    };
    match saved.find(query) {
        Ok(i) => Ok(Some(i)),
        Err(e @ FindError::NotFound(_)) if saved.spaces.is_empty() => {
            bail!("{e}: this machine isn't in a space yet")
        }
        Err(e @ FindError::NotFound(_)) => bail!("{e}; `yacs spaces` lists them"),
        Err(e) => bail!(e),
    }
}

async fn join(cli: &Cli, input: &str, name: Option<&str>) -> Result<()> {
    let input = if input.trim().is_empty() {
        if std::io::stdin().is_terminal() {
            eprintln!(
                "Paste an invite link or type the code (on a computer in the space: Settings → Invite a device…,\nor `yacs invite`)."
            );
        }
        prompt("Invite link or code: ")?
    } else {
        input.trim().to_owned()
    };
    let joining = if yacs_core::looks_like_code(&input) {
        let code: yacs_core::Code = input.parse()?;
        let relay = match &cli.server {
            Some(server) => normalize_relay(server),
            None => match config::load(&config::path()?)?.current() {
                Some(space) => space.relay.clone(),
                None => PUBLIC_RELAY.to_owned(),
            },
        };
        let invite = join_with_code(&relay, &code, &device_name(cli)).await?;
        Accepted {
            relay,
            pairing: invite.pairing(),
            token: invite.token.clone(),
            name: clean_name(&invite.space_name),
            inviter: clean_name(&invite.inviter),
        }
    } else {
        let link = Link::parse(&input).map_err(|e| match e {
            LinkError::ShareLink => anyhow::anyhow!(
                "{e}; open it with `yacs fetch <link>`, or in a browser"
            ),
            e => anyhow::anyhow!(
                "{e}; copy one on a computer in the space from Settings → Invite a device…, or run `yacs invite` there"
            ),
        })?;
        link.accept().await?
    };
    let name = name
        .or(joining.name.as_deref())
        .unwrap_or(DEFAULT_SPACE_NAME);
    let token = cli.token.clone().or(joining.token);
    let (token, config, _) = check(&joining.relay, token, &joining.pairing).await?;
    let space = Space::new(name, &joining.relay, &joining.pairing);
    let (path, space, again) = save_space(space, token)?;
    let from = joining
        .inviter
        .map(|device| format!(", invited by {device}"))
        .unwrap_or_default();
    let joined = if again { "Already in" } else { "Joined" };
    eprintln!(
        "{joined} \"{}\" on {} (relay {}{from}).",
        space.name,
        space.relay,
        relay_version(&config)
    );
    if config::is_desktop_apps(&path) {
        eprintln!(
            "Saved to {}, so the desktop app is in it too; `yacs leave` leaves it on both.",
            path.display()
        );
    } else {
        eprintln!("Saved to {}; `yacs leave` forgets it.", path.display());
    }
    Ok(())
}

async fn new_space(cli: &Cli, name: Option<&str>) -> Result<()> {
    let server = cli
        .server
        .as_deref()
        .map_or_else(|| PUBLIC_RELAY.to_owned(), normalize_relay);
    let pairing = Pairing::generate()?;
    let (token, config, limits) = check(&server, cli.token.clone(), &pairing).await?;
    let first = config::load(&config::path()?).map_or(true, |s| s.spaces.is_empty());
    let name = match name {
        Some(name) => name,
        None if first => DEFAULT_SPACE_NAME,
        None => NEW_SPACE_NAME,
    };
    let space = Space::new(name, &server, &pairing);
    let (path, space, _) = save_space(space, token)?;
    let plan = match limits.map(|l| l.plan) {
        Some(Plan::Free) => ", free plan; `yacs info` shows its limits",
        _ => "",
    };
    eprintln!(
        "Started \"{}\" on {} (relay {}{plan}).",
        space.name,
        space.relay,
        relay_version(&config)
    );
    eprintln!(
        "Saved to {}. Add other devices with the link from `yacs invite`.",
        path.display()
    );
    Ok(())
}

/// Proves the relay is reachable and lets this machine into the space
/// (registering a new one), asking for the account key if it takes one.
/// Returns the key that worked.
async fn check(
    server: &str,
    mut token: Option<String>,
    pairing: &Pairing,
) -> Result<(Option<String>, ServerConfig, Option<SpaceLimits>)> {
    loop {
        let client = Client::new(server, token.clone(), pairing.clone())?;
        match client.check().await {
            Ok((config, limits)) => return Ok((token, config, limits)),
            Err(yacs_client::Error::Unauthorized)
                if token.is_none() && std::io::stdin().is_terminal() =>
            {
                let entered = prompt_secret("The relay needs its account key: ")?;
                if entered.is_empty() {
                    bail!("the relay needs its account key to create a space");
                }
                if yacs_core::is_premium_key(&entered) {
                    bail!(
                        "that's a premium key, not the relay's account key: once the space is started, use it with `yacs space upgrade`"
                    );
                }
                token = Some(entered);
            }
            Err(e) => return Err(e).with_context(|| format!("couldn't reach {server}")),
        }
    }
}

/// Adds `space` to the saved ones, or updates it if it's there already
/// (keeping its name). Returns where it was saved, the space as saved and
/// whether it was there already.
fn save_space(space: Space, token: Option<String>) -> Result<(PathBuf, Space, bool)> {
    let path = config::path()?;
    // Joining again is how a damaged file is fixed, but not by overwriting
    // it. One that can't be read at all stays put: it may be fine.
    let mut saved = match config::load(&path) {
        Ok(saved) => saved,
        Err(e) if e.downcast_ref::<std::io::Error>().is_some() => return Err(e),
        Err(e) => {
            let aside = yacs_client::spaces::set_aside(&path)
                .with_context(|| format!("moving {} aside", path.display()))?;
            if let Some(aside) = aside {
                eprintln!("{e:#}. Kept it as {}.", aside.display());
            }
            Spaces::default()
        }
    };
    let again = saved.spaces.iter().any(|s| s.channel() == space.channel());
    let i = saved.add(space, token);
    config::save(&path, &saved)?;
    Ok((path, saved.spaces[i].clone(), again))
}

fn relay_version(config: &ServerConfig) -> &str {
    config.version.as_deref().unwrap_or("before 0.2.0")
}

/// The commands that only read or change the saved spaces.
fn manage(command: &Command, which: Option<&str>) -> Result<()> {
    let path = config::path()?;
    let mut saved = config::load(&path)?;
    let picked = pick(&saved, which)?;
    let current = || picked.context(NOT_IN_A_SPACE);
    match command {
        Command::Leave => {
            if which.is_none() && saved.spaces.len() > 1 {
                bail!(
                    "this machine is in {} spaces: say which to leave with --space NAME (`yacs spaces` lists them)",
                    saved.spaces.len()
                );
            }
            match picked.and_then(|i| saved.remove(i)) {
                Some(space) => {
                    config::save_or_remove(&path, &saved)?;
                    let also = if config::is_desktop_apps(&path) {
                        " (the desktop app too)"
                    } else {
                        ""
                    };
                    eprintln!(
                        "Left \"{}\"{also}. Its clips stay on {} for its other devices.",
                        space.name, space.relay
                    );
                }
                None => eprintln!("Not in a space."),
            }
        }
        Command::Spaces => {
            if saved.spaces.is_empty() {
                eprintln!("Not in a space. Join one with `yacs join`.");
            }
            for (i, space) in saved.spaces.iter().enumerate() {
                let default = if i == 0 { '*' } else { ' ' };
                let id = space.id();
                println!(
                    "{default} {}\t{}\t{}",
                    space.name,
                    space.relay,
                    &id[..SHORT_ID]
                );
            }
        }
        Command::Space {
            command: SpaceCommand::Rename { name },
        } => {
            let i = current()?;
            let old = saved.spaces[i].name.clone();
            let Some(name) = saved.rename(i, name) else {
                bail!("the name can't be empty");
            };
            config::save(&path, &saved)?;
            eprintln!("Renamed \"{old}\" to \"{name}\" on this machine.");
        }
        Command::Space {
            command: SpaceCommand::Export,
        } => {
            let space = &saved.spaces[current()?];
            println!("{}", space.secret());
            eprintln!(
                "Use it as YACS_SPACE, with YACS_RELAY={}. Anyone with it can read and send the space's clips.",
                space.relay
            );
        }
        _ => unreachable!("not a command that manages spaces"),
    }
    Ok(())
}

/// How much of a space's id `yacs spaces` prints: enough to tell spaces
/// apart, and `--space` takes it.
const SHORT_ID: usize = 8;

/// Shown as it's typed: an invite or a code works only once, and a typo
/// you can't see is hard to find.
fn prompt(label: &str) -> Result<String> {
    if std::io::stdin().is_terminal() {
        eprint!("{label}");
        std::io::stderr().flush().context("writing the prompt")?;
    }
    Ok(read_line()?.trim().to_owned())
}

/// Hidden when typed; read as a plain line when piped in.
fn prompt_secret(label: &str) -> Result<String> {
    let value = if std::io::stdin().is_terminal() {
        rpassword::prompt_password(label).context("reading input")?
    } else {
        read_line()?
    };
    Ok(value.trim().to_owned())
}

fn read_line() -> Result<String> {
    let mut line = String::new();
    if std::io::stdin()
        .lock()
        .read_line(&mut line)
        .context("reading input")?
        == 0
    {
        bail!("no input");
    }
    Ok(line)
}

/// Text formats go to stdout (plain text preferred); images need `--output`.
/// Files go into `--output` (a folder keeps their names), or one file to a
/// piped stdout.
fn write_clip(clip: &Clip, output: Option<&Path>) -> Result<()> {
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
        return write_files(&files, &empty, output);
    }

    let image = clip.items.iter().find_map(|i| match i {
        ClipItem::Image(image) => Some(image),
        _ => None,
    });
    let text = [0, 1, 2].iter().find_map(|&rank| {
        clip.items.iter().find_map(|i| match (rank, i) {
            (0, ClipItem::Text(t)) | (1, ClipItem::Html(t)) | (2, ClipItem::Rtf(t)) => Some(t),
            _ => None,
        })
    });

    match (output, image, text) {
        (Some(path), Some(image), _) => write_file(path, &image.data),
        (Some(path), None, Some(text)) => write_file(path, text.as_bytes()),
        (None, _, Some(text)) => {
            let mut stdout = std::io::stdout().lock();
            stdout.write_all(text.as_bytes())?;
            if stdout.is_terminal() && !text.ends_with('\n') {
                stdout.write_all(b"\n")?;
            }
            Ok(())
        }
        (None, Some(image), None) => bail!("clip is an image ({}); use --output FILE", image.mime),
        (_, None, None) => bail!("clip has no content this CLI can show"),
    }
}

/// `empty`: copied folders' empty folders, made only in an `--output` folder.
fn write_files(files: &[&yacs_core::File], empty: &[String], output: Option<&Path>) -> Result<()> {
    let listing = listing(files.iter().map(|f| (f.name.as_str(), f.data.len() as u64)));
    match (output, files) {
        (Some(dir), _) if dir.is_dir() => {
            let paths: Vec<Vec<String>> = files.iter().map(|f| f.safe_path()).collect();
            for (file, path) in files.iter().zip(folder_targets(dir, &paths, empty)?) {
                create_parent(&path)?;
                write_new_file(&path, &file.data)?;
                eprintln!("saved {}", path.display());
            }
            create_empty_folders(dir, empty)
        }
        (_, []) => bail!(
            "clip holds empty folders ({}); use --output FOLDER",
            empty.join(", ")
        ),
        (Some(path), [file]) => write_file(path, &file.data),
        (Some(path), _) => bail!(
            "clip has {} files; --output must be an existing folder, not {}",
            files.len(),
            path.display()
        ),
        (None, [file]) if !std::io::stdout().is_terminal() => {
            Ok(std::io::stdout().lock().write_all(&file.data)?)
        }
        (None, _) => bail!("clip holds {listing}; use --output FOLDER (or FILE)"),
    }
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<()> {
    std::fs::write(path, bytes).with_context(|| format!("writing {}", path.display()))
}

/// Like [`write_file`], but never over a file that's there already.
fn write_new_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let context = || format!("writing {}", path.display());
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .with_context(context)?
        .write_all(bytes)
        .with_context(context)
}

/// Where a clip's files go in `dir`, under their paths (from
/// `safe_path`: a copied folder's files go into that folder). Two with the
/// same path (ignoring case, as macOS and Windows do) are numbered like the
/// desktop app numbers them: `notes.txt`, `notes (1).txt`. Fails before
/// anything is written if one is there already, or a copied folder (of the
/// files, or of the `empty` folders): the CLI doesn't overwrite, nor mix
/// what arrives with what's there (where a link could lead elsewhere).
fn folder_targets(dir: &Path, paths: &[Vec<String>], empty: &[String]) -> Result<Vec<PathBuf>> {
    let folders = paths.iter().filter(|p| p.len() > 1).map(|p| p[0].clone());
    let folders: std::collections::BTreeSet<String> = folders
        .chain(empty.iter().map(|p| yacs_core::safe_path(p).remove(0)))
        .collect();
    for folder in folders {
        let path = dir.join(folder);
        if path.symlink_metadata().is_ok() {
            bail!("{} already exists", path.display());
        }
    }
    let mut chosen = std::collections::HashSet::new();
    let mut targets = Vec::with_capacity(paths.len());
    for parts in paths {
        let (name, parents) = parts.split_last().expect("never empty");
        let folder = parents.iter().fold(dir.to_owned(), |p, part| p.join(part));
        let key = parents.join("/").to_lowercase();
        let name = numbered(name)
            .find(|n| chosen.insert(format!("{key}/{}", n.to_lowercase())))
            .expect("some number is free");
        let path = folder.join(name);
        if path.exists() {
            bail!("{} already exists", path.display());
        }
        targets.push(path);
    }
    Ok(targets)
}

/// For `fetch`, where stopping would cost the link an open: `paths` and
/// `empty` with each name at the top (a file's, or a copied folder's)
/// that's in `dir` already numbered, `notes (1).txt`, `Photos (1)`, so
/// what arrives goes next to what's there, never over or into it.
fn fresh_roots(
    dir: &Path,
    paths: &[Vec<String>],
    empty: &[String],
) -> (Vec<Vec<String>>, Vec<String>) {
    let mut renamed = std::collections::HashMap::<String, String>::new();
    let mut taken = std::collections::HashSet::<String>::new();
    let mut fresh = |root: &str| -> String {
        let key = root.to_lowercase();
        if let Some(name) = renamed.get(&key) {
            return name.clone();
        }
        let name = numbered(root)
            .find(|n| !taken.contains(&n.to_lowercase()) && dir.join(n).symlink_metadata().is_err())
            .expect("some number is free");
        taken.insert(name.to_lowercase());
        renamed.insert(key, name.clone());
        name
    };
    let mut renaming = |mut parts: Vec<String>| {
        parts[0] = fresh(&parts[0]);
        parts
    };
    let paths = paths.iter().map(|p| renaming(p.clone())).collect();
    let empty = empty
        .iter()
        .map(|p| renaming(yacs_core::safe_path(p)).join("/"))
        .collect();
    (paths, empty)
}

/// Copied folders' empty folders (paths from another device) in `dir`.
fn create_empty_folders(dir: &Path, empty: &[String]) -> Result<()> {
    for path in empty {
        let folder = yacs_core::safe_path(path)
            .iter()
            .fold(dir.to_owned(), |p, part| p.join(part));
        std::fs::create_dir_all(&folder)
            .with_context(|| format!("creating {}", folder.display()))?;
        eprintln!("created {}", folder.display());
    }
    Ok(())
}

/// Creates the folders `path` goes into (from a copied folder).
fn create_parent(path: &Path) -> Result<()> {
    let parent = path.parent().expect("files go into a folder");
    std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))
}

/// `notes.txt (1.0 KB), Photos/ (12 files, 3.0 MB)`: a copied folder once.
fn listing<'a>(files: impl Iterator<Item = (&'a str, u64)>) -> String {
    let mut roots: Vec<(&str, bool, usize, u64)> = Vec::new();
    for (name, size) in files {
        let (root, in_folder) = match name.split_once('/') {
            Some((root, _)) => (root, true),
            None => (name, false),
        };
        match roots.iter_mut().find(|r| in_folder && r.1 && r.0 == root) {
            Some(r) => (r.2, r.3) = (r.2 + 1, r.3 + size),
            None => roots.push((root, in_folder, 1, size)),
        }
    }
    roots
        .iter()
        .map(|&(root, folder, count, size)| match folder {
            true => format!("{root}/ ({count} files, {})", human_size(size)),
            false => format!("{root} ({})", human_size(size)),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// `name`, then `name (1)`, `name (2)`, … keeping the extension.
fn numbered(name: &str) -> impl Iterator<Item = String> + '_ {
    let (stem, ext) = match name.rfind('.') {
        Some(dot) if dot > 0 => (&name[..dot], &name[dot..]),
        _ => (name, ""),
    };
    (0..).map(move |n| match n {
        0 => name.to_owned(),
        _ => format!("{stem} ({n}){ext}"),
    })
}

fn print_list(clips: &[ClipMeta]) {
    if clips.is_empty() {
        eprintln!("no clips");
        return;
    }
    let now = now_ms();
    println!(
        "{:<26}  {:>8}  {:>10}  {:>9}",
        "ID", "AGE", "EXPIRES IN", "SIZE"
    );
    for c in clips {
        println!(
            "{:<26}  {:>8}  {:>10}  {:>9}",
            c.id,
            human_duration(now.saturating_sub(c.created_at_ms)),
            human_duration(c.expires_at_ms.saturating_sub(now)),
            human_size(c.size),
        );
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is after 1970")
        .as_millis() as u64
}

/// Coarse, single-unit durations for tables: `45s`, `13m`, `2h`, `3d`.
fn human_duration(ms: u64) -> String {
    let secs = ms / 1000;
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m", secs / 60),
        3600..86_400 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86_400),
    }
}

fn human_size(bytes: u64) -> String {
    match bytes {
        0..1000 => format!("{bytes} B"),
        1000..1_000_000 => format!("{:.1} KB", bytes as f64 / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1} MB", bytes as f64 / 1e6),
        _ => format!("{:.1} GB", bytes as f64 / 1e9),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_names_in_a_clip_are_numbered() {
        let dir = tempfile::tempdir().unwrap();
        let names =
            ["notes.txt", "Notes.txt", "notes.txt", "README", "README"].map(|n| vec![n.to_owned()]);
        let paths = folder_targets(dir.path(), &names, &[]).unwrap();
        let got: Vec<_> = paths
            .iter()
            .map(|p| p.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(
            got,
            [
                "notes.txt",
                "Notes (1).txt",
                "notes (2).txt",
                "README",
                "README (1)"
            ]
        );
    }

    #[test]
    fn folders_keep_their_paths() {
        let dir = tempfile::tempdir().unwrap();
        let paths = ["Photos/a.jpg", "Photos/A.jpg", "a.jpg", "Photos/2024/a.jpg"]
            .map(yacs_core::safe_path);
        let got = folder_targets(dir.path(), &paths, &[]).unwrap();
        let photos = dir.path().join("Photos");
        assert_eq!(
            got,
            [
                photos.join("a.jpg"),
                photos.join("A (1).jpg"),
                dir.path().join("a.jpg"),
                photos.join("2024/a.jpg"),
            ]
        );
        let files = [
            ("Photos/a.jpg", 1000),
            ("x.txt", 5),
            ("Photos/b/c.jpg", 2000),
        ];
        assert_eq!(
            listing(files.into_iter()),
            "Photos/ (2 files, 3.0 KB), x.txt (5 B)"
        );

        // A folder of that name already there stops the clip; a loose file
        // of another name doesn't.
        std::fs::create_dir(dir.path().join("Photos")).unwrap();
        let err = folder_targets(dir.path(), &paths, &[]).unwrap_err();
        assert!(err.to_string().ends_with("Photos already exists"), "{err}");
        let err = folder_targets(dir.path(), &[], &["Photos/x".into()]).unwrap_err();
        assert!(err.to_string().ends_with("Photos already exists"), "{err}");
        assert!(folder_targets(dir.path(), &[vec!["b.txt".into()]], &["New".into()]).is_ok());
    }

    #[test]
    fn a_file_already_there_stops_the_whole_clip() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("b.txt"), "mine").unwrap();
        let names = ["a.txt", "b.txt"].map(|n| vec![n.to_owned()]);
        let err = folder_targets(dir.path(), &names, &[]).unwrap_err();
        assert!(err.to_string().ends_with("b.txt already exists"), "{err}");
        assert!(write_new_file(&dir.path().join("b.txt"), b"theirs").is_err());
        assert_eq!(std::fs::read(dir.path().join("b.txt")).unwrap(), b"mine");
    }
}
