// Mirrors of the Rust types that cross the IPC boundary.

/** `yacs_core::api::ClipMeta`: what the relay knows about a clip. */
export interface ClipMeta {
  id: string;
  created_at_ms: number;
  expires_at_ms: number;
  /** Everything stored, chunks included. */
  size: number;
  /** The files are stored as chunks next to the clip, which stays small. */
  chunked?: boolean;
}

/** A decrypted clip, as the desktop's `ClipView` (Rust) shows it. */
export interface ClipView {
  meta: ClipMeta;
  deviceName: string;
  /** Capped for the preview; `textTruncated` says whether it was cut. */
  text: string | null;
  textTruncated: boolean;
  /** Raw, unsanitized HTML from the sender; null when absent or too large to preview. */
  html: string | null;
  /** The clip has HTML, previewed or not. */
  hasHtml: boolean;
  rtf: boolean;
  image: ImageInfo | null;
  files: FileInfo[];
  /** Copied folders' empty folders, named like the files (`Photos/empty`). */
  emptyFolders: string[];
}

export interface FileInfo {
  name: string;
  mime: string;
  size: number;
}

export interface ImageInfo {
  mime: string;
  size: number;
  width: number | null;
  height: number | null;
}

/** `yacs_core::api::ChannelEvent`: one message of a channel's live event stream. */
export type ChannelEvent =
  | { type: "added"; clip: ClipMeta }
  | { type: "deleted"; id: string }
  | { type: "cleared" }
  | { type: "invite_used"; slot: string }
  /** One of the space's links was downloaded, used up, expired or revoked. */
  | { type: "drop_changed"; channel: string }
  | { type: "other" };

/** `yacs_core::api::ServerConfig`. */
export interface ServerConfig {
  default_ttl_secs: number;
  max_ttl_secs: number;
  max_size_bytes: number;
  max_clips: number;
  /** Missing from relays before 0.2.0. */
  version?: string;
  /** Set when the relay takes big files as chunks (0.3.0 and later). */
  chunked?: { max_chunk_bytes: number };
  /**
   * Set when the relay registers spaces (0.5.0 and later); `public`: anyone
   * may create one; `premium`: it takes premium keys (0.10 and later).
   */
  accounts?: { public: boolean; premium?: boolean };
  /** The relay has a privacy policy and imprint at `/privacy` and `/imprint`. */
  legal?: boolean;
  /** The relay takes reports of links carrying what they shouldn't, at `/abuse`. */
  abuse?: boolean;
}

/** `yacs_core::api::SpaceLimits`: what one space may do (relays from 0.5.0). */
export interface SpaceLimits {
  plan: "free" | "unlimited" | "premium" | "other";
  default_ttl_secs: number;
  max_ttl_secs: number;
  /** Chunks included; missing when only the relay's disk limits it. */
  max_clip_bytes?: number;
  /** Uploads and downloads per day (UTC); missing when there's no daily limit. */
  daily_transfer_bytes?: number;
  transfer_used_bytes: number;
  max_clips: number;
  /** What links ("Send as link") the space may make; missing: none. */
  drops?: DropLimits;
}

/** What a premium key upgrades, as a space's Settings shows it (the desktop's `PremiumView`). */
export interface PremiumView {
  id: string;
  spaces: number;
  untilMs: number | null;
  /** Revoked or past its end: its spaces are free. */
  ended: boolean;
  /** Oldest first. */
  attached: PremiumSpace[];
}

export interface PremiumSpace {
  /** Its space id (`yacs_core::ChannelId::space_id`), not a credential. */
  id: string;
  /** This device's name for it, if it's in it. */
  name: string | null;
  /** The space whose Settings asked. */
  this: boolean;
}

/** `yacs_core::api::DropLimits`. */
export interface DropLimits {
  /** Chunks included; missing when only the relay's disk limits it. */
  max_bytes?: number;
  max_ttl_secs: number;
  max_downloads: number;
  /** Links the space may have open at once. */
  max_open: number;
}

/** `yacs_core::api::CreateDrop`: `POST …/channels/{space}/drops`. */
export interface CreateDrop {
  /** Only one-way links so far; relays refuse kinds they don't know. */
  kind: "one_way";
  /** The drop's channel id, from `newDrop()`. */
  channel: string;
  downloads: number;
  ttl_secs: number;
  /** From `Pairing.sealDropNote`. */
  note?: string;
  /** From the link's own `Pairing.sealDropPreview`. */
  preview?: string;
}

/** `yacs_core::api::DropCreated`. */
export interface DropCreated {
  expires_at_ms: number;
  /** After clamping to the plan. */
  downloads: number;
  max_bytes?: number;
  /** The bearer token that uploads the link's clip; only the sender has it. */
  write_token: string;
}

/** `yacs_core::api::DropInfo`: one of a space's links. */
export interface DropInfo {
  channel: string;
  created_at_ms: number;
  expires_at_ms: number;
  /** Missing until the clip is uploaded. */
  size?: number;
  downloads: number;
  downloaded: number;
  note?: string;
  /** Used up then: still listed for a day, to show it was opened. */
  used_up_at_ms?: number;
}

/** `yacs_core::api::DropStatus`: `GET /api/v1/drops/{drop}`, free, before anything downloads. */
export interface DropStatus {
  expires_at_ms: number;
  downloads: number;
  downloaded: number;
  /** Its clip is in. */
  ready: boolean;
  preview?: string;
}

/** `yacs_core::DropPreview`: what a link holds, sealed for whoever has it. */
export interface DropPreview {
  kind: "text" | "image" | "files" | "other";
  /** The text's bytes, or the files' together. */
  bytes: number;
  /** For text: its characters. */
  chars: number;
  /** For files: how many. */
  files: number;
  /** The sender's name, if they gave one. */
  from: string | null;
}

