//! The local clips library: what is in the folder, and the edits the gallery makes.
//!
//! The folder holds one MP4 per clip (the recorder writes them, `vox_capture::clips`) and a JPEG
//! sidecar with its thumbnail. Each file carries its own metadata box (id, app, duration, title,
//! favorite, posted, edit): this module reads those boxes through the index cache (`index.rs`) and
//! writes them back on a rename or a favorite. Nothing here talks to the network: a clip leaves
//! this machine only when the user shares it (T7).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use vox_capture::clips::{mp4, ClipMeta, ClipMethod};

use super::index::{self, Index};

/// One clip of the folder, as the gallery sees it.
#[derive(Debug, Clone)]
pub struct LibraryEntry {
    pub path: PathBuf,
    pub thumb: Option<PathBuf>,
    pub meta: ClipMeta,
    pub size: u64,
}

impl LibraryEntry {
    /// The title if the user set one, else "App · HH:MM" (UTC clock, see `ClipMeta`).
    pub fn name(&self) -> String {
        self.meta.display_name()
    }

    /// The length the card shows (the edit's, not the raw file's).
    pub fn length_ms(&self) -> u64 {
        self.meta.edit.length_ms(self.meta.duration_ms)
    }

    /// Favorites and clips already shared are never removed by the automatic cleanup.
    pub fn protected(&self) -> bool {
        self.meta.favorite || self.meta.posted
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    #[error("disco: {0}")]
    Io(#[from] std::io::Error),
    #[error("mp4: {0}")]
    Mp4(#[from] mp4::Mp4Error),
    #[error("este clipe não está mais na pasta")]
    Missing,
}

/// Which clips the automatic cleanup may consider ("Excluir clipes": todos ou só os automáticos).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PruneScope {
    #[default]
    All,
    /// Only clips the detector saved; a manual clip is never touched by this scope.
    Automatic,
}

impl PruneScope {
    fn admits(self, e: &LibraryEntry) -> bool {
        match self {
            PruneScope::All => true,
            PruneScope::Automatic => e.meta.method == ClipMethod::Auto,
        }
    }
}

/// What the automatic cleanup may remove. Both limits are off when `None`; protected clips
/// (favorites and posted ones) are never touched.
#[derive(Debug, Clone, Copy, Default)]
pub struct PrunePolicy {
    /// Clips older than this many days.
    pub max_age_days: Option<u32>,
    /// Keep the folder under this many bytes (oldest clips go first).
    pub max_total_bytes: Option<u64>,
    /// Which clips may go (the default is every unprotected clip).
    pub scope: PruneScope,
}

pub struct Library {
    dir: PathBuf,
    index: Index,
    entries: Vec<LibraryEntry>,
}

impl Library {
    /// Opens the folder (it does not have to exist yet) and reads it.
    pub fn open(dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        let index = Index::load(&dir);
        let mut lib = Self {
            dir,
            index,
            entries: Vec::new(),
        };
        lib.refresh();
        lib
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn entries(&self) -> &[LibraryEntry] {
        &self.entries
    }

    pub fn get(&self, path: &Path) -> Option<&LibraryEntry> {
        self.entries.iter().find(|e| e.path == path)
    }

    pub fn total_bytes(&self) -> u64 {
        self.entries.iter().map(|e| e.size).sum()
    }

    /// Re-reads the folder: new or changed files get their metadata box read, vanished ones drop
    /// out and the index is saved. Returns whether the visible list changed.
    pub fn refresh(&mut self) -> bool {
        let old = std::mem::take(&mut self.entries);
        let mut entries = Vec::new();
        let mut next = Index {
            v: 1,
            entries: Vec::new(),
        };
        let mut files: Vec<PathBuf> = std::fs::read_dir(&self.dir)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| {
                        p.extension()
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"))
                    })
                    .collect()
            })
            .unwrap_or_default();
        files.sort();
        for path in files {
            let Ok(md) = std::fs::metadata(&path) else {
                continue;
            };
            let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            let mtime = index::mtime_ms(&path);
            let meta = match self.index.get(&name, md.len(), mtime) {
                Some(m) => m.clone(),
                None => match mp4::read_meta(&path) {
                    Some(m) => m,
                    // Not one of ours (or truncated): not a clip the gallery can show.
                    None => continue,
                },
            };
            next.put(&name, md.len(), mtime, meta.clone());
            entries.push(LibraryEntry {
                path: path.clone(),
                thumb: thumb_of(&path),
                meta,
                size: md.len(),
            });
        }
        entries.sort_by(|a, b| {
            b.meta
                .created_at_ms
                .cmp(&a.meta.created_at_ms)
                .then_with(|| b.path.cmp(&a.path))
        });
        let changed = entries.len() != old.len()
            || entries
                .iter()
                .zip(&old)
                .any(|(a, b)| a.path != b.path || a.size != b.size || a.meta != b.meta);
        let index_changed = next.entries.len() != self.index.entries.len()
            || next
                .entries
                .iter()
                .zip(&self.index.entries)
                .any(|(a, b)| a.name != b.name || a.size != b.size || a.mtime_ms != b.mtime_ms);
        self.entries = entries;
        self.index = next;
        if index_changed {
            // A read-only folder still shows its clips; only the cache is lost.
            let _ = self.index.save(&self.dir);
        }
        changed
    }

