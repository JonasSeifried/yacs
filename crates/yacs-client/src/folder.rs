//! Copied folders, sent as their files (see [`yacs_core::File`]).

use std::io;
use std::path::{Path, PathBuf};

/// One file in a copied folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderFile {
    pub path: PathBuf,
    /// Its path in what was copied, starting with the folder's name:
    /// `Photos/2024/beach.jpg`.
    pub name: String,
    pub size: u64,
}

/// What's in a copied folder.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Folder {
    pub files: Vec<FolderFile>,
    /// Folders with nothing in them to send, named like the files; the
    /// copied folder's own name if it's empty.
    pub empty: Vec<String>,
    /// Symbolic links (and Windows junctions), which aren't sent: followed,
    /// one pointing back up would never end, and one pointing elsewhere
    /// would send what wasn't copied; as links, most devices couldn't make
    /// them, and one could point anywhere on the receiving computer.
    pub links: usize,
}

/// Files the OS leaves in folders, which nobody means to send.
const OS_LITTER: [&str; 3] = [".DS_Store", "Thumbs.db", "desktop.ini"];

/// Every file and empty folder in `dir` and its subfolders, sorted by name;
/// their names start with `name`, the folder's own. Errors name the file as
/// `name/…`.
pub fn folder_files(dir: &Path, name: &str) -> Result<Folder, String> {
    let mut folder = Folder::default();
    walk(dir, name, &mut folder)?;
    Ok(folder)
}

fn walk(dir: &Path, prefix: &str, folder: &mut Folder) -> Result<(), String> {
    let before = folder.files.len() + folder.empty.len();
    let unreadable = |e: io::Error| format!("can't read {prefix}: {e}");
    let mut entries = std::fs::read_dir(dir)
        .map_err(unreadable)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(unreadable)?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        if OS_LITTER.contains(&name.as_str()) {
            continue;
        }
        let path = format!("{prefix}/{name}");
        let kind = entry
            .file_type()
            .map_err(|e| format!("can't read {path}: {e}"))?;
        if kind.is_symlink() {
            folder.links += 1;
        } else if kind.is_dir() {
            walk(&entry.path(), &path, folder)?;
        } else if kind.is_file() {
            let size = entry
                .metadata()
                .map_err(|e| format!("can't read {path}: {e}"))?
                .len();
            folder.files.push(FolderFile {
                path: entry.path(),
                name: path,
                size,
            });
        }
    }
    if folder.files.len() + folder.empty.len() == before {
        folder.empty.push(prefix.to_owned());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_files_depth_first_by_name_without_os_litter() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Photos");
        std::fs::create_dir_all(root.join("2024/empty")).unwrap();
        std::fs::write(root.join("b.jpg"), b"b").unwrap();
        std::fs::write(root.join("2024/a.jpg"), b"aa").unwrap();
        std::fs::write(root.join(".DS_Store"), b"").unwrap();
        std::fs::write(root.join(".hidden"), b"h").unwrap();

        std::fs::create_dir_all(root.join("litter")).unwrap();
        std::fs::write(root.join("litter/Thumbs.db"), b"").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc", root.join("etc")).unwrap();
            std::os::unix::fs::symlink("2024", root.join("2024/loop")).unwrap();
        }

        let folder = folder_files(&root, "Photos").unwrap();
        let names: Vec<_> = folder.files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            ["Photos/.hidden", "Photos/2024/a.jpg", "Photos/b.jpg"]
        );
        let a = &folder.files[1];
        assert_eq!((a.path.clone(), a.size), (root.join("2024/a.jpg"), 2));
        assert_eq!(folder.empty, ["Photos/2024/empty", "Photos/litter"]);
        #[cfg(unix)]
        assert_eq!(folder.links, 2);

        let empty = dir.path().join("Empty");
        std::fs::create_dir(&empty).unwrap();
        assert_eq!(folder_files(&empty, "Empty").unwrap().empty, ["Empty"]);
    }
}
