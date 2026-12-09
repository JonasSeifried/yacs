// Invite links: `https://relay/#join=v2.<secret>`, made by "Invite a device"
// in any YACS app and by `yacs invite`. The secret opens a one-time invite
// the relay keeps for a day. The fragment never reaches the relay (browsers
// don't send it), so the secret doesn't show up in its logs.
//
// YACS 0.3 made `#pair=v1.<channel>.<key>&token=…&name=…` links, which carry
// the space itself; they're still read.
//
// Share links: `https://relay/#drop=v1.<secret>`, made by "Send as link" and
// `yacs share`. Whoever has one downloads what it holds, a few times at
// most, without a space; the secret is the key, so it stays in the fragment
// too.

export type InviteLink =
  | { kind: "invite"; secret: string }
  | { kind: "space"; secret: string; token: string | null; name: string | null }
  /** Typed rather than a link: `7-tulip-apple`, shown by a device in the space. */
  | { kind: "code"; code: string };

/** Something sent with "Send as link"; `secret` is `v1.<secret>`. */
export type DropLink = { kind: "drop"; secret: string };

/** Any link the app opens. */
export type AppLink = InviteLink | DropLink;

/** A code rather than a link: it starts with its number. */
export function looksLikeCode(text: string): boolean {
  return /^\s*\d/.test(text) && !text.includes("://");
}

export function parseInviteLink(hash: string): InviteLink | null {
  const params = new URLSearchParams(hash.replace(/^#/, ""));
  const join = params.get("join");
  if (join) return { kind: "invite", secret: join };
  const secret = params.get("pair");
  if (!secret) return null;
  return { kind: "space", secret, token: params.get("token") || null, name: params.get("name")?.trim() || null };
}

export function parseDropLink(hash: string): DropLink | null {
  const secret = new URLSearchParams(hash.replace(/^#/, "")).get("drop");
  return secret ? { kind: "drop", secret } : null;
}

/** An invite or a share link in the address's fragment. */
export function parseLink(hash: string): AppLink | null {
  return parseDropLink(hash) ?? parseInviteLink(hash);
}

/**
 * A scanned QR code or a pasted link: must be an invite (or a share link)
 * for this relay, since the app only talks to the relay it's served from.
 */
export function inviteLinkFromCode(text: string, origin = location.origin): AppLink | { error: string } {
  let url: URL;
  try {
    url = new URL(text.trim());
  } catch {
    return { error: "That's not a YACS invite." };
  }
  const link = parseLink(url.hash);
  if (!link) return { error: "That's not a YACS invite." };
  if (url.origin !== origin) {
    if (link.kind === "drop") return { error: `That's a link to something sent with YACS. Open it in your browser to download it.` };
    return { error: `That invite is for ${url.host}. Open YACS there to join with it.` };
  }
  return link;
}

/** The link for a one-time invite, on the relay at `base` (this app's own URL). */
export function inviteUrl(secret: string, base = location.origin + location.pathname): string {
  // The secret is base64url and a dot: nothing to escape.
  return `${base.replace(/\/+$/, "")}/#join=${secret}`;
}

/** A share link to the drop `secret` (`v1.<secret>`), on the relay at `base`, as `drop_url` in yacs-client makes it. */
export function dropUrl(secret: string, base = location.origin + location.pathname): string {
  return `${base.replace(/\/+$/, "")}/#drop=${secret}`;
}

/** Called right after reading a link, so the secret doesn't linger in the address bar or history. */
export function forgetLink() {
  history.replaceState(null, "", location.pathname + location.search);
}

export function guessDeviceName(ua = navigator.userAgent): string {
  if (/iPad/.test(ua) || (/Macintosh/.test(ua) && navigator.maxTouchPoints > 1)) return "iPad";
  if (/iPhone/.test(ua)) return "iPhone";
  if (/Android/.test(ua)) return "Android";
  const os = desktopOs(ua);
  if (os) return `${DESKTOP_NAMES[os]} (browser)`;
  return "Phone";
}

export type DesktopOs = "macos" | "windows" | "linux";

const DESKTOP_NAMES: Record<DesktopOs, string> = { macos: "Mac", windows: "Windows", linux: "Linux" };

/**
 * The system of a computer's browser, which the desktop app is for; null on
 * phones and tablets, and on ChromeOS, which has no desktop app.
 */
export function desktopOs(ua = navigator.userAgent): DesktopOs | null {
  if (isIos(ua) || /Android|Mobile|CrOS/.test(ua)) return null;
  if (/Macintosh/.test(ua)) return "macos";
  if (/Windows/.test(ua)) return "windows";
  if (/Linux|X11/.test(ua)) return "linux";
  return null;
}

/**
 * iPhone and iPad in a browser tab. Their home screen apps keep their own
 * storage, so a space joined here doesn't carry over to one.
 */
export function isIosBrowserTab(ua = navigator.userAgent): boolean {
  const ios = isIos(ua);
  const standalone =
    (navigator as { standalone?: boolean }).standalone === true || matchMedia("(display-mode: standalone)").matches;
  return ios && !standalone;
}

/**
 * Android 13 and later show their own "Copied" notice whenever an app
 * copies, so the page doesn't add a second one. Chrome's user agent always
 * says "Android 10", so the real version comes from `userAgentData`; where
 * that's missing, assume a current phone.
 */
let androidVersion: number | undefined;
type UaData = { getHighEntropyValues?(hints: string[]): Promise<{ platformVersion?: string }> };
(navigator as { userAgentData?: UaData }).userAgentData
  ?.getHighEntropyValues?.(["platformVersion"])
  .then((v) => (androidVersion = parseInt(v.platformVersion ?? "", 10) || undefined))
  .catch(() => {});

export function systemShowsCopied(ua = navigator.userAgent): boolean {
  return /Android/.test(ua) && (androidVersion === undefined || androidVersion >= 13);
}

/** iPhone and iPad, including iPads that claim to be a Mac. */
export function isIos(ua = navigator.userAgent): boolean {
  return /iPad|iPhone/.test(ua) || (/Macintosh/.test(ua) && navigator.maxTouchPoints > 1);
}
