# YACS

**Yet Another Clipboard Service**: copy on one device, paste on another. End-to-end encrypted, no accounts, free and open source.

**On a computer:** [download YACS for macOS, Windows or Linux](https://github.com/JonasSeifried/yacs/releases/latest)\
**On a phone or tablet:** nothing to download, [open YACS in the browser](https://yacs-relay.jonasseifried.com)\
**On a server or over SSH:** the [`yacs` command](#command-line)

- **On your computer**, press `⌘⇧Space` (Mac) or `Ctrl+Shift+Space` (Windows, Linux) for a Spotlight-style panel. `⌘V` / `Ctrl+V` sends what's on your clipboard; `↵` copies a clip back with every format it had: text, formatted text (HTML, RTF), images; `⇧↵` copies formatted text as plain text. `⌘`/`Ctrl`-click or `Shift`-click to pick several and copy them together (their text a line apart, or all their files). Clips you've copied are marked **Copied**. The tray icon can send the clipboard or copy the newest clip without opening the panel. On Windows, the shortcut does nothing while a full-screen app, like a game, is in front; turn that off in Settings.
- **Files too**: copy a file and send it like anything else. It arrives in Downloads and on the clipboard.
- **On your phone or tablet**, YACS is a web app. Scan a QR code from another device and it's in; add it to your home screen to use it like any other app. Tap the copy icon on a clip to copy it without opening it, or hold a clip to pick several and copy their text together. On Android, long-press the home-screen icon for **Paste & send**.
- **From a terminal**, `yacs send` and `yacs recv` do the same, for servers and scripts.
- **Several spaces**: your own devices in one, a friend or a team in another, side by side. The panel shows a tab per space (`⌘1`–`⌘9` / `Ctrl+1`–`Ctrl+9` switch, a dot marks new clips), the phone app a picker at the top, and `yacs --space NAME` picks one in a terminal. Joining a space keeps the others.

Clips go through a small server, the relay, that can't read them and forgets them when they expire (15 minutes by default). Use the free one, which the apps are set up for, or run your own in a few minutes.

## Get started

1. **Start on one device.** Install YACS on your computer from the [latest release](https://github.com/JonasSeifried/yacs/releases/latest), or open [the web app](https://yacs-relay.jonasseifried.com) on a phone or tablet. Choose **I'm new to YACS**.

   | | |
   | --- | --- |
   | macOS | `YACS_…_universal.dmg` (Apple silicon and Intel) |
   | Windows | `YACS_…_x64-setup.exe`, or the `.msi`. Windows may warn that the app is unrecognized: click **More info → Run anyway**. |
   | Linux | `YACS_…_amd64.AppImage`, or the `.deb` / `.rpm`. See the [Linux tips](#linux-tips). |

   The app updates itself from then on. This starts a space: a key that only your devices have, which encrypts every clip. It's called "My devices"; rename it whenever you like.
2. **Add your other devices.** Right after that, YACS shows a QR code and a link, each good for one device within 24 hours, and a short code like `7-tulip-apple` that works while it's on screen. Later, find them under Settings → **Invite a device**.
   - **Phone or tablet:** scan the QR code with the camera. On iPhone and iPad, add YACS to your home screen first and scan from inside it (see the [phone tips](#phone-tips)).
   - **Another computer:** install YACS there, choose **I already use YACS on another device** and type the code, or paste the link.
   - **A server:** `yacs join` with the link or code (see [Command line](#command-line)).

   A wrongly typed code is used up and the other device shows a new one, so codes can't be guessed by trying.

### Phone tips

- **iPhone and iPad:** add YACS to the home screen *before* joining. Open [yacs-relay.jonasseifried.com](https://yacs-relay.jonasseifried.com) (or your own relay) in Safari, tap Share → **Add to Home Screen**, open YACS from there, choose **I already use YACS on another device** and tap **Scan QR code**. The home screen app doesn't share storage with Safari, so joining in a browser tab doesn't carry over.
- **Android:** Chrome is recommended (menu → **Install app**).
- For big files, keep the screen on until the upload or download is done: phones pause apps in the background.

### Linux tips

- Make the `.AppImage` executable (`chmod +x`) and run it, or install the `.deb` / `.rpm`. All three update themselves; the packages ask for your password to install an update.
- The tray icon needs AppIndicator support. Ubuntu has it; on other GNOME desktops, add the "AppIndicator and KStatusNotifierItem Support" extension.
- On Wayland, apps can't set global shortcuts, so bind `yacs-desktop --toggle` (with the AppImage: its path, then `--toggle`) to a shortcut in your desktop's keyboard settings. YACS Settings shows the exact command and where to add it (GNOME, KDE, Hyprland, Sway).
- The command line isn't bundled on Linux; install it as below.

## How it's private

Every clip is encrypted on your device, with your space's key (XChaCha20-Poly1305), before it leaves. The relay stores encrypted blobs under a random channel id until they expire, then deletes them. It never sees what you copied, its format, your device names or your space's name; it does see the blobs' sizes and expiry times.

Invites are sealed the same way. The relay hands an invite to the first device that opens its link and then forgets it, without being able to open it. If someone else got there first, your device is told the invite was already used.

**Links** ("Send as link" in the apps, `yacs share`) are for someone without YACS: the clip goes into a throwaway channel of its own, under a fresh random key that only the link carries, after the `#`, which browsers never send to the relay. The recipient's browser decrypts it, shows text as plain text and images as images (never as a web page), and downloads files. The relay learns which space made the link, how big it is, when it expires, and when and how often it's downloaded, plus the recipient's IP address, in memory only, for rate limits. A clip whose files went to the relay in chunks is shared by reading those chunks from the relay and sealing them again for the link, so the relay also sees which of the space's clips was shared. It never sees what's in it, file names or which device sent it. Next to the link, the sender leaves a short preview sealed with the link's key (text, photo or files, how big, and the sender's name if they gave the device one), padded to one size, so the page can say what it is before anything downloads; only those with the link can read it. Only the device that made the link can upload to it. The page asks before downloading anything, so a messenger's link preview doesn't use it up. Once it has been opened as often as allowed, or its time is up, the relay deletes it; the space's devices see its links (in Settings, or `yacs links`) and can stop one. How often a link opens is a soft limit: so that a download cut off at the end can be finished, the relay serves it again for 10 minutes after the last open, and anyone with the link could use that, so the apps offer twice or more, never "once". A link is only as private as the places it was sent to: anyone who has it can open it while it works. The relay remembers an ended link for 7 days; after that, someone who kept the link could make a new link at the same address and put their own content behind it, with a preview naming anyone they like, so don't trust an old link that suddenly works again.

## The free relay

`yacs-relay.jonasseifried.com` is a relay anyone can use, run by YACS's author as a free service, with no uptime guarantee. The apps use it unless you choose your own. It sees what any relay sees (see above), plus your IP address, which it keeps in memory only, to limit new spaces and requests per address. It counts totals per hour and day (requests, bytes, clips, spaces used), never per space or address.

To keep it free and hard to abuse, spaces on it have limits:

- clips and files up to **10 MB**
- kept up to **1 hour**
- **500 MB** of transfer per space a day

The apps show these limits and only offer what fits. For bigger files and longer expiry, [run your own relay](#run-your-own-relay).

Links ("Send as link") work on the free relay too, kept small since a public file host is easy to abuse: up to 10 MB, opened twice within an hour, 3 open per space. On your own relay, every space you make sends links with your own limits (`YACS_DROPS` says which spaces may: `owner`, the default, `all` or `off`).

## Command line

`yacs` sends and receives clips from a terminal, e.g. on a server with no clipboard of its own. On Linux:

```sh
mkdir -p ~/.local/bin
curl -fsSLo ~/.local/bin/yacs https://github.com/JonasSeifried/yacs/releases/latest/download/yacs-cli-linux-$(uname -m)
chmod +x ~/.local/bin/yacs
yacs join 12-panda-tulip   # the code or link from a computer in the space: Settings → Invite a device…
```

On a Mac or Windows PC with the desktop app, use Settings → Command line → **Install command** instead: it updates along with the app. On a computer with the desktop app, `yacs` uses the app's spaces, so both are always in the same space: joining or leaving with one does it for the other too. (`yacs-cli-macos` and `yacs-cli-windows-x86_64.exe` are also on the [releases page](https://github.com/JonasSeifried/yacs/releases).) Once it's in a space:

```sh
yacs send ~/.ssh/id_ed25519.pub   # text files arrive as text, images as images
yacs send report.pdf              # other files as files (--as-file for any file)
yacs send disk.iso                # big files too, in chunks, with a progress line
some-command | yacs send          # or send stdin; the final newline is dropped
yacs send --text "hello"
yacs recv > clip.txt              # the newest clip; `yacs list` shows the others
yacs recv -o ~/Downloads          # a file clip, under its own name
yacs update                       # the newest version, checked against the release signature
```

For someone without YACS, send a link instead (where the space's plan has links, see [Run your own relay](#run-your-own-relay)). They open it in any browser, or with `yacs fetch`:

```sh
yacs share report.pdf             # prints the link; it can be opened twice within a day
yacs share --downloads 3 --expires 2h photos/
yacs share --text "the wifi password"
yacs links                        # the space's links, with how often they may still be opened
yacs links stop <link>            # stops one
yacs fetch <link> -o ~/Downloads  # saves what a link holds in that folder, no space needed
```

The space is saved in `~/.config/yacs/cli.json`, readable only by you; `yacs spaces` shows it, `yacs space rename` renames it and `yacs leave` forgets it. Joining or starting another space adds it: `yacs spaces` lists them (`*` marks the default, which commands use unless `--space NAME` picks another, by name or the start of its id), e.g. `yacs send --space "Anna & me" notes.txt`. On a machine without other devices, `yacs space new` starts a space on the free relay (`--relay URL` for your own, `--account-key` if it has one) and `yacs invite` prints a link for the others, then shows a code and waits until it's typed. `yacs info` shows the space's limits. Scripts can skip the saved space and set `YACS_RELAY` and `YACS_SPACE` (from `yacs space export`) instead (`YACS_SERVER` works too).

## Run your own relay

Your own relay has no free-plan limits: files of any size (big ones go through in encrypted 4 MB chunks, so no device holds a whole file in memory), and clips kept up to a day, or longer if you allow it.

You need a machine with Docker, a domain pointing at it, and ports 80 and 443 open. Caddy gets the HTTPS certificate, which the phone app needs.

```sh
git clone https://github.com/JonasSeifried/yacs.git
cd yacs/deploy
cp .env.example .env   # set YACS_DOMAIN and YACS_ACCESS_TOKEN
docker compose up -d
```

Then open `https://your-domain` to check it's up, and press **Use my own relay** (its URL and account key) in the desktop app's Settings, under **I'm new to YACS**. The devices you invite don't need the account key.

**Already running nginx?** Use `compose.nginx.yaml` instead, which starts only the relay, on `127.0.0.1:8080`, and put [`nginx.conf`](deploy/nginx.conf) in front of it (the steps are at the top of that file; `certbot --nginx` adds HTTPS):

```sh
docker compose -f compose.nginx.yaml up -d
```

| Setting | Default | |
| --- | --- | --- |
| `YACS_ACCESS_TOKEN` | unset | The relay's account key: creating a space needs it, joining one doesn't. Set it whenever the relay is reachable from the internet. |
| `YACS_STATS_TOKEN` | unset | A key that only reads the relay's usage totals, for a monitor (see [Watching the relay](#watching-the-relay)). The account key reads them too. |
| `YACS_DEFAULT_TTL` | `15m` | Expiry when a client doesn't choose one. |
| `YACS_MAX_TTL` | `24h` | Longest expiry a client may choose (`7d` shows up in the apps once allowed). |
| `YACS_MAX_SIZE` | `20MB` | Largest clip sent in one piece. Bigger files go in chunks, which only `YACS_MAX_DISK` limits. |
| `YACS_MAX_CLIPS_PER_CHANNEL` | `50` | History length; the oldest clip goes first. |
| `YACS_MAX_DISK` | `25GB` | Total storage for all channels. An upload counts in full from its start. |
| `YACS_BIND` / `YACS_DATA_DIR` | `0.0.0.0:8080` / `./data` | Set by the Docker image to `/data`. |
| `YACS_VERSION` | `latest` | Compose only: image tag to run, e.g. `0.5.2`. |
| `YACS_PORT` | `8080` | `compose.nginx.yaml` only: the localhost port nginx proxies to. |
| `YACS_DROPS` | `owner` | Who may send links ("Send as link", `yacs share`): `owner` (spaces made with the account key; on a relay without one, every space), `all` (free spaces on a public relay too) or `off`. |
| `YACS_DROP_MAX_TTL` / `YACS_DROP_MAX_DOWNLOADS` | `YACS_MAX_TTL` / `10` | How long the owner's links work at most, and how often they may be downloaded (at most 1000). |
| `YACS_ABUSE_URL` | unset | Where to report a link; `/abuse` redirects to it and the page that opens links shows it. The owner takes a link down with `DELETE /api/v1/drops/{channel}` and the account key. |

**A public relay** like the free one: set `YACS_PUBLIC=true`, and anyone may create spaces on a free plan (`YACS_FREE_MAX_SIZE` `10MB` per clip, `YACS_FREE_MAX_TTL` `1h`, `YACS_FREE_DAILY_TRANSFER` `500MB` per space, `YACS_FREE_MAX_DISK` for all free spaces together, half of `YACS_MAX_DISK` by default, so they leave the rest to yours), with limits per IP address (`YACS_NEW_SPACES_PER_IP` `10` a day, `YACS_REQUESTS_PER_MINUTE` `600`, `YACS_FREE_DAILY_UPLOAD_PER_IP` `1GB` a day to free spaces). Free spaces send links only with `YACS_DROPS=all`, and then two opens each, 3 open per space, `YACS_FREE_DROP_MAX_SIZE` `10MB`, `YACS_FREE_DROP_MAX_TTL` `1h` and `YACS_NEW_DROPS_PER_IP` `10` a day. Spaces created with `YACS_ACCESS_TOKEN` keep the limits in the table.

**Premium spaces** on a public relay with `YACS_ACCESS_TOKEN`: `yacs admin key new --spaces 2 --note "Anna"` (with `--relay` and the account key, `--until 2027-06-30` to end it then) prints a premium key (`yacs_acct_…`) once; give it to someone, and in a space's Settings (or `yacs space upgrade`) it upgrades that space for everyone in it: `YACS_PREMIUM_MAX_SIZE` `5GB` per clip, `YACS_PREMIUM_MAX_TTL` `7d` (never longer than `YACS_MAX_TTL`, so raise that too), `YACS_PREMIUM_DAILY_TRANSFER` `20GB` per space, and premium and free spaces together fill at most `YACS_PREMIUM_MAX_DISK` (three quarters of `YACS_MAX_DISK` by default); premium links work up to 3 days, 5 opens, 1 GB, 10 open per space. `yacs admin keys` lists the keys and how many spaces each upgrades, `yacs admin key revoke ID` puts its spaces back on the free plan (nothing is deleted). Keys are kept as hashes in `keys.json` next to `accounts.json`; back both up.

The reverse proxy must set `X-Forwarded-For` to the client's address, as both setups here do; `curl https://your.relay/api/v1/address` shows the address the relay counts for you, which should be your public IP. Behind Cloudflare, see the notes in `deploy/nginx.conf`. Point `YACS_PRIVACY_URL` and `YACS_IMPRINT_URL` at your privacy policy and imprint; the phone app links them.

Without Docker: `cargo build --release -p yacs-server` (after building the web app, see [Development](#development)) gives a single binary; put it behind any HTTPS reverse proxy. Keep that proxy's access log off or path-free: request paths contain channel ids. The proxy must accept request bodies above `YACS_MAX_SIZE`, and at least 5 MB for the chunks of big files (nginx: `client_max_body_size 25m`; its default of 1 MB is too small). Cloudflare's limits are fine.

### Watching the relay

`https://your.relay/healthz` answers `ok` while the relay runs. Point an uptime monitor at it (Uptime Kuma: an HTTP(s) monitor, or HTTP(s) – Keyword with `ok`). Going through the public URL also checks your proxy and certificate.

`https://your.relay/api/v1/stats`, with `Authorization: Bearer <key>` (the account key, or `YACS_STATS_TOKEN` so the monitor can't do anything else), shows how much the relay is used: totals only, never per space or address.

- `last_hour` and `today`: requests, `bytes_in` and `bytes_out`, `clips` stored, `new_spaces`, `active_spaces`, and how many requests were refused: `limited` (rate limits and quotas), `too_large`, `storage_full`, `unauthorized`, `errors`
- `hours` (the last 48) and `days` (up to 90): the same per hour and day, kept across restarts in `stats.json` in the data directory
- right now: `disk_used_bytes` of `disk_max_bytes`, `listeners` (devices connected for live updates) and `spaces` (`owner`, `free`, `active_today`, `active_week`)

To look at them, open `https://your.relay/stats` and enter the key: it shows the numbers and charts per day and per hour, and keeps the key in that browser only. Or as JSON:

```sh
curl -H "Authorization: Bearer $YACS_STATS_TOKEN" https://your.relay/api/v1/stats
```

To be warned when something's off, add Uptime Kuma monitors of the type HTTP(s) – Json Query on that URL, with the header `{"Authorization": "Bearer <stats key>"}`, expected value `true`, and an expression such as:

| Warns when | Json Query |
| --- | --- |
| over 2 GB went through in the last hour | `last_hour.bytes_in + last_hour.bytes_out < 2000000000` |
| the disk is 80 % full | `disk_used_bytes < disk_max_bytes * 0.8` |
| lots of requests are refused (abuse, or limits too tight) | `last_hour.limited + last_hour.too_large < 500` |
| the relay fails requests | `last_hour.errors + last_hour.storage_full = 0` |

### Updating the relay

The relay is a Docker image, `ghcr.io/jonasseifried/yacs`. With `yacs` on the relay's machine, `yacs relay update` finds the relay container, pulls the new image and restarts it with the compose files it was started with (it needs to be allowed to use Docker, so maybe `sudo`). `yacs update` mentions it when the relay is behind, and desktop Settings shows a hint when the relay is older than the apps. By hand, in `deploy/`:

```sh
docker compose pull && docker compose up -d
# nginx setup:
docker compose -f compose.nginx.yaml pull && docker compose -f compose.nginx.yaml up -d
```

To update it automatically, point a tool like Watchtower at the relay container; it follows `latest` unless you pinned `YACS_VERSION`.

## Development

Needs Rust (stable), Node 22+, pnpm, and [`wasm-pack`](https://rustwasm.github.io/wasm-pack/) for the web app. The desktop app on Linux also needs [Tauri's system libraries](https://v2.tauri.app/start/prerequisites/#linux) and `libdbus-1-dev`.

```sh
pnpm install
cargo run -p yacs-server -- --data-dir /tmp/yacs --bind 127.0.0.1:8080   # a local relay
pnpm desktop        # the desktop app (Tauri dev)
pnpm web            # the web app on http://localhost:1420, proxying /api to the relay
pnpm web:build      # build ui/dist/web, which yacs-server embeds in release builds
cargo run -p yacs-cli -- send --text hi   # the command-line client
cargo test --workspace && pnpm ui:test
```

The design, protocol and roadmap are in [PLAN.md](PLAN.md). Bug reports and ideas are welcome in [issues](https://github.com/JonasSeifried/yacs/issues).

## License

[AGPL-3.0](LICENSE). Use it and self-host it freely, for yourself or your company. If you change YACS and let others use your version, including as a hosted relay, you have to publish your changes under the same license.
