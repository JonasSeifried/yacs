import type {
  ClipView,
  CodeEvent,
  Invite,
  LinkView,
  Listed,
  Preferences,
  PremiumView,
  Sent,
  ServerConfig,
  SharedLink,
  SpaceLimits,
  Status,
  Transfer,
  TransferChanged,
} from "../shared/types";
import { tauriPlatform } from "./tauri";

/**
 * Everything the UI needs from the host it runs in. The desktop app implements
 * it with Tauri commands (Rust does crypto, network and clipboard); the PWA
 * will implement it with the WASM core and web APIs.
 */
export interface Platform {
  status(): Promise<Status>;
  /**
   * Starts a new space on the relay, once it takes it (with the account key,
   * if it needs one), after the others, and shows it. Resolves to its id.
   */
  createSpace(serverUrl: string, token: string | null, name: string | null): Promise<string>;
  /**
   * Joins the space in an invite link, or behind a code on `relay` (the free
   * relay if null), from another device, after the others, and shows it.
   * Resolves to its id.
   */
  joinSpace(link: string, relay: string | null): Promise<string>;
  /** Shows this space in Spotlight (the tray uses it too). */
  switchSpace(space: string): Promise<void>;
  /** This computer's own name for a space; resolves to the name as saved. */
  renameSpace(space: string, name: string): Promise<string>;
  leaveSpace(space: string): Promise<void>;
  /**
   * A new key and channel for the space, in its place and under its name; the
   * old channel is cleared. Everyone has to be invited again. Resolves to the
   * new space's id.
   */
  resetSpace(space: string): Promise<string>;
  /** The spaces not shown that have clips nobody looked at here yet. */
  unseenSpaces(): Promise<string[]>;
  /** Settings shows the Invite panel of this space (null: none), so its `onInviteUsed` events come. */
  watchInvites(space: string | null): Promise<void>;
  savePreferences(preferences: Preferences): Promise<void>;
  // Every request for a space names it (`SpaceStatus.id`), so a reply for the
  // space shown before a switch can't land in the next one.
  serverConfig(space: string): Promise<ServerConfig>;
  /** Null from relays before 0.5.0. */
  spaceLimits(space: string): Promise<SpaceLimits | null>;
  /** What a premium key upgrades, asked from the space's relay. The key is never stored. */
  premiumStatus(space: string, key: string): Promise<PremiumView>;
  /** Upgrades the space with a premium key, moving premium from the key's space with the space id `from` if given. */
  upgradeSpace(space: string, key: string, from: string | null): Promise<PremiumView>;
  /** Takes premium from the space (or the key's space with the space id `target`). */
  downgradeSpace(space: string, key: string, target: string | null): Promise<PremiumView>;
  /** Newest first, with the space they're from. */
  listClips(space: string): Promise<Listed>;
  /** Decrypted; null if the clip expired or was deleted. */
  getClip(space: string, id: string): Promise<ClipView | null>;
  clipImage(space: string, id: string): Promise<Blob>;
  /**
   * Puts every format of the clip on the clipboard. False when its files are
   * big: they download in the background first (see `onTransferChanged`).
   * `plain`: only the text, without its formatting.
   */
  copyClip(space: string, id: string, plain?: boolean): Promise<boolean>;
  /** Saves the clip's image to Downloads as a file; resolves to its path. Leaves the clipboard alone. */
  saveClipImage(space: string, id: string): Promise<string>;
  /** Shows a file saved to Downloads in Finder or Explorer. */
  revealFile(path: string): Promise<void>;
  /** Several clips at once, in this order: all their files, or their text a line apart. */
  copyClips(space: string, ids: string[]): Promise<void>;
  /**
   * Encrypts and sends what's on the clipboard right now, telling
   * `onProgress` how much went out; big files upload in the background.
   */
  sendClipboard(space: string, ttlSecs: number, onProgress: (done: number, total: number) => void): Promise<Sent>;
  /** The big upload or download in progress, if any. */
  transferStatus(): Promise<Transfer | null>;
  cancelTransfer(): Promise<void>;
  deleteClip(space: string, id: string): Promise<void>;
  setDefaultTtl(ttlSecs: number): Promise<void>;
  /**
   * "Send as link": the clip in a link that `downloads` people may download
   * within `ttlSecs` (clamped to the space's plan), for someone without
   * YACS. Big files are sealed again for it in the background.
   */
  shareClip(space: string, id: string, downloads: number, ttlSecs: number): Promise<SharedLink>;
  /** The space's open links, newest first. */
  listLinks(space: string): Promise<LinkView[]>;
  /** Stops a link: nobody who hasn't opened it yet can. */
  revokeLink(space: string, channel: string): Promise<void>;
  /** Puts a link on the clipboard. */
  copyLink(url: string): Promise<void>;
  /** A new one-time invite on the relay, for a day. Only make one when the user asks. */
  invite(space: string): Promise<Invite>;
  /** Takes back an invite whose link nobody got. */
  revokeInvite(space: string, slot: string): Promise<void>;
  /** Shows codes (see `onInviteCode`) until one is used or `stopCode`. */
  startCode(space: string): Promise<void>;
  stopCode(): Promise<void>;
  /** Puts the bundled `yacs` command on the PATH, in this computer's space. */
  installCli(): Promise<void>;
  uninstallCli(): Promise<void>;
  /** Resolves to the new version, if there is one. */
  checkUpdate(): Promise<string | null>;
  /** Restarts the app when it succeeds. */
  installUpdate(): Promise<void>;
  hideSpotlight(): Promise<void>;
  openSettings(): Promise<void>;
  hideSettings(): Promise<void>;
  /** While Settings records a new shortcut, so the current one reaches it. */
  pauseHotkey(): Promise<void>;
  resumeHotkey(): Promise<void>;
  /** Returns an unsubscribe function. */
  onSpotlightShown(handler: () => void): Promise<() => void>;
  onStatusChanged(handler: () => void): Promise<() => void>;
  onSettingsShown(handler: () => void): Promise<() => void>;
  /** The relay reported new or deleted clips in `space` (only sent while Spotlight is open). */
  onClipsChanged(handler: (space: string) => void): Promise<() => void>;
  /** Something started outside Spotlight (the tray) failed; Spotlight opens to say why. */
  onError(handler: (message: string) => void): Promise<() => void>;
  onInviteCode(handler: (event: CodeEvent) => void): Promise<() => void>;
  /** One of a space's invites was taken (by its slot). */
  onInviteUsed(handler: (slot: string, space: string) => void): Promise<() => void>;
  /** One of a space's links was downloaded, used up, expired or taken back. */
  onLinksChanged(handler: (space: string) => void): Promise<() => void>;
  /** Progress of a big transfer, and how it ended. */
  onTransferChanged(handler: (event: TransferChanged) => void): Promise<() => void>;
}

export const platform: Platform = tauriPlatform;
