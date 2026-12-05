// Files from copied folders: they're named by their path in the folder,
// `Photos/2024/beach.jpg` (see `yacs_core::File`). Browsers can't save
// folders, so a clip with any gets saved as one zip.

import type { FileInfo } from "./types";
import type { ZipEntry } from "./zip";

/** Longest file name kept, in UTF-8 bytes; `yacs_core`'s `MAX_NAME_BYTES`. */
const MAX_NAME_BYTES = 200;
/** `yacs_core`'s `MAX_DEPTH`. */
const MAX_DEPTH = 32;

/** Whether `name` is a file in a copied folder. */
export function inFolder(name: string): boolean {
  return /[/\\]/.test(name);
}

/** `yacs_core::safe_path`: one safe name per part, never leaving the folder. */
export function safePath(name: string): string[] {
  let parts = name.split(/[/\\]/).filter((p) => p !== "" && p !== "." && p !== "..");
  if (parts.length > MAX_DEPTH) parts = [...parts.slice(0, MAX_DEPTH - 1), parts[parts.length - 1]];
  if (parts.length === 0) return [safePart("", false)];
  return parts.map((part, i) => safePart(part, i > 0));
}

function safePart(base: string, hiddenOk: boolean): string {
  // eslint-disable-next-line no-control-regex
  const cleaned = base.replace(/[<>:"|?*\u0000-\u001f\u007f-\u009f]/g, "_");
  let name = cleaned.replace(hiddenOk ? /^ +/ : /^[. ]+/, "").replace(/[. ]+$/, "");
  if (name === "" || /^\.+$/.test(name)) name = "file";
  const stem = name.split(".")[0];
  if (/^(con|prn|aux|nul)$/i.test(stem) || /^(com|lpt)\d$/i.test(stem)) name = `_${name}`;
  const encoder = new TextEncoder();
  if (encoder.encode(name).length > MAX_NAME_BYTES) {
    const dot = name.lastIndexOf(".");
    const ext = dot >= 0 && encoder.encode(name.slice(dot)).length <= 16 ? name.slice(dot) : "";
    let stemPart = name.slice(0, name.length - ext.length);
    while (encoder.encode(stemPart + ext).length > MAX_NAME_BYTES) stemPart = [...stemPart].slice(0, -1).join("");
    name = stemPart + ext;
  }
  return name;
}

/** What a clip's file list shows: a copied folder as one row. */
export interface FileGroup {
  name: string;
  /** Files in it; 1 for a loose file. */
  count: number;
  size: number;
  folder: boolean;
  /** A loose file's type. */
  mime: string;
}

/** Files in order, each folder where its first file is; then folders with only empty folders in them. */
export function fileGroups(files: FileInfo[], emptyFolders: string[] = []): FileGroup[] {
  const groups: FileGroup[] = [];
  const folders = new Map<string, FileGroup>();
  const folderGroup = (top: string) => {
    let group = folders.get(top);
    if (!group) {
      group = { name: top, count: 0, size: 0, folder: true, mime: "" };
      folders.set(top, group);
      groups.push(group);
    }
    return group;
  };
  for (const file of files) {
    if (!inFolder(file.name)) {
      groups.push({ name: file.name, count: 1, size: file.size, folder: false, mime: file.mime });
      continue;
    }
    const group = folderGroup(safePath(file.name)[0]);
    group.count++;
    group.size += file.size;
  }
  for (const path of emptyFolders) folderGroup(safePath(path)[0]);
  return groups;
}

/** `12 files`, for a folder's row. */
export function folderDetail(group: FileGroup): string {
  return group.count === 0 ? "no files" : group.count === 1 ? "1 file" : `${group.count} files`;
}

/** Whether a clip's files (by name) go as one zip: some come from copied folders. */
export function hasFolders(names: string[], emptyFolders: string[]): boolean {
  return emptyFolders.length > 0 || names.some(inFolder);
}

/** A zip's entries: the files in order (see `zipPaths`), then the empty folders. */
export function zipEntries(files: { name: string; size: number }[], emptyFolders: string[]): ZipEntry[] {
  const paths = zipPaths(files.map((f) => f.name));
  const entries: ZipEntry[] = files.map((f, i) => ({ path: paths[i], size: f.size }));
  const folders = new Set(emptyFolders.map((p) => safePath(p).join("/")));
  for (const path of folders) entries.push({ path, size: 0, folder: true });
  return entries;
}

/**
 * The zip's entries, as safe paths that don't repeat: loose files keep their
 * name at the top, a second `a.txt` becomes `a (1).txt`.
 */
export function zipPaths(names: string[]): string[] {
  const taken = new Set<string>();
  return names.map((name) => {
    const parts = safePath(name);
    const last = parts[parts.length - 1];
    const dot = last.lastIndexOf(".");
    const [stem, ext] = dot > 0 ? [last.slice(0, dot), last.slice(dot)] : [last, ""];
    for (let n = 0; ; n++) {
      const file = n === 0 ? last : `${stem} (${n})${ext}`;
      const path = [...parts.slice(0, -1), file].join("/");
      const key = path.toLowerCase();
      if (!taken.has(key)) {
        taken.add(key);
        return path;
      }
    }
  });
}

/** `Photos.zip` for one folder, else `<fallback>.zip`. */
export function zipName(names: string[], fallback: string, emptyFolders: string[] = []): string {
  const tops = new Set([
    ...names.map((n) => (inFolder(n) ? safePath(n)[0] : null)),
    ...emptyFolders.map((p) => safePath(p)[0]),
  ]);
  const [only] = tops;
  return tops.size === 1 && only ? `${only}.zip` : `${fallback}.zip`;
}
