// @vitest-environment jsdom
import { beforeEach, describe, expect, it } from "vitest";
import {
  DEFAULT_SPACE_NAME,
  activeSpace,
  addSpace,
  channelOf,
  cleanName,
  leaveSpace,
  loadSeen,
  loadStored,
  notAlone,
  reloadStored,
  renameSpace,
  replaceSpace,
  save,
  saveDeviceName,
  session,
  showSpace,
  updateSeen,
} from "./stored";

const A = "v1.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA.a";
const B = "v1.BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB.b";
const C = "v1.CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC.c";
const channel = (secret: string) => secret.split(".")[1];

beforeEach(() => localStorage.clear());

describe("stored spaces", () => {
  it("is empty until this browser joins a space", () => {
    expect(loadStored()).toBeNull();
    expect(session(null)).toBeNull();
  });

  it("turns a pairing from before spaces into My devices", () => {
    localStorage.setItem("yacs.pairing", JSON.stringify({ secret: A, token: "t", deviceName: "Phone" }));
    const stored = loadStored();
    expect(stored).toEqual({ spaces: [{ name: DEFAULT_SPACE_NAME, secret: A }], token: "t", deviceName: "Phone" });
    expect(localStorage.getItem("yacs.pairing")).toBeNull();
    expect(loadStored()).toEqual(stored);
  });

  it("renames, leaves and keeps the device name", () => {
    let stored = save({ spaces: [{ name: "A", secret: A, alone: true }, { name: "B", secret: B }], token: "t", deviceName: "Phone" });
    expect(session(stored)).toEqual({ secret: A, token: "t", deviceName: "Phone" });
    stored = renameSpace(stored, "  Work \n stuff ");
    expect(stored.spaces[0].name).toBe("Work stuff");
    expect(renameSpace(stored, "   ")).toBe(stored);
    stored = notAlone(stored);
    expect(stored.spaces[0].alone).toBeUndefined();
    stored = saveDeviceName(stored, "  ");
    expect(stored.deviceName).toBe("Phone");
    stored = leaveSpace(stored);
    expect(stored.spaces.map((s) => s.name)).toEqual(["B"]);
    expect(stored.token).toBe("t");
    stored = leaveSpace(stored);
    expect(stored).toEqual({ spaces: [], token: null, deviceName: "Phone" });
    expect(loadStored()).toEqual(stored);
  });

  it("cleans names like the apps", () => {
    expect(cleanName("  Anna \t &  me ")).toBe("Anna & me");
    expect(cleanName("x".repeat(100))).toHaveLength(64);
    expect(cleanName(" ")).toBe("");
  });
});

