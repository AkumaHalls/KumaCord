//! `<folder>/index.json`: the gallery's cache of the folder's clips.
//!
//! The MP4's own metadata box is the source of truth (title, favorite, posted, duration, edit);
//! the index only saves re-reading every file on every start. Each entry is keyed by file name and
//! invalidated by size + modification time, so a file replaced or edited outside the app is read
//! again. Deleting the index costs one scan, never data.

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use vox_capture::clips::ClipMeta;

/// The index lives next to the clips, so moving the folder keeps it.
pub fn path(dir: &Path) -> PathBuf {
    dir.join("index.json")
}

/// One cached file: enough to know whether the metadata box must be read again.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Cached {
    pub name: String,
    pub size: u64,
    pub mtime_ms: u64,
    pub meta: ClipMeta,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Index {
    #[serde(default = "one")]
    pub v: u32,
    #[serde(default)]
    pub entries: Vec<Cached>,
}

impl Default for Index {
    fn default() -> Self {
        Self {
            v: 1,
            entries: Vec::new(),
        }
    }
}

fn one() -> u32 {
    1
}

impl Index {
    /// Reads the index; anything unreadable (missing, old, corrupt) is an empty index: a scan.
    pub fn load(dir: &Path) -> Self {
        let Ok(bytes) = std::fs::read(path(dir)) else {
            return Self::default();
        };
        let mut idx: Self = serde_json::from_slice(&bytes).unwrap_or_default();
        if idx.v != 1 {
            idx = Self::default();
        }
        idx
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let bytes = serde_json::to_vec(self).unwrap_or_else(|_| b"{}".to_vec());
        let p = path(dir);
        let tmp = p.with_extension("json.part");
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(tmp, p)
    }

    /// The cached metadata of `name`, if the file is unchanged since it was read.
    pub fn get(&self, name: &str, size: u64, mtime_ms: u64) -> Option<&ClipMeta> {
        self.entries
            .iter()
            .find(|e| e.name == name && e.size == size && e.mtime_ms == mtime_ms)
            .map(|e| &e.meta)
    }

    pub fn put(&mut self, name: &str, size: u64, mtime_ms: u64, meta: ClipMeta) {
        self.entries.retain(|e| e.name != name);
        self.entries.push(Cached {
            name: name.into(),
            size,
            mtime_ms,
            meta,
        });
    }

    /// Replaces one entry's metadata, keeping its file key (a rename or a favorite).
    pub fn update_meta(&mut self, name: &str, meta: ClipMeta) {
        if let Some(e) = self.entries.iter_mut().find(|e| e.name == name) {
            e.meta = meta;
        }
    }

    pub fn remove(&mut self, name: &str) {
        self.entries.retain(|e| e.name != name);
    }
}

/// Modification time in milliseconds (0 when the platform cannot tell).
pub fn mtime_ms(path: &Path) -> u64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(id: &str) -> ClipMeta {
        let mut m = ClipMeta::new(
            "Jogo".into(),
            1920,
            1080,
            30,
            30_000,
            vox_capture::clips::ClipMethod::Manual,
        );
        m.id = id.into();
        m
    }

    /// The index survives a restart, ignores a changed file and outlives a deleted one.
    #[test]
    fn the_cache_only_trusts_matching_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut idx = Index::default();
        idx.put("a.mp4", 100, 5, meta("a"));
        idx.save(dir.path()).unwrap();

        let idx = Index::load(dir.path());
        assert_eq!(idx.get("a.mp4", 100, 5).map(|m| m.id.as_str()), Some("a"));
        // Same name, other bytes: read the box again (the cache must not answer).
        assert!(idx.get("a.mp4", 101, 5).is_none());
        assert!(idx.get("a.mp4", 100, 6).is_none());
        assert!(idx.get("b.mp4", 100, 5).is_none());
    }

    #[test]
    fn a_corrupt_index_is_just_an_empty_one() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(path(dir.path()), b"{not json").unwrap();
        assert!(Index::load(dir.path()).entries.is_empty());
        std::fs::write(path(dir.path()), br#"{"v":9,"entries":[]}"#).unwrap();
        assert!(Index::load(dir.path()).entries.is_empty());
    }

    #[test]
    fn a_rename_keeps_the_file_key() {
        let mut idx = Index::default();
        idx.put("a.mp4", 100, 5, meta("a"));
        let mut renamed = meta("a");
        renamed.title = Some("Boa jogada".into());
        idx.update_meta("a.mp4", renamed.clone());
        let e = &idx.entries[0];
        assert_eq!((e.size, e.mtime_ms), (100, 5));
        assert_eq!(e.meta.title.as_deref(), Some("Boa jogada"));
    }
}
