# Release checklist

Checks after a release, on the real apps, instead of building on every platform first. Copy the release's section, tick it off, and delete it once the release is good.

## Before tagging

- [ ] CI is green on `main` for all three desktop platforms (the `desktop` jobs build and clippy the app on macOS, Windows and Linux).

## Every release

**Release run**
- [ ] The Release workflow is green, and the release page has the installers (`.dmg`, `-setup.exe`, `.msi`, `.AppImage`, `.deb`, `.rpm`, plus the fixed-name copies), the `yacs-cli-*` binaries with their `.sig` files, and the relay image `ghcr.io/jonasseifried/yacs:<version>`.

**Relay** (home server, in `deploy/`)
- [ ] Update it: `yacs relay update`, or `docker compose -f compose.nginx.yaml pull && docker compose -f compose.nginx.yaml up -d`.
- [ ] `curl -s https://yacs-relay.jonasseifried.com/api/v1/config` shows the new `version`.
- [ ] `docker compose -f compose.nginx.yaml logs --since 10m yacs` has no errors.

**Desktop** (each of macOS, Windows, Linux)
- [ ] The app updates itself (Settings → Updates, or the tray) and Settings shows the new version afterwards.
- [ ] The hotkey opens Spotlight; ⌘V / Ctrl+V sends the clipboard; ↵ copies a clip back.
- [ ] A clip sent from here shows up on the phone and the other computers, and the other way round: text, a screenshot, a file.

**Phone** (iPhone home-screen app, Android)
- [ ] Close and reopen the app while online (it loads the new version then); send and copy a clip.

**CLI**
- [ ] `yacs update`, then `yacs --version` shows the new version; `yacs send --text hi` and `yacs recv` work.

## 0.10.0

**Before updating the relay**
- [ ] `deploy/.env`: `YACS_MAX_TTL=7d` (premium clips last 24 h otherwise), `YACS_PREMIUM_MAX_SIZE` to fit the disk, and `YACS_DROPS`/`YACS_ABUSE_URL` as wanted.
- [ ] Back up the data volume (`accounts.json`; from now on `keys.json` too).

**Premium keys** (CLI, against the live relay)
- [ ] `yacs admin key new --relay https://yacs-relay.jonasseifried.com --spaces 2 --note test` prints a `yacs_acct_…` key once; `yacs admin keys` lists it as 0/2.
- [ ] `yacs space upgrade` with the key: `yacs info` shows the premium plan; `yacs premium` lists the space by its id and name.

**Premium in Settings** (macOS, Windows, Linux, phone)
- [ ] A free space on the free relay shows Upgrade to Premium…; pasting the key upgrades it: Premium badge and limits, the browser doesn't offer to save the key, and on the desktop Preferences offer the longer expiry at once.
- [ ] With the key's spaces all used, upgrading another space offers Move here; moving takes premium from the space named.
- [ ] Remove premium… puts the space back on the free plan; its clips stay.
- [ ] `yacs admin key revoke ID`: the key's spaces show the free plan on their next refresh, nothing deleted.

**Without Reset** (desktop, phone)
- [ ] A space's Settings has Leave but no Reset, and says how to leave someone out.

## 0.9.0

**Several spaces** (macOS, Windows, Linux, phone, CLI)
- [ ] Join a second space: Spotlight shows a tab per space (⌘1/⌘2, Ctrl off a Mac), the phone a picker at the top, `yacs spaces` both; the first space keeps its clips.
- [ ] A clip sent to the second space shows a dot on its tab elsewhere; Reset in Settings gives the space a new key, and Leave removes only that space.

**Share links** (desktop, phone, CLI)
- [ ] ⌘L in Spotlight on a file clip copies a link; it opens in a private browser window, says what it holds before Open, and downloads it; after the opens allowed it says it's used up.
- [ ] On the phone, Send as link with a big file; Settings lists the link with its size and opens left, and Stop link ends it.
- [ ] `yacs share notes.md`, then `yacs fetch <link> -o /tmp/x` saves `/tmp/x/notes.md`; again saves `notes (1).md`.

**Big files on a slow connection** (throttle the network, e.g. Network Link Conditioner or the browser's dev tools)
- [ ] Sending a 40 MB file: the bar says "starting…" with a moving stripe, then moves within a few seconds, and says "finishing…" at the end; the same on the phone and with `yacs send`.
- [ ] Downloading it on the phone: the bar moves from the first seconds and the file saves complete.
- [ ] A 5 MB photo sent as a clip: the phone's card reads Large clip, and opening it shows its download instead of a long Decrypting….

**Fetching ahead** (macOS, Windows, Linux)
- [ ] Send a 50 MB file from the phone, open Spotlight and wait a minute: ↵ copies it at once, without a download bar, and it's in Downloads.
- [ ] Send another, open Spotlight and press ↵ right away: the bar picks up where the fetch was, then it's copied.
- [ ] A file sent from this computer isn't fetched again (no new folder under the app's cache `prefetch`), and with Spotlight hidden nothing is fetched.

## 0.8.0

**Folders** (macOS, Windows, Linux)
- [ ] Copy a folder with subfolders, an empty folder and a symbolic link in Finder / Explorer and send it: Spotlight shows "Sent · … · 1 symbolic link wasn't sent", and the clip shows as one row ("Photos · 12 files · …").
- [ ] ↵ on another computer: `Photos` appears in Downloads with the same subfolders, the empty one included, and pastes into Finder / Explorer as the folder. ↵ again doesn't make `Photos (1)`.
- [ ] A folder over 8 MB uploads in the background and arrives the same way.
- [ ] `yacs send ~/some-folder`, then `yacs recv -o /tmp/x` rebuilds it.

