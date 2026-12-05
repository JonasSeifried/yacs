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

/// Files the OS leaves in folders, which nobody means to send.
const OS_LITTER: [&str; 3] = [".DS_Store", "Thumbs.db", "desktop.ini"];

/// Every file in `dir` and its subfolders, sorted by name; their names
/// start with `name`, the folder's own. Links aren't followed: one pointing
/// back up would never end. Errors name the file as `name/…`.
pub fn folder_files(dir: &Path, name: &str) -> Result<Vec<FolderFile>, String> {
    let mut files = Vec::new();
    walk(dir, name, &mut files)?;
    Ok(files)
}

fn walk(dir: &Path, prefix: &str, files: &mut Vec<FolderFile>) -> Result<(), String> {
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
        if kind.is_dir() {
            walk(&entry.path(), &path, files)?;
        } else if kind.is_file() {
            let size = entry
                .metadata()
                .map_err(|e| format!("can't read {path}: {e}"))?
                .len();
            files.push(FolderFile {
                path: entry.path(),
                name: path,
                size,
            });
        }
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

        let files = folder_files(&root, "Photos").unwrap();
        let names: Vec<_> = files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            ["Photos/.hidden", "Photos/2024/a.jpg", "Photos/b.jpg"]
        );
        assert_eq!(
            (files[1].path.clone(), files[1].size),
            (root.join("2024/a.jpg"), 2)
        );
    }
}
