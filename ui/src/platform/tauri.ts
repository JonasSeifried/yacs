import { Channel, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { CodeEvent, TransferChanged } from "../shared/types";
import type { Platform } from ".";

export const tauriPlatform: Platform = {
  status: () => invoke("status"),
  createSpace: (serverUrl, token, name) => invoke("create_space", { serverUrl, token, name }),
  joinSpace: (link, relay) => invoke("join_space", { link, relay }),
  switchSpace: (space) => invoke("switch_space", { space }),
  renameSpace: (space, name) => invoke("rename_space", { space, name }),
  leaveSpace: (space) => invoke("leave_space", { space }),
  resetSpace: (space) => invoke("reset_space", { space }),
  unseenSpaces: () => invoke("unseen_spaces"),
  watchInvites: (space) => invoke("watch_invites", { space }),
  savePreferences: (preferences) => invoke("save_preferences", { preferences }),
  serverConfig: (space) => invoke("server_config", { space }),
  spaceLimits: (space) => invoke("space_limits", { space }),
  premiumStatus: (space, key) => invoke("premium_status", { space, key }),
  upgradeSpace: (space, key, from) => invoke("upgrade_space", { space, key, from }),
  downgradeSpace: (space, key, target) => invoke("downgrade_space", { space, key, target }),
  listClips: (space) => invoke("list_clips", { space }),
  getClip: (space, id) => invoke("get_clip", { space, id }),
  clipImage: async (space, id) => {
    const bytes = await invoke<ArrayBuffer>("clip_image", { space, id });
    return new Blob([bytes]);
  },
  copyClip: (space, id, plain) => invoke("copy_clip", { space, id, plain: plain ?? false }),
  copyClips: (space, ids) => invoke("copy_clips", { space, ids }),
  saveClipImage: (space, id) => invoke("save_clip_image", { space, id }),
  revealFile: (path) => invoke("reveal_file", { path }),
  sendClipboard: (space, ttlSecs, onProgress) => {
    const channel = new Channel<{ done: number; total: number }>();
    channel.onmessage = ({ done, total }) => onProgress(done, total);
    return invoke("send_clipboard", { space, ttlSecs, onProgress: channel });
  },
  transferStatus: () => invoke("transfer_status"),
  cancelTransfer: () => invoke("cancel_transfer"),
  deleteClip: (space, id) => invoke("delete_clip", { space, id }),
  setDefaultTtl: (ttlSecs) => invoke("set_default_ttl", { ttlSecs }),
  shareClip: (space, id, downloads, ttlSecs) => invoke("share_clip", { space, id, downloads, ttlSecs }),
  listLinks: (space) => invoke("list_links", { space }),
  revokeLink: (space, channel) => invoke("revoke_link", { space, channel }),
  copyLink: (url) => invoke("copy_link", { url }),
  invite: (space) => invoke("invite", { space }),
  revokeInvite: (space, slot) => invoke("revoke_invite", { space, slot }),
  startCode: (space) => invoke("start_code", { space }),
  stopCode: () => invoke("stop_code"),
  installCli: () => invoke("install_cli"),
  uninstallCli: () => invoke("uninstall_cli"),
  checkUpdate: () => invoke("check_update"),
  installUpdate: () => invoke("install_update"),
  hideSpotlight: () => invoke("hide_spotlight"),
  openSettings: () => invoke("open_settings"),
  hideSettings: () => invoke("hide_settings"),
  pauseHotkey: () => invoke("pause_hotkey"),
  resumeHotkey: () => invoke("resume_hotkey"),
  onSpotlightShown: (handler) => listen("spotlight-shown", handler),
  onStatusChanged: (handler) => listen("status-changed", handler),
  onSettingsShown: (handler) => listen("settings-shown", handler),
  onClipsChanged: (handler) => listen<{ space: string }>("clips-changed", (e) => handler(e.payload.space)),
  onError: (handler) => listen<string>("error", (e) => handler(e.payload)),
  onInviteUsed: (handler) =>
    listen<{ space: string; slot: string }>("invite-used", (e) => handler(e.payload.slot, e.payload.space)),
  onInviteCode: (handler) => listen<CodeEvent>("invite-code", (e) => handler(e.payload)),
  onLinksChanged: (handler) => listen<{ space: string }>("links-changed", (e) => handler(e.payload.space)),
  onTransferChanged: (handler) => listen<TransferChanged>("transfer-changed", (e) => handler(e.payload)),
};