**Folders** (iPhone, Android)
- [ ] Save a folder clip, small and over 8 MB: it arrives as one `Photos.zip` that unpacks to the folder, empty folders included.

## 0.7.9

**Sharing photos** (Android)
- [ ] Share 5 photos from the gallery to YACS and send: the clip lists all 5 files, and the computer gets all 5.
- [ ] Settings → tick "Send shared content right away", Save. Sharing a photo sends it without tapping Send; sharing a link does too. Unticked, it opens a draft as before.

**Copying several images** (Windows, macOS, Linux)
- [ ] Pick 4 image clips in Spotlight and copy: they're saved to Downloads and paste into Explorer / Finder or a chat app as 4 files.
- [ ] Picking two text clips copied from a spreadsheet still copies their text, a line apart.

## 0.7.8

**Saving an image** (macOS, Windows, Linux)
- [ ] Send a screenshot from the phone. In Spotlight, its footer shows "⌘S save to Downloads" (Ctrl+S off a Mac); a text or file clip doesn't.
- [ ] ⌘S / Ctrl+S saves it as "Image from <phone>.png" (or .jpg) in Downloads and says so; the clipboard is unchanged. Pressing it again doesn't make a copy.
- [ ] "Show in Finder" / "Show in Explorer" opens Downloads with the file selected; on Linux, "Show in folder" opens Downloads.

## 0.7.7

**Spotlight**
- [ ] With "Hide YACS after copying or sending a clip" ticked (the default), ↵ and ⌘V close Spotlight as before; unticked, Spotlight stays open after both, and Esc still closes it.
- [ ] A formatted clip (copied from a chat app or a web page) shows "⇧↵ as text"; ⇧↵ pastes it without formatting.

**Tray** (macOS, Windows, Linux)
- [ ] "Send clipboard" sends it (macOS and Linux show "Sent" by the icon for 2 s), and it shows up on the phone.
- [ ] "Copy newest clip" puts the newest clip on the clipboard; with no clips yet, Spotlight opens and says so.

**Phone**
- [ ] A one-line formatted clip from the Mac opens to a small preview, not a tall white box; a long one stops at about 40% of the screen and scrolls.
- [ ] The copy icon on a closed clip copies it without opening it; the Copied tag shows next to the details. Holding a clip still starts picking, and the icons go away while picking.
- [ ] A clip like "**op apps:** Settings" from a chat app shows "op apps: Settings" as its title; copied Python (`__init__`, `**kwargs`) keeps its title as it is.
- [ ] Android 13+: copying shows only Android's own "Copied" notice. iPhone: the YACS "Copied" toast still shows.
- [ ] Android: long-press the home-screen icon → Paste & send sends the clipboard (reinstall the app from Chrome if the shortcut doesn't show yet). Reloading afterwards doesn't send again.

## 0.7.6

**Shortcut over games** (Windows)
- [ ] In a game in borderless and in exclusive full screen, the shortcut does nothing; with the game on one monitor, clicking into a window on the other and pressing it opens Spotlight.
- [ ] A maximized browser, with the taskbar set to auto-hide, still opens Spotlight; so does the desktop. Unticking the setting makes the shortcut work over the game again.

**Picking several clips**
- [ ] Spotlight: ⌘-click (Ctrl-click on Windows/Linux), Shift-click and Shift+arrows pick several; ↵ copies their text a line apart, or their files together; delete removes them and undo brings them back. Copied clips show "Copied".
- [ ] Phone: holding a clip starts picking, taps add more, Copy copies their text; one picked image copies as an image. Android's own long-press menu doesn't show.
- [ ] Web on a computer: Ctrl/⌘-click and Shift-click pick, Esc stops picking.

## 0.7.5

**Watchtower** (the relay on 0.7.4 until then)
- [ ] A one-off Watchtower run (`--run-once --label-enable`) updates the relay: `/api/v1/config` shows 0.7.5 afterwards.

**Stats page**
- [ ] `https://yacs-relay.jonasseifried.com/stats` on the phone and a computer: a wrong key says so, the stats key shows the numbers and charts, and reopening the page doesn't ask again.

## 0.7.4

**Linux .deb after an in-app update** (on GNOME Wayland, 0.5.3 → 0.7.3 left Spotlight unable to open until the .deb was reinstalled; cause unknown)
- [ ] With only the .deb installed, update from the previous version inside the app. Afterwards, both `yacs-desktop --toggle` (the GNOME shortcut) and the tray's "Open YACS" open Spotlight. If they don't: run `pgrep -af yacs-desktop` and `yacs-desktop --toggle` from a terminal, note the output, then quit and start YACS from the app menu and try again.

**Relay stats**
- [ ] On the server, `git pull` in `/srv/yacs` (the compose file passes `YACS_STATS_TOKEN` on now) and set the key in `deploy/.env`, then update the relay.
- [ ] `curl -H "Authorization: Bearer <stats key>" https://yacs-relay.jonasseifried.com/api/v1/stats` shows totals; without the key it's a 401.
- [ ] A minute later, `stats.json` is in the data volume: `docker run --rm -v deploy_yacs-data:/data alpine ls -l /data`.
- [ ] Uptime Kuma's Json Query monitors (README, Watching the relay) are green.

**Update offered on a window opening** (from 0.7.3)
- [ ] Opening Spotlight or Settings (an hour after the last check) offers 0.7.4 in Settings and the tray, with nothing checking in between.

**Live updates on Linux** (they never started when a window opened)
- [ ] With Spotlight open, copy something on the phone: it shows up in Spotlight by itself.
- [ ] Show an invite code in Settings and use it on another device: Settings says it joined.