/** The desktop's `list_clips`: newest first, with the space they're from. */
export interface Listed {
  space: string;
  clips: ClipMeta[];
  /** The clips to load right away: the newest, up to 100 MB each and 300 MB in all. */
  eager?: string[];
}

/** A big upload or download running in the background (desktop). */
export interface Transfer {
  direction: "upload" | "download";
  /** "disk.iso" or "3 files". */
  label: string;
  done: number;
  total: number;
}

/** The desktop's `share_clip`: a link just made. */
export interface SharedLink {
  url: string;
  expiresAtMs: number;
  /** After the relay clamped them to the plan. */
  downloads: number;
  /** Big files: the link works once this upload is done. */
  upload: Transfer | null;
}

/** The desktop's `list_links`: one of a space's open links. */
export interface LinkView {
  channel: string;
  createdAtMs: number;
  expiresAtMs: number;
  /** Once its clip is uploaded. */
  uploaded: boolean;
  /** What it holds, in bytes, from its note (the relay only knows the encrypted size); null when the note doesn't say. */
  size: number | null;
  downloads: number;
  downloaded: number;
  /** From the link's sealed note; null when there's none this device can read. */
  url: string | null;
  label: string | null;
  /** Used up then (opened as often as it allowed); null while it's open. */
  usedUpAtMs: number | null;
}

/** The desktop's `transfer-changed` event. */
export interface TransferChanged {
  transfer: Transfer | null;
  /** Set once, when a transfer ends. */
  finished: { direction: Transfer["direction"]; ok: boolean; cancelled: boolean; message: string } | null;
}

/** What `sendClipboard` did: sent a clip, or started uploading big files. */
export interface Sent {
  clip: ClipView | null;
  upload: Transfer | null;
  /** What wasn't sent, e.g. symbolic links in a copied folder. */
  note: string | null;
}

export type Os = "macos" | "windows" | "linux";

/** Desktop app state, from the `status` command. */
export interface Status {
  /** The space Spotlight shows; null until this computer starts or joins one. */
  space: SpaceStatus | null;
  /** Every space this computer is in, in the user's order. */
  spaces: SpaceStatus[];
  deviceName: string;
  hotkey: string;
  hotkeyError: string | null;
  /** Wayland: the user binds this in their desktop instead of recording a hotkey. */
  manualShortcut: ManualShortcut | null;
  /** The hotkey does nothing while a full-screen app (a game, say) is in front. */
  ignoreHotkeyInFullscreen: boolean;
  /** Spotlight hides after copying or sending a clip. */
  hideAfterUse: boolean;
  defaultTtlSecs: number;
  autostart: boolean;
  os: Os;
  version: string;
  /** A newer release that's ready to install. */
  update: string | null;
  /** The version being installed right now (from the tray, say). */
  updateInstalling: string | null;
  /** Why the last install failed. */
  updateError: string | null;
  cli: CliStatus;
}

export interface SpaceStatus {
  /** A short id that isn't a secret (`Space::id`); every command for the space takes it. */
  id: string;
  /** This computer's own name for it. */
  name: string;
  /** The relay's URL. */
  relay: string;
}

export interface ManualShortcut {
  /** This AppImage or the installed binary, with `--toggle`. */
  command: string;
  appimage: boolean;
  desktop: "gnome" | "kde" | "hyprland" | "sway" | "other";
}

/** The `yacs` command bundled with the desktop app. */
export interface CliStatus {
  /** Release builds bundle it; dev builds may not. */
  available: boolean;
  installed: boolean;
  /** macOS: `/usr/local/bin/yacs`. Windows: the app's folder, which goes on the PATH. */
  location: string | null;
}

/** The code in the desktop's Invite panel, as it changes. */
export type CodeEvent =
  | { kind: "code"; code: string; /** After someone typed a wrong one. */ replaced: boolean }
  | { kind: "joined"; device: string }
  | { kind: "failed"; error: string };

/** The desktop's "Invite a device" QR code and link, for a one-time invite. */
export interface Invite {
  url: string;
  /** `data:image/svg+xml` URL. */
  qr: string;
  warning: string | null;
  /** Where the relay keeps it; `onInviteUsed` names it. */
  slot: string;
}

export interface Preferences {
  deviceName: string;
  hotkey: string;
  ignoreHotkeyInFullscreen: boolean;
  hideAfterUse: boolean;
  defaultTtlSecs: number;
  autostart: boolean;
}

/**
 * `yacs_core::ClipItem`, as serde hands it to JS through `yacs-wasm`. Items of
 * kinds newer than the build (`ClipItem::Ext`) are left out there, so this
 * list is complete.
 */
export type ClipItem =
  | { Text: string }
  | { Html: string }
  | { Rtf: string }
  | { Image: { mime: string; data: Uint8Array } }
  | { File: { name: string; mime: string; data: Uint8Array } }
  | { Stream: StreamInfo };

/** `yacs_core::Stream`: files too big for the clip, stored as chunks. */
export interface StreamInfo {
  salt: Uint8Array;
  /** Plaintext bytes per chunk. */
  chunk_size: number;
  files: { name: string; mime: string; size: number }[];
}

/** `yacs_core::Clip`: a decrypted clip with every format it carries. */
export interface Clip {
  created_at_ms: number;
  device_name: string;
  items: ClipItem[];
  /** Copied folders' empty folders (`yacs_core::Ext::EMPTY_FOLDERS`), from `yacs-wasm`. */
  empty_folders?: string[];
}