    /// Marks (or unmarks) a favorite, in the metadata box and in the cache.
    pub fn set_favorite(&mut self, path: &Path, on: bool) -> Result<(), LibraryError> {
        self.edit(path, |meta| meta.favorite = on)
    }

    /// Sets the card's title (empty input clears it, going back to "App · HH:MM").
    pub fn rename(&mut self, path: &Path, title: Option<String>) -> Result<(), LibraryError> {
        let title = title
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty());
        self.edit(path, |meta| meta.title = title)
    }

    /// Writes the edited metadata of one clip (the player's trim and audio toggles, T6).
    pub fn edit(
        &mut self,
        path: &Path,
        change: impl FnOnce(&mut ClipMeta),
    ) -> Result<(), LibraryError> {
        let entry = self
            .entries
            .iter()
            .find(|e| e.path == path)
            .ok_or(LibraryError::Missing)?;
        let mut meta = entry.meta.clone();
        change(&mut meta);
        mp4::update_meta(path, &meta)?;
        let name = file_name(path);
        if let Some(e) = self.entries.iter_mut().find(|e| e.path == path) {
            e.meta = meta.clone();
        }
        self.index.update_meta(&name, meta);
        let _ = self.index.save(&self.dir);
        Ok(())
    }

    /// Deletes the clip and its thumbnail. Missing files are not an error: the goal is met.
    pub fn delete(&mut self, path: &Path) -> Result<(), LibraryError> {
        self.remove_files(path)?;
        self.entries.retain(|e| e.path != path);
        self.index.remove(&file_name(path));
        let _ = self.index.save(&self.dir);
        Ok(())
    }

    /// The automatic cleanup: old clips first, then the oldest unprotected ones until the folder
    /// fits. Returns what was deleted.
    pub fn prune(&mut self, policy: &PrunePolicy, now_ms: u64) -> Vec<PathBuf> {
        let mut doomed: Vec<PathBuf> = Vec::new();
        if let Some(days) = policy.max_age_days.filter(|d| *d > 0) {
            let cutoff = now_ms.saturating_sub(u64::from(days) * 86_400_000);
            for e in &self.entries {
                if !e.protected() && policy.scope.admits(e) && e.meta.created_at_ms < cutoff {
                    doomed.push(e.path.clone());
                }
            }
        }
        if let Some(max) = policy.max_total_bytes.filter(|m| *m > 0) {
            let gone: HashSet<&Path> = doomed.iter().map(|p| p.as_path()).collect();
            let mut total: u64 = self
                .entries
                .iter()
                .filter(|e| !gone.contains(e.path.as_path()))
                .map(|e| e.size)
                .sum();
            if total > max {
                let mut candidates: Vec<&LibraryEntry> = self
                    .entries
                    .iter()
                    .filter(|e| {
                        !e.protected() && policy.scope.admits(e) && !gone.contains(e.path.as_path())
                    })
                    .collect();
                candidates.sort_by_key(|e| e.meta.created_at_ms);
                for e in candidates {
                    if total <= max {
                        break;
                    }
                    total = total.saturating_sub(e.size);
                    doomed.push(e.path.clone());
                }
            }
        }
        for path in &doomed {
            if let Ok(()) = self.remove_files(path) {
                self.entries.retain(|e| &e.path != path);
                self.index.remove(&file_name(path));
            }
        }
        if !doomed.is_empty() {
            let _ = self.index.save(&self.dir);
        }
        doomed
    }

    /// Moves every clip (and the index) to another folder: the settings' folder picker (T8).
    pub fn move_to(&mut self, new_dir: &Path) -> Result<(), LibraryError> {
        std::fs::create_dir_all(new_dir)?;
        for e in &self.entries {
            let Some(name) = e.path.file_name() else {
                continue;
            };
            let dst = new_dir.join(name);
            move_file(&e.path, &dst)?;
            if let Some(thumb) = &e.thumb {
                if let Some(tname) = thumb.file_name() {
                    let _ = move_file(thumb, &new_dir.join(tname));
                }
            }
        }
        let old_index = index::path(&self.dir);
        if old_index.exists() {
            let _ = move_file(&old_index, &index::path(new_dir));
        }
        self.dir = new_dir.to_path_buf();
        self.index = Index::load(&self.dir);
        self.refresh();
        Ok(())
    }

    fn remove_files(&self, path: &Path) -> Result<(), LibraryError> {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let thumb = thumb_of(path);
        if let Some(t) = thumb {
            let _ = std::fs::remove_file(t);
        }
        Ok(())
    }
}