describe("several spaces", () => {
  it("reads the channel id from a secret", () => {
    expect(channelOf(A)).toBe("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
  });

  it("adds spaces after the others and shows the new one", () => {
    let stored = addSpace(null, { name: "A", secret: A, alone: true }, " t ", "Phone");
    expect(stored).toEqual({ spaces: [{ name: "A", secret: A, alone: true }], token: "t", deviceName: "Phone", active: channel(A) });
    stored = addSpace(stored, { name: "B", secret: B }, null, "");
    expect(stored.spaces.map((s) => s.name)).toEqual(["A", "B"]);
    expect(stored.token).toBe("t");
    expect(stored.deviceName).toBe("Phone");
    expect(activeSpace(stored)?.name).toBe("B");
    expect(session(stored)?.secret).toBe(B);

    // Joining a space again keeps its name and place, and shows it.
    stored = addSpace(stored, { name: "Other name", secret: A }, null, "Phone");
    expect(stored.spaces.map((s) => s.name)).toEqual(["A", "B"]);
    expect(activeSpace(stored)?.name).toBe("A");
    expect(loadStored()).toEqual(stored);
  });

  it("acts on the space shown", () => {
    let stored = save({
      spaces: [{ name: "A", secret: A }, { name: "B", secret: B, alone: true }],
      token: null,
      deviceName: "Phone",
      active: channel(B),
    });
    stored = renameSpace(notAlone(stored), "Work");
    expect(stored.spaces).toEqual([{ name: "A", secret: A }, { name: "Work", secret: B }]);
    expect(showSpace(stored, "nope")).toEqual(stored);
    expect(activeSpace(showSpace(stored, channel(A)))?.name).toBe("A");
  });

  it("shows the first space after leaving the one shown", () => {
    let stored = save({
      spaces: [{ name: "A", secret: A }, { name: "B", secret: B }, { name: "C", secret: C }],
      token: "t",
      deviceName: "Phone",
      active: channel(B),
    });
    stored = leaveSpace(stored);
    expect(stored.spaces.map((s) => s.name)).toEqual(["A", "C"]);
    expect(stored.active).toBeUndefined();
    expect(activeSpace(stored)?.name).toBe("A");
    // A space that's gone (left on an older build): the first is shown.
    expect(activeSpace({ ...stored, active: channel(B) })?.name).toBe("A");
  });

  it("puts a reset space in place of the old one", () => {
    let stored = save({ spaces: [{ name: "A", secret: A }, { name: "B", secret: B }], token: null, deviceName: "P", active: channel(B) });
    stored = replaceSpace(stored, { name: "ignored", secret: C, alone: true });
    expect(stored.spaces).toEqual([{ name: "A", secret: A }, { name: "B", secret: C, alone: true }]);
    expect(stored.active).toBe(channel(C));
  });

  it("keeps what was seen only for spaces still here", () => {
    const stored = save({ spaces: [{ name: "A", secret: A }], token: null, deviceName: "P" });
    updateSeen(stored, (seen) => {
      seen[channel(A)] = "01B";
      seen[channel(B)] = "01C";
    });
    expect(loadSeen()).toEqual({ [channel(A)]: "01B" });
  });
});

describe("several windows", () => {
  // The installed app shows A; a browser tab joins B from an invite link.
  const twoWindows = () => {
    const app = addSpace(null, { name: "A", secret: A }, "t", "Phone");
    addSpace(loadStored(), { name: "B", secret: B }, null, "Phone");
    return app;
  };
  const names = () => loadStored()!.spaces.map((s) => s.name);

  it("keeps a space another window joined, whatever this one changes", () => {
    let app = twoWindows();
    app = renameSpace(app, "Home");
    expect(names()).toEqual(["Home", "B"]);
    expect(activeSpace(app)?.name).toBe("Home");
    app = saveDeviceName(app, "Pixel");
    expect(names()).toEqual(["Home", "B"]);
    expect(loadStored()!.deviceName).toBe("Pixel");
    app = showSpace(app, channel(A));
    expect(names()).toEqual(["Home", "B"]);
    app = leaveSpace(app);
    expect(names()).toEqual(["B"]);
    expect(app.token).toBe("t");
  });

  it("keeps a space another window joined when the shown one is reset or someone joins it", () => {
    let app = twoWindows();
    app = save({ ...loadStored()!, spaces: loadStored()!.spaces.map((s) => ({ ...s, alone: true })), active: channel(B) });
    // This window's view still shows A, as it did.
    app = notAlone({ ...app, active: channel(A) });
    expect(loadStored()!.spaces).toEqual([{ name: "A", secret: A }, { name: "B", secret: B, alone: true }]);
    app = replaceSpace(app, { name: "", secret: C });
    expect(loadStored()!.spaces.map((s) => s.secret)).toEqual([C, B]);
    expect(activeSpace(app)?.secret).toBe(C);
  });

  it("changes nothing in a space another window left", () => {
    const app = twoWindows();
    showSpace(loadStored()!, channel(A));
    leaveSpace(loadStored()!); // the other window leaves A
    const renamed = renameSpace(app, "Gone");
    expect(names()).toEqual(["B"]);
    expect(activeSpace(renamed)?.name).toBe("B");
  });

  it("reloads with this window's space still shown, unless it's gone", () => {
    const app = twoWindows();
    expect(loadStored()!.active).toBe(channel(B));
    const reloaded = reloadStored(app)!;
    expect(reloaded.spaces.map((s) => s.name)).toEqual(["A", "B"]);
    expect(activeSpace(reloaded)?.name).toBe("A");
    leaveSpace(loadStored()!); // the other window leaves B, the one it shows
    showSpace(loadStored()!, channel(A));
    leaveSpace(loadStored()!);
    expect(reloadStored(app)).toEqual({ spaces: [], token: null, deviceName: "Phone" });
    localStorage.clear();
    expect(reloadStored(app)).toBe(app);
    expect(reloadStored(null)).toBeNull();
  });
});
