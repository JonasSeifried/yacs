import { describe, expect, it } from "vitest";
import { fileGroups, folderDetail, hasFolders, safePath, zipEntries, zipName, zipPaths } from "./files";

const file = (name: string, size = 1) => ({ name, mime: "text/plain", size });

describe("safePath", () => {
  it("matches yacs_core::safe_path", () => {
    expect(safePath("report.pdf")).toEqual(["report.pdf"]);
    expect(safePath("Photos/2024/beach.jpg")).toEqual(["Photos", "2024", "beach.jpg"]);
    expect(safePath("../../etc/passwd")).toEqual(["etc", "passwd"]);
    expect(safePath("/abs/./x")).toEqual(["abs", "x"]);
    expect(safePath("C:\\Users\\x.txt")).toEqual(["C_", "Users", "x.txt"]);
    expect(safePath(".git/config")).toEqual(["git", "config"]);
    expect(safePath("repo/.git/config")).toEqual(["repo", ".git", "config"]);
    expect(safePath("a/.../b")).toEqual(["a", "file", "b"]);
    expect(safePath("a/con/b ")).toEqual(["a", "_con", "b"]);
    expect(safePath("")).toEqual(["file"]);
    expect(safePath("../..")).toEqual(["file"]);
    const deep = safePath(`${"d/".repeat(100)}f.txt`);
    expect(deep.length).toBe(32);
    expect(deep[31]).toBe("f.txt");
  });
});

describe("fileGroups", () => {
  it("shows a folder as one row, loose files as they are", () => {
    const groups = fileGroups([file("a.txt", 2), file("Photos/x.jpg", 3), file("b.txt"), file("Photos/2024/y.jpg", 4)]);
    expect(groups.map((g) => [g.name, g.count, g.size, g.folder])).toEqual([
      ["a.txt", 1, 2, false],
      ["Photos", 2, 7, true],
      ["b.txt", 1, 1, false],
    ]);
  });

  it("shows a folder with only empty folders in it", () => {
    const groups = fileGroups([file("Photos/x.jpg", 3)], ["Photos/empty", "Blank", "Blank/inner"]);
    expect(groups.map((g) => [g.name, g.count, folderDetail(g)])).toEqual([
      ["Photos", 1, "1 file"],
      ["Blank", 0, "no files"],
    ]);
  });
});

describe("zip naming", () => {
  it("names the zip after its only folder", () => {
    expect(zipName(["Photos/a.jpg", "Photos/b/c.jpg"], "yacs-1")).toBe("Photos.zip");
    expect(zipName(["Photos/a.jpg", "x.txt"], "yacs-1")).toBe("yacs-1.zip");
    expect(zipName(["A/a", "B/b"], "yacs-1")).toBe("yacs-1.zip");
  });

  it("names it after a folder with only empty folders, too", () => {
    expect(zipName([], "yacs-1", ["Blank"])).toBe("Blank.zip");
    expect(zipName(["Photos/a"], "yacs-1", ["Photos/empty"])).toBe("Photos.zip");
    expect(hasFolders(["a.txt"], [])).toBe(false);
    expect(hasFolders(["a.txt"], ["Blank"])).toBe(true);
  });

  it("puts the empty folders after the files", () => {
    expect(zipEntries([{ name: "P/a", size: 2 }], ["P/e", "P/e/", "../x"])).toEqual([
      { path: "P/a", size: 2 },
      { path: "P/e", size: 0, folder: true },
      { path: "x", size: 0, folder: true },
    ]);
  });

  it("doesn't repeat a path", () => {
    expect(zipPaths(["a.txt", "a.txt", "../a.txt", "D/a.txt"])).toEqual(["a.txt", "a (1).txt", "a (2).txt", "D/a.txt"]);
  });
});
