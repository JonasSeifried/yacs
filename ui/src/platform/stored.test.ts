// @vitest-environment jsdom
import { beforeEach, describe, expect, it } from "vitest";
import { DEFAULT_SPACE_NAME, cleanName, leaveSpace, loadStored, notAlone, renameSpace, save, saveDeviceName, session } from "./stored";

const A = "v1.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA.a";
const B = "v1.BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB.b";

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
