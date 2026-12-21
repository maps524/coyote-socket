//! Script folders: find every `.funscript` under the configured folders and
//! pick the ones for a media file.

use serde::Serialize;
use std::path::{Path, PathBuf};

use super::naming::{resolve_by_name, FUNSCRIPT_EXTENSION};

/// How deep to descend below each configured folder.
const MAX_DEPTH: usize = 8;
/// Upper bound on files collected per scan, so a mistaken `C:\` stays bounded.
const MAX_FILES: usize = 200_000;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderReport {
    pub path: String,
    pub count: usize,
    pub error: Option<String>,
}

/// `(full path, file name)` for every funscript found, in folder order.
#[derive(Debug, Clone, Default)]
pub struct Library {
    pub files: Vec<(String, String)>,
    pub folders: Vec<FolderReport>,
}

pub fn scan(folders: &[String]) -> Library {
    let mut lib = Library::default();
    for folder in folders {
        let folder_trim = folder.trim();
        if folder_trim.is_empty() {
            continue;
        }
        let root = PathBuf::from(folder_trim);
        if !root.is_dir() {
            lib.folders.push(FolderReport {
                path: folder.clone(),
                count: 0,
                error: Some("folder not found".into()),
            });
            continue;
        }
        let before = lib.files.len();
        walk(&root, 0, &mut lib.files);
        lib.folders.push(FolderReport {
            path: folder.clone(),
            count: lib.files.len() - before,
            error: None,
        });
    }
    lib
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<(String, String)>) {
    if out.len() >= MAX_FILES {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut subdirs = Vec::new();
    let mut here = Vec::new();
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        let name = entry.file_name().to_string_lossy().to_string();
        if ft.is_dir() {
            if depth < MAX_DEPTH && !name.starts_with('.') {
                subdirs.push(entry.path());
            }
        } else if name.to_lowercase().ends_with(FUNSCRIPT_EXTENSION) {
            here.push((entry.path().to_string_lossy().to_string(), name));
        }
    }
    here.sort();
    out.extend(here);
    subdirs.sort();
    for d in subdirs {
        walk(&d, depth + 1, out);
    }
}

impl Library {
    /// Scripts for `media_name`, as `(path, suffix)`; suffix `None` is the
    /// default (bare `name.funscript`) track.
    pub fn resolve(&self, media_name: &str) -> Vec<(String, Option<String>)> {
        resolve_by_name(&self.files, media_name)
            .into_iter()
            .map(|r| (r.key, r.suffix))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_recursively_and_reports_counts() {
        let root = std::env::temp_dir().join(format!("cs-lib-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("A.funscript"), "{}").unwrap();
        std::fs::write(root.join("sub").join("A.pitch.funscript"), "{}").unwrap();
        std::fs::write(root.join("notes.txt"), "").unwrap();

        let missing = root.join("nope").to_string_lossy().to_string();
        let lib = scan(&[root.to_string_lossy().to_string(), missing]);
        assert_eq!(lib.folders[0].count, 2);
        assert_eq!(lib.folders[1].error.as_deref(), Some("folder not found"));

        let r = lib.resolve("C:\\videos\\a.mp4");
        let suffixes: Vec<Option<String>> = r.iter().map(|(_, s)| s.clone()).collect();
        assert_eq!(suffixes, vec![None, Some("pitch".to_string())]);
        let _ = std::fs::remove_dir_all(&root);
    }
}