/// `<stem>.jpg` when the recorder left a thumbnail beside the clip.
pub fn thumb_of(path: &Path) -> Option<PathBuf> {
    let p = path.with_extension("jpg");
    p.is_file().then_some(p)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Rename, or copy + remove across volumes (a folder on another drive).
fn move_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    if std::fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    std::fs::copy(src, dst)?;
    std::fs::remove_file(src)
}

#[cfg(test)]
mod tests {
    use super::*;
    use vox_capture::clips::mp4::{VideoConfig, VideoSample};
    use vox_capture::clips::ClipMethod;

    /// A real MP4 with one keyframe: enough for the muxer and for `read_meta`.
    fn write_clip(
        dir: &Path,
        name: &str,
        app: &str,
        created_ms: u64,
        method: ClipMethod,
    ) -> PathBuf {
        let sps = [
            0x67u8, 0x42, 0x00, 0x1e, 0x95, 0xa8, 0x14, 0x01, 0x6e, 0x9b, 0x80,
        ];
        let pps = [0x68u8, 0xce, 0x3c, 0x80];
        let idr = [0x65u8, 0x88, 0x84, 0x00, 0x21];
        let mut frame = Vec::new();
        for n in [sps.as_slice(), pps.as_slice(), idr.as_slice()] {
            frame.extend_from_slice(&[0, 0, 0, 1]);
            frame.extend_from_slice(n);
        }
        let mut meta = ClipMeta::new(app.into(), 1920, 1080, 30, 1_000, method);
        meta.created_at_ms = created_ms;
        let bytes = mp4::mux(
            VideoConfig {
                width: 1920,
                height: 1080,
                fps: 30,
            },
            &[VideoSample {
                data: &frame,
                keyframe: true,
                ts_us: 0,
            }],
            &[],
            &meta,
        )
        .unwrap();
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    fn dir(tag: &str) -> tempfile::TempDir {
        tempfile::tempdir().unwrap_or_else(|e| panic!("{tag}: {e}"))
    }

    /// The folder's clips come newest first, and the index is only a cache: deleting it loses
    /// nothing.
    #[test]
    fn the_folder_is_the_library() {
        let d = dir("lib");
        write_clip(d.path(), "a.mp4", "Jogo A", 1_000, ClipMethod::Manual);
        write_clip(d.path(), "b.mp4", "Jogo B", 2_000, ClipMethod::Auto);
        std::fs::write(d.path().join("notes.txt"), b"not a clip").unwrap();
        let lib = Library::open(d.path());
        assert_eq!(lib.entries().len(), 2);
        assert_eq!(lib.entries()[0].meta.app, "Jogo B");
        assert_eq!(lib.entries()[0].name(), "Jogo B · 00:00");
        assert_eq!(lib.entries()[1].meta.app, "Jogo A");

        std::fs::remove_file(index::path(d.path())).unwrap();
        let rebuilt = Library::open(d.path());
        assert_eq!(rebuilt.entries().len(), 2);
        assert!(index::path(d.path()).is_file());
    }

    /// A favorite and a title live in the file: a fresh open reads them back.
    #[test]
    fn edits_survive_a_reopen() {
        let d = dir("edit");
        let p = write_clip(d.path(), "a.mp4", "Jogo", 1_000, ClipMethod::Manual);
        let mut lib = Library::open(d.path());
        lib.set_favorite(&p, true).unwrap();
        lib.rename(&p, Some("  Golaço  ".into())).unwrap();
        let again = Library::open(d.path());
        let e = &again.entries()[0];
        assert!(e.meta.favorite);
        assert_eq!(e.meta.title.as_deref(), Some("Golaço"));
        assert_eq!(e.name(), "Golaço");

        // An empty title goes back to the automatic name.
        let mut lib = again;
        lib.rename(&p, Some("   ".into())).unwrap();
        assert_eq!(Library::open(d.path()).entries()[0].name(), "Jogo · 00:00");
    }

    #[test]
    fn deleting_removes_the_file_the_thumbnail_and_the_card() {
        let d = dir("del");
        let p = write_clip(d.path(), "a.mp4", "Jogo", 1_000, ClipMethod::Manual);
        let thumb = p.with_extension("jpg");
        std::fs::write(&thumb, b"jpg").unwrap();
        let mut lib = Library::open(d.path());
        assert!(lib.entries()[0].thumb.is_some());
        lib.delete(&p).unwrap();
        assert!(lib.entries().is_empty());
        assert!(!p.exists());
        assert!(!thumb.exists());
        // Deleting again is not an error.
        lib.delete(&p).unwrap();
    }

    /// The cleanup never touches a favorite or a posted clip, and trims by age and by size.
    #[test]
    fn the_cleanup_spares_what_must_stay() {
        let d = dir("prune");
        let old = write_clip(d.path(), "old.mp4", "Jogo", 1_000, ClipMethod::Auto);
        let old_manual = write_clip(
            d.path(),
            "old-manual.mp4",
            "Jogo",
            1_000,
            ClipMethod::Manual,
        );
        let fav = write_clip(d.path(), "fav.mp4", "Jogo", 1_000, ClipMethod::Auto);
        let keep = write_clip(
            d.path(),
            "keep.mp4",
            "Jogo",
            10_000_000_000,
            ClipMethod::Manual,
        );
        let mut lib = Library::open(d.path());
        lib.set_favorite(&fav, true).unwrap();

        // "Só os automáticos": only the old automatic clip is a candidate.
        let cut = lib.prune(
            &PrunePolicy {
                max_age_days: Some(30),
                max_total_bytes: None,
                scope: PruneScope::Automatic,
            },
            100 * 86_400_000,
        );
        assert_eq!(cut, vec![old.clone()]);
        assert!(
            old_manual.exists(),
            "a manual clip survives the automatic scope"
        );
        assert!(fav.exists(), "a favorite is never touched");

        // Every clip: the old manual one goes too, the favorite stays.
        let removed = lib.prune(
            &PrunePolicy {
                max_age_days: Some(30),
                max_total_bytes: None,
                ..Default::default()
            },
            100 * 86_400_000,
        );
        assert_eq!(removed, vec![old_manual]);
        assert!(fav.exists() && keep.exists());
        assert_eq!(lib.entries().len(), 2);

        // A size limit removes the oldest unprotected clip, not the favorite.
        let gone = lib.prune(
            &PrunePolicy {
                max_age_days: None,
                max_total_bytes: Some(1),
                ..Default::default()
            },
            100 * 86_400_000,
        );
        assert_eq!(gone, vec![keep]);
        assert_eq!(lib.entries().len(), 1);
    }

    /// Changing the folder moves the clips and the library keeps working there.
    #[test]
    fn moving_the_folder_keeps_the_library() {
        let d = dir("move-src");
        let e = dir("move-dst");
        let p = write_clip(d.path(), "a.mp4", "Jogo", 1_000, ClipMethod::Manual);
        std::fs::write(p.with_extension("jpg"), b"jpg").unwrap();
        let mut lib = Library::open(d.path());
        assert_eq!(lib.entries().len(), 1);
        lib.move_to(e.path()).unwrap();
        assert_eq!(lib.dir(), e.path());
        assert_eq!(lib.entries().len(), 1);
        assert!(e.path().join("a.mp4").is_file());
        assert!(e.path().join("a.jpg").is_file());
        assert!(!p.exists());
        assert_eq!(Library::open(e.path()).entries().len(), 1);
    }
}
