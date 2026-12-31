//! Local media folder support: decide which files are playable media and list
//! a folder's contents for the channel column.

use std::fs;
use std::path::{Path, PathBuf};

/// Extensions treated as local video/audio media.
pub const MEDIA_EXTENSIONS: &[&str] = &[
    "mp4", "mkv", "avi", "mov", "wmv", "webm", "m4v", "flv", "3gp", "ogv", "ts", "mts", "m2ts",
    "mpg", "mpeg", "vob", "iso", "asf", "rm", "rmvb", "divx", "mp3", "m4a", "aac", "flac", "ogg",
    "oga", "opus", "wav", "wma", "mka", "ac3",
];

pub fn is_media_file(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    MEDIA_EXTENSIONS
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(ext))
}

/// Media files directly inside `dir`, sorted case-insensitively by file name.
pub fn list_media_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("Cannot read folder {}: {e}", dir.display()))?;
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() && is_media_file(&path) {
            files.push(path);
        }
    }
    files.sort_by(|a, b| {
        let a_name = a
            .file_name()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let b_name = b
            .file_name()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        a_name.cmp(&b_name).then_with(|| a.cmp(b))
    });
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ferrix-local-{tag}-{unique}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn recognises_media_extensions_case_insensitively() {
        assert!(is_media_file(Path::new("Film.MKV")));
        assert!(is_media_file(Path::new("song.flac")));
        assert!(!is_media_file(Path::new("notes.txt")));
        assert!(!is_media_file(Path::new("poster.jpg")));
        assert!(!is_media_file(Path::new("no_extension")));
    }

    #[test]
    fn lists_only_media_files_sorted() {
        let dir = temp_dir("list");
        fs::write(dir.join("b Movie.mp4"), b"x").unwrap();
        fs::write(dir.join("A Movie.mkv"), b"x").unwrap();
        fs::write(dir.join("notes.txt"), b"x").unwrap();
        fs::write(dir.join("poster.jpg"), b"x").unwrap();
        fs::create_dir_all(dir.join("subdir")).unwrap();
        fs::write(dir.join("subdir").join("nested.mp4"), b"x").unwrap();

        let files = list_media_files(&dir).unwrap();
        let names: Vec<String> = files
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["A Movie.mkv", "b Movie.mp4"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_folder_is_an_error() {
        let dir = temp_dir("missing");
        let missing = dir.join("does-not-exist");
        assert!(list_media_files(&missing).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
