//! `clips-a` (v2.0): the local rolling capture end to end, without a real game.
//!
//! Logs in, starts the capture of the primary monitor with the settings' folder, lets the buffer
//! fill, saves with the same [`Cmd::ClipSave`] Alt+C sends, and checks what landed on disk: an
//! MP4 over 10 KB whose metadata box names the app and the duration, a thumbnail sidecar and the
//! toast (the UI holds the saved clip). Then stops and checks the encoder was released.

use super::{Auto, Screen};
use crate::app::{App, Center};
use crate::backend::Cmd;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use vox_capture::clips::mp4::{self, VideoConfig, VideoSample};
use vox_capture::clips::{ClipCrop, ClipEdit, ClipMeta, ClipSignal, SignalKind};
use vox_capture::VideoTarget;
use vox_client_core::clips::{ClipMethod, ClipTarget};
use vox_client_core::hub::{HttpStatusError, HubClient};
use vox_proto::{Attachment, DmId, UserId};

/// `clips-b`: Bia's downloaded length and the status Caio got, or the error the round hit.
type PeerCheck = Arc<Mutex<Option<Result<(u64, u16), String>>>>;

/// `clips-p`'s state: the clip it recorded, and where "Salvar como" should put the copy.
#[derive(Default)]
pub struct State {
    pub clip: Option<PathBuf>,
    pub dst: Option<PathBuf>,
    /// `clips-b`: the recorded clip, the DM it was shared in and the stored attachment.
    pub share_clip: Option<PathBuf>,
    pub share_dm: Option<DmId>,
    pub share_att: Option<Attachment>,
    /// Bia's first DM could not be written (the message on screen).
    pub dm_error: Arc<Mutex<Option<String>>>,
    /// The peer-side check: Bia's download's length and the status Caio got (`0`: not refused).
    pub peer: PeerCheck,
    /// `clips-b`: the one `E2eeCmd::Sync` sent to learn Bia's key (the peer code arrives from the
    /// hub; a second sync would only repeat it).
    pub synced: bool,
    /// `clips-b`: the DM was opened so its history (Bia's first line) loads.
    pub opened: bool,
}

impl Auto {
    pub(super) fn run_clips_a(&mut self, app: &mut App) -> Option<i32> {
        match self.step {
            0 => self.connect(app),
            1 => {
                if app.screen == Screen::Main && app.ready && app.hub_up {
                    let Some(cfg) = app.settings.clips.to_service() else {
                        return self.fail("clips: no folder in the settings");
                    };
                    let Some(monitors) =
                        vox_capture::list_monitors().ok().filter(|m| !m.is_empty())
                    else {
                        return self.fail("clips: no monitor to record");
                    };
                    let index = monitors.iter().position(|m| m.primary).unwrap_or(0);
                    let m = &monitors[index];
                    tracing::info!(target: "autotest", "AUTOTEST clips: monitor {index} ({}x{}), folder {}", m.width, m.height, cfg.dir.display());
                    app.backend.send(Cmd::ClipStart {
                        cfg,
                        target: ClipTarget {
                            video: VideoTarget::Monitor(index),
                            app: "Autoteste".into(),
                            pid: 0,
                        },
                    });
                    self.goto(2, "start requested");
                } else if self.waited(30) || app.form.error.is_some() {
                    return self.fail(&format!(
                        "could not log in: {}",
                        app.form.error.clone().unwrap_or_default()
                    ));
                }
            }
            2 => {
                if app.clips.is_recording() {
                    let name = app.clips.recording_app().unwrap_or("?").to_string();
                    tracing::info!(target: "autotest", "AUTOTEST clips: recording {name}; filling the buffer");
                    self.goto(3, "recording");
                } else if let Some(e) = app.clips.last_error() {
                    return self.fail(&format!("the capture did not start: {e}"));
                } else if self.waited(20) {
                    return self.fail("the capture did not start in 20 s");
                }
            }
            3 if self.waited(4) => {
                // Exactly what Alt+C sends: the hotkey callback builds this same command.
                app.backend.send(Cmd::ClipSave {
                    method: ClipMethod::Manual,
                    title: Some("autoteste".into()),
                });
                self.goto(4, "save requested");
            }
            4 => {
                if let Some(clip) = app.clips.last_saved() {
                    let size = std::fs::metadata(&clip.path).map(|m| m.len()).unwrap_or(0);
                    let dur = clip.meta.duration_ms;
                    let thumb = clip.thumb.as_ref().is_some_and(|p| p.exists());
                    let box_meta = vox_capture::clips::mp4::read_meta(&clip.path);
                    tracing::info!(target: "autotest", "AUTOTEST clips: saved {} ({size} bytes, {dur} ms, app {:?}, thumb {thumb})", clip.path.display(), clip.meta.app);
                    if size < 10_000 {
                        return self.fail(&format!("the clip is {size} bytes"));
                    }
                    if dur < 2_000 {
                        return self.fail(&format!("the clip is {dur} ms long"));
                    }
                    if clip.meta.app != "Autoteste" {
                        return self.fail("the clip lost its app name");
                    }
                    if !thumb {
                        return self.fail("no thumbnail next to the clip");
                    }
                    match box_meta {
                        Some(m) if m.app == "Autoteste" && m.duration_ms == dur => {}
                        other => {
                            return self.fail(&format!("the MP4 metadata box reads {other:?}"))
                        }
                    }
                    self.goto(45, "clip verified; taking the toast shot");
                } else if let Some(e) = app.clips.last_error() {
                    return self.fail(&format!("the save failed: {e}"));
                } else if self.waited(20) {
                    return self.fail("no clip was saved in 20 s");
                }
            }
            45 if self.waited(2) => {
                // The toast is up with the thumbnail (it stays 10 s): the screenshot of what the
                // player sees right after Alt+C.
                super::shots::save(app, "clips-toast");
                app.backend.send(Cmd::ClipStop);
                self.goto(5, "toast shot; stopping");
            }
            5 => {
                if !app.clips.is_recording() {
                    tracing::info!(target: "autotest", "AUTOTEST clips: stopped; the toast and the file checked out");
                    return self.pass();
                } else if self.waited(5) {
                    return self.fail("the recording did not stop");
                }
            }
            _ => {}
        }
        None
    }

    /// `clips-e`: the game-state path end to end. Records the primary monitor, posts the same
    /// JSON a CS2 Game State Integration file sends to the local endpoint, and checks the clip
    /// that came back: automatic, stamped with the kill, long enough to include the post-roll and
    /// cut to the configured length instead of keeping everything recorded since the start.
    pub(super) fn run_clips_e(&mut self, app: &mut App) -> Option<i32> {
        use vox_client_core::clips::events::{GSI_PORT, POST_ROLL_MS};
        /// Long enough for the keyframe watchdog to split the recording, short enough to test fast.
        /// `KUMA_AUTOTEST_CLIP_MS` runs the same proof at the real clip length (120000 = 2 min).
        const LENGTH_MS: u64 = 10_000;
        let length_ms = std::env::var("KUMA_AUTOTEST_CLIP_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(LENGTH_MS);
        match self.step {
            0 => self.connect(app),
            1 => {
                if app.screen == Screen::Main && app.ready && app.hub_up {
                    // The clips controller re-applies the settings to the running capture, so the
                    // test length has to be the setting itself, not just the start payload.
                    app.settings.clips.length_ms = length_ms;
                    let Some(mut cfg) = app.settings.clips.to_service() else {
                        return self.fail("clips-e: no folder in the settings");
                    };
                    // The save must trim at a keyframe the watchdog asked for: the encoder alone
                    // only emits one at the start, which made every clip as long as the session.
                    cfg.length_ms = length_ms;
                    let Some(monitors) =
                        vox_capture::list_monitors().ok().filter(|m| !m.is_empty())
                    else {
                        return self.fail("clips-e: no monitor to record");
                    };
                    let index = monitors.iter().position(|m| m.primary).unwrap_or(0);
                    tracing::info!(target: "autotest", "AUTOTEST clips-e: monitor {index}, folder {}", cfg.dir.display());
                    app.backend.send(Cmd::ClipStart {
                        cfg,
                        target: ClipTarget {
                            video: VideoTarget::Monitor(index),
                            app: "Autoteste".into(),
                            pid: 0,
                        },
                    });
                    self.goto(2, "start requested");
                } else if self.waited(30) || app.form.error.is_some() {
                    return self.fail(&format!(
                        "could not log in: {}",
                        app.form.error.clone().unwrap_or_default()
                    ));
                }
            }
            2 => {
                if app.clips.is_recording() {
                    tracing::info!(target: "autotest", "AUTOTEST clips-e: recording; filling the buffer");
                    self.goto(3, "recording");
                } else if let Some(e) = app.clips.last_error() {
                    return self.fail(&format!("the capture did not start: {e}"));
                } else if self.waited(20) {
                    return self.fail("the capture did not start in 20 s");
                }
            }
            // The buffer has to be longer than the ring keeps (length + 5 s margin), so the save
            // either trims at the configured length or hands back everything since the start.
            3 if self.waited(length_ms / 1000 + 10) => {
                let waited = length_ms / 1000 + 10;
                match post_cs2_kill(GSI_PORT) {
                    Ok(()) => self.goto(
                        4,
                        &format!("CS2 payload delivered after {waited} s of buffer"),
                    ),
                    Err(e) => {
                        return self.fail(&format!("the GSI endpoint refused the payload: {e}"))
                    }
                }
            }
            4 => {
                if let Some(clip) = app.clips.last_saved() {
                    let size = std::fs::metadata(&clip.path).map(|m| m.len()).unwrap_or(0);
                    let dur = clip.meta.duration_ms;
                    let signal = clip.meta.signals.first().map(|s| (s.kind, s.at_ms));
                    let thumb = clip.thumb.as_ref().is_some_and(|p| p.exists());
                    tracing::info!(target: "autotest", "AUTOTEST clips-e: saved {} ({size} bytes, {dur} ms, signal {signal:?})", clip.path.display());
                    if clip.meta.method != ClipMethod::Auto {
                        return self.fail(&format!(
                            "the clip came back as {:?}, not Auto",
                            clip.meta.method
                        ));
                    }
                    let Some((kind, at_ms)) = signal else {
                        return self.fail("the clip has no signal");
                    };
                    if !kind.is_game_event() {
                        return self
                            .fail(&format!("the clip signal is {kind:?}, not a game event"));
                    }
                    if size < 10_000 {
                        return self.fail(&format!("the clip is {size} bytes"));
                    }
                    if dur < at_ms + POST_ROLL_MS - 1_000 {
                        return self.fail(&format!(
                            "the clip is {dur} ms, too short for the post-roll after {at_ms} ms"
                        ));
                    }
                    // Keyframes are requested every 2 s, so the cut lands on one at or before the
                    // target: the clip is length_ms plus at most one keyframe interval. Without
                    // them the whole buffer would be kept.
                    if dur < length_ms - 500 {
                        return self.fail(&format!(
                            "the clip is {dur} ms, shorter than the configured {length_ms} ms"
                        ));
                    }
                    if dur > length_ms + 4_000 {
                        return self.fail(&format!(
                            "the clip is {dur} ms: the save kept the whole buffer instead of cutting at {length_ms} ms"
                        ));
                    }
                    if !thumb {
                        return self.fail("no thumbnail next to the clip");
                    }
                    match vox_capture::clips::mp4::read_meta(&clip.path) {
                        Some(m) if m.signals.iter().any(|s| s.kind.is_game_event()) => {}
                        other => {
                            return self
                                .fail(&format!("the MP4 metadata box lost the event: {other:?}"))
                        }
                    }
                    app.backend.send(Cmd::ClipStop);
                    self.goto(5, "clip verified; stopping");
                } else if let Some(e) = app.clips.last_error() {
                    return self.fail(&format!("the save failed: {e}"));
                } else if self.waited(20) {
                    return self.fail("no game-event clip was saved in 20 s");
                }
            }
            5 => {
                if !app.clips.is_recording() {
                    tracing::info!(target: "autotest", "AUTOTEST clips-e: stopped; the game-event clip checked out");
                    return self.pass();
                } else if self.waited(5) {
                    return self.fail("the recording did not stop");
                }
            }
            _ => {}
        }
        None
    }

    /// `clips-ab`: the Arena Breakout path end to end. Records the primary monitor, confirms the
    /// settings page reports the log the watcher follows, appends a kill record to that log in the
    /// game's own encoding (letters XOR 0x43) and checks the automatic clip that came back.
    pub(super) fn run_clips_ab(&mut self, app: &mut App) -> Option<i32> {
        use vox_client_core::clips::events::{arena_log_path, Game, POST_ROLL_MS};
        const LENGTH_MS: u64 = 10_000;
        match self.step {
            0 => self.connect(app),
            1 => {
                if app.screen == Screen::Main && app.ready && app.hub_up {
                    let Some(log) = arena_log_path() else {
                        return self.fail("clips-ab: no log path (set KUMA_ARENA_LOG)");
                    };
                    app.settings.clips.length_ms = LENGTH_MS;
                    let Some(mut cfg) = app.settings.clips.to_service() else {
                        return self.fail("clips-ab: no folder in the settings");
                    };
                    cfg.length_ms = LENGTH_MS;
                    let Some(monitors) =
                        vox_capture::list_monitors().ok().filter(|m| !m.is_empty())
                    else {
                        return self.fail("clips-ab: no monitor to record");
                    };
                    let index = monitors.iter().position(|m| m.primary).unwrap_or(0);
                    // Start from an empty log: whatever this test appends is the raid's first
                    // kill, and nothing the machine already had can turn into a clip.
                    if let Some(parent) = log.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    if std::fs::write(&log, b"").is_err() {
                        return self.fail(&format!("clips-ab: could not write {}", log.display()));
                    }
                    tracing::info!(target: "autotest", "AUTOTEST clips-ab: monitor {index}, log {}, folder {}", log.display(), cfg.dir.display());
                    app.backend.send(Cmd::ClipStart {
                        cfg,
                        target: ClipTarget {
                            video: VideoTarget::Monitor(index),
                            app: "Autoteste".into(),
                            pid: 0,
                        },
                    });
                    self.goto(2, "start requested");
                } else if self.waited(30) || app.form.error.is_some() {
                    return self.fail(&format!(
                        "could not log in: {}",
                        app.form.error.clone().unwrap_or_default()
                    ));
                }
            }
            2 => {
                if app.clips.is_recording() {
                    tracing::info!(target: "autotest", "AUTOTEST clips-ab: recording; filling the buffer");
                    self.goto(3, "recording");
                } else if let Some(e) = app.clips.last_error() {
                    return self.fail(&format!("the capture did not start: {e}"));
                } else if self.waited(20) {
                    return self.fail("the capture did not start in 20 s");
                }
            }
            // The buffer has to be longer than the ring keeps, so the save has to trim at the
            // configured length instead of handing back everything since the start.
            3 if self.waited(LENGTH_MS / 1000 + 10) => {
                let status = app.clips.integration_status(Game::ArenaBreakoutInfinite);
                if !status.is_some_and(|s| s.installed) {
                    return self.fail(&format!(
                        "the settings page still says the Arena log is missing: {status:?}"
                    ));
                }
                let Some(log) = arena_log_path() else {
                    return self.fail("clips-ab: no log path (set KUMA_ARENA_LOG)");
                };
                match append_arena_kill(log.as_path()) {
                    Ok(()) => self.goto(4, "kill record appended"),
                    Err(e) => return self.fail(&format!("could not append the kill: {e}")),
                }
            }
            4 => {
                if let Some(clip) = app.clips.last_saved() {
                    let size = std::fs::metadata(&clip.path).map(|m| m.len()).unwrap_or(0);
                    let dur = clip.meta.duration_ms;
                    let signal = clip.meta.signals.first().map(|s| (s.kind, s.at_ms));
                    let thumb = clip.thumb.as_ref().is_some_and(|p| p.exists());
                    tracing::info!(target: "autotest", "AUTOTEST clips-ab: saved {} ({size} bytes, {dur} ms, signal {signal:?})", clip.path.display());
                    if clip.meta.method != ClipMethod::Auto {
                        return self.fail(&format!(
                            "the clip came back as {:?}, not Auto",
                            clip.meta.method
                        ));
                    }
                    let Some((kind, at_ms)) = signal else {
                        return self.fail("the clip has no signal");
                    };
                    if kind != SignalKind::Kill || !kind.is_game_event() {
                        return self
                            .fail(&format!("the clip signal is {kind:?}, not the Arena kill"));
                    }
                    if size < 10_000 {
                        return self.fail(&format!("the clip is {size} bytes"));
                    }
                    if dur < at_ms + POST_ROLL_MS - 1_000 {
                        return self.fail(&format!(
                            "the clip is {dur} ms, too short for the post-roll after {at_ms} ms"
                        ));
                    }
                    if dur < LENGTH_MS - 500 {
                        return self.fail(&format!(
                            "the clip is {dur} ms, shorter than the configured {LENGTH_MS} ms"
                        ));
                    }
                    if dur > LENGTH_MS + 4_000 {
                        return self.fail(&format!(
                            "the clip is {dur} ms: the save kept the whole buffer instead of cutting at {LENGTH_MS} ms"
                        ));
                    }
                    if !thumb {
                        return self.fail("no thumbnail next to the clip");
                    }
                    match vox_capture::clips::mp4::read_meta(&clip.path) {
                        Some(m) if m.signals.iter().any(|s| s.kind.is_game_event()) => {}
                        other => {
                            return self
                                .fail(&format!("the MP4 metadata box lost the event: {other:?}"))
                        }
                    }
                    app.backend.send(Cmd::ClipStop);
                    self.goto(5, "clip verified; stopping");
                } else if let Some(e) = app.clips.last_error() {
                    return self.fail(&format!("the save failed: {e}"));
                } else if self.waited(20) {
                    return self.fail("no Arena kill clip was saved in 20 s");
                }
            }
            5 => {
                if !app.clips.is_recording() {
                    tracing::info!(target: "autotest", "AUTOTEST clips-ab: stopped; the Arena kill clip checked out");
                    return self.pass();
                } else if self.waited(5) {
                    return self.fail("the recording did not stop");
                }
            }
            _ => {}
        }
        None
    }

    /// `clips-g`: the gallery end to end, without a game and without recording. A real MP4 is
    /// written into the settings' clips folder; the backend lists it, the card is favorited and
    /// renamed (both read back from the file's own metadata box) and the clip is deleted.
    pub(super) fn run_clips_g(&mut self, app: &mut App) -> Option<i32> {
        match self.step {
            0 => self.connect(app),
            1 => {
                if app.screen == Screen::Main && app.ready && app.hub_up {
                    let Some(dir) = app.settings.clips.folder() else {
                        return self.fail("clips-g: no folder in the settings");
                    };
                    if let Err(e) = std::fs::create_dir_all(&dir) {
                        return self
                            .fail(&format!("clips-g: could not create {}: {e}", dir.display()));
                    }
                    let path = write_test_clip(&dir);
                    app.center = Center::Clips;
                    app.clips_lib.request_scan();
                    tracing::info!(target: "autotest", "AUTOTEST clips-g: folder {}, clip {}", dir.display(), path.display());
                    self.goto(2, "clip written; scanning");
                } else if self.waited(30) || app.form.error.is_some() {
                    return self.fail(&format!(
                        "could not log in: {}",
                        app.form.error.clone().unwrap_or_default()
                    ));
                }
            }
            2 => {
                if app.clips_lib.entries().len() == 1 {
                    let entry = app.clips_lib.entries()[0].clone();
                    if entry.meta.app != "Autoteste" {
                        return self.fail(&format!("clips-g: the list names {:?}", entry.meta.app));
                    }
                    if entry.meta.method != ClipMethod::Auto || entry.meta.signals.len() != 1 {
                        return self.fail(&format!(
                            "clips-g: the automatic clip came back as {:?} with {} signals",
                            entry.meta.method,
                            entry.meta.signals.len()
                        ));
                    }
                    if app.center != Center::Clips {
                        return self.fail("clips-g: the gallery lost the center");
                    }
                    // Next frame: the window has painted the cards by then.
                    app.repaint_ctx().request_repaint();
                    self.goto(3, "listed; waiting for the paint");
                } else if let Some(e) = app.clips_lib.failed() {
                    return self.fail(&format!("clips-g: the scan failed: {e}"));
                } else if self.waited(30) {
                    return self.fail(&format!(
                        "clips-g: the scan brought {} clips",
                        app.clips_lib.entries().len()
                    ));
                }
            }
            3 => {
                let entry = app.clips_lib.entries().first().cloned()?;
                super::shots::save(app, "clips-gallery");
                let Some(dir) = app.settings.clips.folder() else {
                    return self.fail("clips-g: the folder vanished");
                };
                app.backend.send(Cmd::ClipsFavorite {
                    dir,
                    path: entry.path.clone(),
                    on: true,
                });
                self.goto(4, "shot taken; favoriting");
            }
            4 => {
                let entry = app.clips_lib.entries().first().cloned()?;
                if entry.meta.favorite {
                    match mp4::read_meta(&entry.path) {
                        Some(meta) if meta.favorite => {}
                        other => {
                            return self.fail(&format!(
                                "clips-g: the file did not keep the favorite: {other:?}"
                            ))
                        }
                    }
                    let Some(dir) = app.settings.clips.folder() else {
                        return self.fail("clips-g: the folder vanished");
                    };
                    app.backend.send(Cmd::ClipsRename {
                        dir,
                        path: entry.path.clone(),
                        title: Some("Golaço".into()),
                    });
                    self.goto(5, "favorited; renaming");
                    return None;
                }
                if let Some(e) = app.clips_lib.failed() {
                    return self.fail(&format!("clips-g: favorite failed: {e}"));
                }
                if self.waited(20) {
                    return self.fail("clips-g: the favorite never arrived");
                }
            }
            5 => {
                let entry = app.clips_lib.entries().first().cloned()?;
                if entry.name() == "Golaço" {
                    match mp4::read_meta(&entry.path) {
                        Some(meta) if meta.title.as_deref() == Some("Golaço") => {}
                        other => {
                            return self.fail(&format!(
                                "clips-g: the file did not keep the title: {other:?}"
                            ))
                        }
                    }
                    let Some(dir) = app.settings.clips.folder() else {
                        return self.fail("clips-g: the folder vanished");
                    };
                    app.clips_lib.select_only(&entry.path);
                    app.backend.send(Cmd::ClipsDelete {
                        dir,
                        paths: vec![entry.path.clone()],
                    });
                    self.goto(6, "renamed; deleting");
                    return None;
                }
                if let Some(e) = app.clips_lib.failed() {
                    return self.fail(&format!("clips-g: rename failed: {e}"));
                }
                if self.waited(20) {
                    return self.fail(&format!("clips-g: the card still reads {:?}", entry.name()));
                }
            }
            6 => {
                let path = app.settings.clips.folder().map(|d| d.join("galeria.mp4"));
                if app.clips_lib.entries().is_empty() && path.as_ref().is_some_and(|p| !p.exists())
                {
                    // The recap the app stages when an automatic session ends, for the shot.
                    app.clips_lib.show_recap(2);
                    app.repaint_ctx().request_repaint();
                    self.goto(7, "deleted; gallery empty and the recap staged");
                    return None;
                }
                if let Some(e) = app.clips_lib.failed() {
                    return self.fail(&format!("clips-g: delete failed: {e}"));
                }
                if self.waited(20) {
                    return self.fail(&format!(
                        "clips-g: {} cards left after the delete",
                        app.clips_lib.entries().len()
                    ));
                }
            }
            7 if self.waited(1) => {
                super::shots::save(app, "clips-recap");
                app.clips_lib.clear_recap();
                if let Some(dir) = app.settings.clips.folder() {
                    let _ = std::fs::remove_dir_all(dir);
                }
                tracing::info!(target: "autotest", "AUTOTEST clips-g: listed, favorited, renamed, deleted and recapped");
                return self.pass();
            }
            _ => (),
        }
        None
    }

    /// `clips-s` (v2.0): the settings and the first-run invitation. Opens the gallery with clips
    /// never configured, takes the onboarding shot, presses the panel's own "Ativar clipes",
    /// checks the persisted file, then opens Settings → Clipes (the page shot) and changes the
    /// knobs straight into `settings.json` (the page's own fields).
    pub(super) fn run_clips_s(&mut self, app: &mut App) -> Option<i32> {
        use crate::app::SettingsPage;
        let settings_file = crate::settings::dir().map(|d| d.join("settings.json"));
        match self.step {
            0 => self.connect(app),
            1 => {
                if app.screen == Screen::Main && app.ready && app.hub_up {
                    if app.settings.clips.enabled || app.settings.clips.prompted {
                        return self.fail("clips-s: the settings already had clips configured");
                    }
                    app.center = Center::Clips;
                    app.clips_lib.request_scan();
                    self.goto(2, "gallery opened, clips off and never asked");
                } else if self.waited(30) || app.form.error.is_some() {
                    return self.fail(&format!(
                        "could not log in: {}",
                        app.form.error.clone().unwrap_or_default()
                    ));
                }
            }
            2 => {
                if !app.clips_lib.is_loading() {
                    if app.clips_lib.failed().is_some() {
                        return self.fail("clips-s: the empty folder could not be read");
                    }
                    app.repaint_ctx().request_repaint();
                    self.goto(3, "empty gallery; waiting for the paint");
                } else if self.waited(20) {
                    return self.fail("clips-s: the scan never finished");
                }
            }
            3 if self.waited(1) => {
                super::shots::save(app, "clips-onboarding");
                // The panel's own button: the same call "Ativar clipes" makes.
                app.clips_lib.welcome_action(&mut app.settings.clips, true);
                if !app.settings.clips.enabled || !app.settings.clips.prompted {
                    return self.fail("clips-s: the welcome action did not turn clips on");
                }
                self.goto(4, "onboarding accepted; waiting for the save");
            }
            4 => {
                // `clips_tick` saved it right after the action; the tick that saves can land after
                // this step's first frame, so read the file for a moment instead of once.
                let saved = settings_file
                    .as_ref()
                    .and_then(|p| std::fs::read_to_string(p).ok())
                    .and_then(|t| serde_json::from_str::<crate::settings::Settings>(&t).ok());
                if let Some(s) = &saved {
                    if s.clips.enabled && s.clips.prompted {
                        app.repaint_ctx().request_repaint();
                        self.goto(5, "clips on and written to settings.json");
                        return None;
                    }
                }
                if self.waited(10) {
                    return match saved {
                        Some(_) => self.fail("clips-s: settings.json still says clips are off"),
                        None => self.fail("clips-s: settings.json was never written"),
                    };
                }
            }
            5 if self.waited(1) => {
                super::shots::save(app, "clips-empty-on");
                app.open_settings_at(SettingsPage::Clips);
                self.goto(6, "Settings → Clipes opened");
            }
            6 => {
                if app.settings_ui.page != SettingsPage::Clips {
                    return self.fail("clips-s: the settings did not open on Clipes");
                }
                // "Salvar sozinho os destaques" on: the "Risadas" / "Gritos" rows appear, and the
                // screenshot below has to show them. Scrolled to that section, not to the end.
                app.settings.clips.autoclip = true;
                app.settings_ui.scroll_by = Some(-495.0);
                app.repaint_ctx().request_repaint();
                self.goto(7, "the automatic section is on; waiting for the paint");
            }
            7 if self.waited(1) => {
                super::shots::save(app, "settings-clipes");
                // The page's knobs, as the UI writes them, then through the real save path.
                app.settings.clips.resolution = crate::settings::ClipResolution::P720;
                app.settings.clips.fps = 60;
                app.settings.clips.bitrate_pct = 90;
                app.settings.clips.hotkey_vk = 0x7A; // F11
                app.settings.clips.hotkey_name = "F11".into();
                app.settings.clips.auto_delete = crate::settings::AutoDeleteSettings {
                    enabled: true,
                    days: 7,
                    auto_only: true,
                };
                app.settings.clips.auto_shout = false;
                app.save_settings();
                self.goto(
                    8,
                    "quality, keybind, auto-delete and the detector knobs set; checking the file",
                );
            }
            8 => {
                let saved = settings_file
                    .as_ref()
                    .and_then(|p| std::fs::read_to_string(p).ok())
                    .and_then(|t| serde_json::from_str::<crate::settings::Settings>(&t).ok());
                match saved {
                    Some(s)
                        if s.clips.resolution == crate::settings::ClipResolution::P720
                            && s.clips.fps == 60
                            && s.clips.bitrate_pct == 90
                            && s.clips.hotkey_label() == "Alt+F11"
                            && s.clips.auto_delete.enabled
                            && s.clips.auto_delete.days == 7
                            && s.clips.auto_delete.auto_only
                            && s.clips.autoclip
                            && s.clips.auto_laugh
                            && !s.clips.auto_shout => {}
                    Some(s) => {
                        return self.fail(&format!(
                            "clips-s: settings.json has resolution {:?}, {} fps, {}%, key {}, auto-delete {:?}, autoclip {} (laugh {}, shout {})",
                            s.clips.resolution,
                            s.clips.fps,
                            s.clips.bitrate_pct,
                            s.clips.hotkey_label(),
                            s.clips.auto_delete,
                            s.clips.autoclip,
                            s.clips.auto_laugh,
                            s.clips.auto_shout
                        ));
                    }
                    None => {
                        if self.waited(10) {
                            return self.fail("clips-s: settings.json was never written");
                        }
                        return None;
                    }
                }
                app.settings_ui.open = false;
                app.center = Center::Clips;
                self.goto(9, "settings page closed; the gallery is back");
            }
            9 => {
                // The feature is off: the gallery's first screen is the configured empty state.
                if app.settings.clips.enabled {
                    app.settings.clips.enabled = false;
                    app.save_settings();
                    app.repaint_ctx().request_repaint();
                    self.goto(10, "clips turned off; the gallery stays");
                }
            }
            10 if self.waited(1) => {
                if app.clips.is_recording() {
                    return self
                        .fail("clips-s: the capture kept running after clips were turned off");
                }
                tracing::info!(target: "autotest", "AUTOTEST clips-s: onboarding, settings page, the saved knobs and the detector section checked");
                return self.pass();
            }
            _ => (),
        }
        None
    }

    /// `clips-w` (v2.0): "O que há de novo" once after a version change. The settings start with
    /// the previous version seen (`main.rs`), so the screen opens at startup with the Clipes hero
    /// and cards; "Começar" closes it and stamps `last_seen_version`, then "Sobre > Ver novidades"
    /// reopens the same screen.
    pub(super) fn run_clips_w(&mut self, app: &mut App) -> Option<i32> {
        let settings_file = crate::settings::dir().map(|d| d.join("settings.json"));
        let version = env!("CARGO_PKG_VERSION");
        match self.step {
            0 => self.connect(app),
            1 => {
                if app.screen == Screen::Main && app.ready && app.hub_up {
                    if !app.whats_new_open() {
                        return self
                            .fail("clips-w: the screen did not open after the version change");
                    }
                    let release = app.whats_new.release();
                    if release.hero.title.is_empty() || release.cards.len() < 4 {
                        return self.fail(&format!(
                            "clips-w: the release has {} cards and hero {:?}",
                            release.cards.len(),
                            release.hero.title
                        ));
                    }
                    if !app.whats_new_has_clips_card() {
                        return self.fail("clips-w: no card names the clips");
                    }
                    self.goto(
                        2,
                        "logged in, the screen opened once after the version change",
                    );
                } else if self.waited(30) || app.form.error.is_some() {
                    return self.fail(&format!(
                        "could not log in: {}",
                        app.form.error.clone().unwrap_or_default()
                    ));
                }
            }
            2 if self.waited(1) => {
                super::shots::save(app, "whats-new");
                app.close_whats_new(); // the same action as "Começar"
                if app.whats_new_open() {
                    return self.fail("clips-w: the screen stayed open after Começar");
                }
                self.goto(3, "Começar closed the screen; checking the stamped version");
            }
            3 => {
                let stamped = settings_file
                    .as_ref()
                    .and_then(|p| std::fs::read_to_string(p).ok())
                    .and_then(|t| serde_json::from_str::<crate::settings::Settings>(&t).ok())
                    .and_then(|s| s.last_seen_version);
                match stamped {
                    Some(v) if v == version => {
                        app.open_settings_at(crate::app::SettingsPage::About);
                        self.goto(4, "last_seen_version stamped; Sobre open");
                    }
                    Some(v) => {
                        return self.fail(&format!(
                            "clips-w: settings.json has last_seen_version {v:?}, expected {version:?}"
                        ));
                    }
                    None => {
                        if self.waited(10) {
                            return self.fail("clips-w: last_seen_version was never written");
                        }
                    }
                }
            }
            4 if self.waited(1) => {
                super::shots::save(app, "settings-sobre");
                app.open_whats_new(true); // the "Ver novidades" button
                if !app.whats_new_open() {
                    return self.fail("clips-w: Ver novidades did not reopen the screen");
                }
                self.goto(5, "Ver novidades reopened the screen");
            }
            5 if self.waited(1) => {
                super::shots::save(app, "whats-new-reopen");
                app.close_whats_new();
                app.settings_ui.open = false;
                if app.whats_new_open() {
                    return self.fail("clips-w: the reopened screen did not close");
                }
                tracing::info!(target: "autotest", "AUTOTEST clips-w: the screen opened once, stamped the version, closed and reopened");
                return self.pass();
            }
            _ => (),
        }
        None
    }

    /// `clips-p` (v2.0): the player and the editor on a clip the app recorded itself. Records the
    /// primary monitor, saves 8 s, opens the file through the gallery's entry point, waits for the
    /// decoder to deliver frames, saves a trim + crop + title into the metadata box, then exports
    /// [1 s, 6 s) as 9:16 and checks the copy's duration, size and tracks.
    pub(super) fn run_clips_p(&mut self, app: &mut App) -> Option<i32> {
        match self.step {
            0 => self.connect(app),
            1 => {
                if app.screen == Screen::Main && app.ready && app.hub_up {
                    let Some(cfg) = app.settings.clips.to_service() else {
                        return self.fail("clips-p: no folder in the settings");
                    };
                    let Some(monitors) =
                        vox_capture::list_monitors().ok().filter(|m| !m.is_empty())
                    else {
                        return self.fail("clips-p: no monitor to record");
                    };
                    let index = monitors.iter().position(|m| m.primary).unwrap_or(0);
                    app.backend.send(Cmd::ClipStart {
                        cfg,
                        target: ClipTarget {
                            video: VideoTarget::Monitor(index),
                            app: "Autoteste".into(),
                            pid: 0,
                        },
                    });
                    self.goto(2, "start requested");
                } else if self.waited(30) || app.form.error.is_some() {
                    return self.fail(&format!(
                        "could not log in: {}",
                        app.form.error.clone().unwrap_or_default()
                    ));
                }
            }
            2 => {
                if app.clips.is_recording() {
                    tracing::info!(target: "autotest", "AUTOTEST clips-p: recording; filling the buffer");
                    self.goto(3, "recording");
                } else if let Some(e) = app.clips.last_error() {
                    return self.fail(&format!("the capture did not start: {e}"));
                } else if self.waited(20) {
                    return self.fail("the capture did not start in 20 s");
                }
            }
            3 if self.waited(8) => {
                app.backend.send(Cmd::ClipSave {
                    method: ClipMethod::Manual,
                    title: Some("autoteste-p".into()),
                });
                self.goto(4, "save requested");
            }
            4 => {
                if let Some(clip) = app.clips.last_saved() {
                    let size = std::fs::metadata(&clip.path).map(|m| m.len()).unwrap_or(0);
                    if size < 10_000 {
                        return self.fail(&format!("the clip is {size} bytes"));
                    }
                    let Some(dir) = app.settings.clips.folder() else {
                        return self.fail("clips-p: the folder vanished");
                    };
                    self.clipsrun.clip = Some(clip.path.clone());
                    self.clipsrun.dst = Some(dir.join("exportado.mp4"));
                    tracing::info!(target: "autotest", "AUTOTEST clips-p: saved {} ({size} bytes); opening", clip.path.display());
                    app.backend.send(Cmd::ClipStop);
                    app.center = Center::Clips;
                    let path = clip.path.clone();
                    let tx = app.backend.tx.clone();
                    app.clips_player.request_open(path, &tx);
                    self.goto(5, "clip saved; player opening");
                } else if let Some(e) = app.clips.last_error() {
                    return self.fail(&format!("the save failed: {e}"));
                } else if self.waited(25) {
                    return self.fail("no clip was saved in 25 s");
                }
            }
            5 => {
                let Some(clip) = self.clipsrun.clip.clone() else {
                    return self.fail("clips-p: lost the saved clip");
                };
                if app.clips_player.frames() >= 5 {
                    let Some(meta) = mp4::read_meta(&clip) else {
                        return self.fail("clips-p: the file lost its metadata box");
                    };
                    let end = meta.duration_ms.saturating_sub(500).max(1_500);
                    let edit = ClipEdit {
                        start_ms: 1_000,
                        end_ms: end,
                        crop: ClipCrop::Portrait,
                        app_audio: true,
                        voice_audio: false,
                        mic_audio: true,
                    };
                    tracing::info!(target: "autotest", "AUTOTEST clips-p: {} frames decoded; trimming to {end} ms", app.clips_player.frames());
                    app.backend.send(Cmd::ClipWrite {
                        path: clip,
                        title: Some("Autoteste P".into()),
                        edit,
                    });
                    self.goto(6, "playing; edit sent");
                } else if app.clips_player.last_error().is_some() {
                    return self.fail(&format!(
                        "clips-p: the player failed: {}",
                        app.clips_player.last_error().unwrap_or_default()
                    ));
                } else if self.waited(30) {
                    return self.fail("clips-p: the player decoded no frame in 30 s");
                }
            }
            6 => {
                let Some(clip) = self.clipsrun.clip.clone() else {
                    return self.fail("clips-p: lost the saved clip");
                };
                let written = mp4::read_meta(&clip).is_some_and(|m| {
                    m.title.as_deref() == Some("Autoteste P")
                        && m.edit.start_ms == 1_000
                        && m.edit.crop == ClipCrop::Portrait
                });
                let applied = app
                    .clips_player
                    .trim_ms()
                    .is_some_and(|(start, _)| start == 1_000);
                if written && applied && app.clips_player.position_ms().is_some_and(|p| p >= 1_800)
                {
                    let Some(dst) = self.clipsrun.dst.clone() else {
                        return self.fail("clips-p: lost the export destination");
                    };
                    tracing::info!(target: "autotest", "AUTOTEST clips-p: edit saved; exporting to {}", dst.display());
                    app.backend.send(Cmd::ClipExport {
                        path: clip,
                        dst,
                        start_ms: 1_000,
                        end_ms: 6_000,
                        crop: ClipCrop::Portrait,
                        mic: true,
                        voice: false,
                        app: false,
                    });
                    self.goto(7, "edit saved; export requested");
                } else if self.waited(25) {
                    let now = mp4::read_meta(&clip);
                    return self.fail(&format!(
                        "clips-p: the edit never landed (box {now:?}, pos {:?})",
                        app.clips_player.position_ms()
                    ));
                }
            }
            7 => {
                let (Some(clip), Some(dst)) =
                    (self.clipsrun.clip.clone(), self.clipsrun.dst.clone())
                else {
                    return self.fail("clips-p: lost the paths");
                };
                if app.clips_player.exports() > 0 {
                    let Some(src) = mp4::read_meta(&clip) else {
                        return self.fail("clips-p: the source lost its metadata box");
                    };
                    let Some(meta) = mp4::read_meta(&dst) else {
                        return self.fail("clips-p: the export has no metadata box");
                    };
                    let Some(info) = vox_capture::clips::MediaInfo::open(&dst, meta.fps) else {
                        return self.fail("clips-p: the export cannot be read back");
                    };
                    let (ew, eh) = vox_capture::clips::media::crop_size(
                        src.width,
                        src.height,
                        ClipCrop::Portrait,
                    );
                    let bytes = std::fs::metadata(&dst).map(|m| m.len()).unwrap_or(0);
                    tracing::info!(
                        target: "autotest",
                        "AUTOTEST clips-p: exported {}x{} {} ms ({} bytes, {} tracks)",
                        meta.width, meta.height, info.duration_ms, bytes, info.audio_tracks
                    );
                    if (meta.width, meta.height) != (ew, eh) {
                        return self.fail(&format!(
                            "clips-p: the export is {}x{}, expected {ew}x{eh}",
                            meta.width, meta.height
                        ));
                    }
                    if (info.duration_ms as i64 - 5_000).abs() > 200 {
                        return self.fail(&format!(
                            "clips-p: the export is {} ms long",
                            info.duration_ms
                        ));
                    }
                    if !meta.edit.mic_audio || meta.edit.voice_audio || meta.edit.app_audio {
                        return self.fail("clips-p: the export lost the audio tracks");
                    }
                    if bytes < 10_000 {
                        return self.fail(&format!("clips-p: the export is {bytes} bytes"));
                    }
                    self.goto(8, "exported; taking the player shot");
                }
                if app.clips_player.last_error().is_some() || self.waited(45) {
                    return self.fail(&format!(
                        "clips-p: the export failed: {}",
                        app.clips_player.last_error().unwrap_or("no answer in 45 s")
                    ));
                }
            }
            8 if self.waited(1) => {
                // The player is open with the exported notice; give it one painted frame before
                // the capture (the shot used to race the last repaint and showed the gallery).
                super::shots::save(app, "clips-player");
                app.clips_player.close();
                tracing::info!(target: "autotest", "AUTOTEST clips-p: played, edited and exported");
                return self.pass();
            }
            _ => (),
        }
        None
    }

    /// `clips-b` (v2.0): sharing. Records a clip, has Bia open a DM with a first line, shares the
    /// clip there through the sheet's command (sealed, since the owner turns encryption on after
    /// setting its personal password), checks the stored attachment in the DM's message, has Bia
    /// download it and Caio (a third person) refused with a `404`, then opens it from the message
    /// like the card's click and waits for the player to decode frames.
    pub(super) fn run_clips_b(&mut self, app: &mut App) -> Option<i32> {
        match self.step {
            0 => self.connect(app),
            1 => {
                if !self.logged_in(app) {
                    if self.waited(30) || app.form.error.is_some() {
                        return self.fail(&format!(
                            "could not log in: {}",
                            app.form.error.clone().unwrap_or_default()
                        ));
                    }
                    return None;
                }
                // The hub's owner only gets its powers (and may turn encryption on) after a
                // personal password; "Agora nao" would leave the session a plain member.
                if app.roles.supported && app.roles.account.is_some_and(|a| a.must_set_password) {
                    app.roles.prompt_later = true;
                    app.set_personal_password(None, Some("autoteste-clips-12".into()));
                    self.goto(10, "setting the owner's personal password");
                    return None;
                }
                self.begin_clip_b(app);
            }
            10 => {
                if let Some((false, e)) = &app.roles.pw_msg {
                    return self.fail(&format!("setting the personal password failed: {e}"));
                }
                if app
                    .roles
                    .account
                    .is_some_and(|a| a.has_password && !a.must_set_password)
                {
                    // The same call the encryption settings' button makes.
                    app.backend.send(Cmd::E2ee(crate::backend::E2eeCmd::Enable));
                    self.goto(11, "turning encryption on");
                } else if self.waited(20) {
                    return self.fail("the personal password was not confirmed in 20 s");
                }
            }
            11 => {
                if app.e2ee.enabled {
                    self.begin_clip_b(app);
                } else if self.waited(30) {
                    return self.fail("encryption did not turn on in 30 s");
                }
            }
            2 => {
                if app.clips.is_recording() {
                    self.goto(3, "recording");
                } else if let Some(e) = app.clips.last_error() {
                    return self.fail(&format!("the capture did not start: {e}"));
                } else if self.waited(20) {
                    return self.fail("the capture did not start in 20 s");
                }
            }
            3 if self.waited(5) => {
                app.backend.send(Cmd::ClipSave {
                    method: ClipMethod::Manual,
                    title: Some("Autoteste B".into()),
                });
                self.goto(4, "save requested");
            }
            4 => {
                if let Some(clip) = app.clips.last_saved() {
                    self.clipsrun.share_clip = Some(clip.path.clone());
                    app.backend.send(Cmd::ClipStop);
                    app.center = Center::Chat;
                    self.goto(5, "clip saved; stopping");
                } else if let Some(e) = app.clips.last_error() {
                    return self.fail(&format!("the save failed: {e}"));
                } else if self.waited(25) {
                    return self.fail("no clip was saved in 25 s");
                }
            }
            5 => {
                let dm = app
                    .dms
                    .convs
                    .iter()
                    .find(|c| c.peer.username == "Bia")
                    .map(|c| (c.id, c.peer.id));
                // Bia's first line must have arrived: the backend learns the DM's other side from
                // it (the seal needs that peer), and the DM appears in the list. The lines only
                // load when the conversation is opened, so open it (like clicking its row).
                if !app.clips.is_recording() && dm.is_some() && app.e2ee.enabled {
                    let Some((dm, peer)) = dm else { unreachable!() };
                    if !app.dms.logs.get(&dm).is_some_and(|l| !l.msgs.is_empty()) {
                        if !self.clipsrun.opened {
                            self.clipsrun.opened = true;
                            app.select_dm(dm);
                        } else if self.waited(20) {
                            return self.fail("clips-b: Bia's DM never loaded");
                        }
                        return None;
                    }
                    // A sealed DM needs Bia's public key here: `E2eeCmd::Sync` learns it from the
                    // hub (the button in the encryption settings does the same).
                    if !app.e2ee.peers.contains(&peer) {
                        if !self.clipsrun.synced {
                            self.clipsrun.synced = true;
                            app.backend.send(Cmd::E2ee(crate::backend::E2eeCmd::Sync));
                        } else if self.waited(25) {
                            return self.fail("clips-b: Bia's public key never reached Ana");
                        }
                        return None;
                    }
                    let Some(path) = self.clipsrun.share_clip.clone() else {
                        return self.fail("clips-b: lost the recorded clip");
                    };
                    app.dms.selected = Some(dm);
                    self.clipsrun.share_dm = Some(dm);
                    app.last_clip_share = None;
                    let token = crate::clips_ui::next_share_token();
                    tracing::info!(target: "autotest", "AUTOTEST clips-b: sharing {} in DM {}", path.display(), dm.0);
                    app.backend
                        .send(Cmd::ClipShare(crate::clips_share::ShareCmd::Upload {
                            token,
                            target: crate::chat_images::Target::Dm(dm),
                            caption: "olha o clipe".into(),
                            path,
                            cancel: Arc::new(AtomicBool::new(false)),
                        }));
                    self.goto(6, "clip shared; waiting for the answer");
                } else if let Some(e) = self
                    .clipsrun
                    .dm_error
                    .lock()
                    .unwrap_or_else(|x| x.into_inner())
                    .clone()
                {
                    return self.fail(&format!("Bia could not write: {e}"));
                } else if self.waited(40) {
                    return self.fail(&format!(
                        "clips-b: recording={} dm={:?} e2ee={} after 40 s",
                        app.clips.is_recording(),
                        dm,
                        app.e2ee.enabled
                    ));
                }
            }
            6 => match app.last_clip_share.clone() {
                Some(Ok(id)) => {
                    // The gallery's "Postado" pill reads the local box; the send marks it.
                    if let Some(path) = self.clipsrun.share_clip.clone() {
                        let posted = std::fs::read(&path)
                            .ok()
                            .and_then(|d| vox_capture::clips::mp4::read_meta_bytes(&d))
                            .is_some_and(|m| m.posted);
                        if !posted {
                            return self.fail("clips-b: the local clip was not marked as posted");
                        }
                    }
                    self.clipsrun.share_att = None;
                    app.repaint_ctx().request_repaint();
                    self.goto(7, "clip sent");
                    let _ = id;
                }
                Some(Err(e)) => return self.fail(&format!("clips-b: the share failed: {e}")),
                None => {
                    if self.waited(90) {
                        return self.fail("clips-b: no answer to the share in 90 s");
                    }
                }
            },
            7 => {
                let Some(dm) = self.clipsrun.share_dm else {
                    return self.fail("clips-b: lost the DM");
                };
                let att = app.dms.logs.get(&dm).and_then(|l| {
                    l.msgs
                        .iter()
                        .flat_map(|m| m.attachments.iter())
                        .find(|a| a.is_clip())
                        .cloned()
                });
                match att {
                    Some(att) => {
                        if !att.sealed {
                            return self.fail("clips-b: the clip went up in the clear");
                        }
                        if att.duration_ms < 2_000 {
                            return self.fail(&format!(
                                "clips-b: the card would show {} ms",
                                att.duration_ms
                            ));
                        }
                        tracing::info!(
                            target: "autotest",
                            "AUTOTEST clips-b: message carries clip {} ({} ms, {} bytes, sealed {})",
                            att.id.0, att.duration_ms, att.size, att.sealed
                        );
                        self.clipsrun.share_att = Some(att);
                        self.goto(70, "the card is on screen");
                    }
                    None => {
                        if self.waited(20) {
                            return self.fail("clips-b: the DM message never brought the clip");
                        }
                    }
                }
            }
            70 if self.waited(1) => {
                // The message arrived on the previous frame: capture the card the way it reads.
                super::shots::save(app, "clips-share");
                let Some(att) = self.clipsrun.share_att.clone() else {
                    return self.fail("clips-b: lost the attachment");
                };
                let server = self.args.server.clone();
                let password = self.args.password.clone();
                let out = self.clipsrun.peer.clone();
                std::thread::spawn(move || {
                    let r = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build();
                    let r = match r {
                        Ok(rt) => {
                            rt.block_on(async move { peer_round(&server, &password, att.id).await })
                        }
                        Err(e) => Err(anyhow::anyhow!("runtime: {e}")),
                    };
                    *out.lock().unwrap_or_else(|x| x.into_inner()) =
                        Some(r.map_err(|e| format!("{e:#}")));
                });
                self.goto(8, "card checked; Bia and Caio asking");
            }
            8 => {
                let Some(att) = self.clipsrun.share_att.clone() else {
                    return self.fail("clips-b: lost the attachment");
                };
                let peer = self
                    .clipsrun
                    .peer
                    .lock()
                    .unwrap_or_else(|x| x.into_inner())
                    .clone();
                match peer {
                    Some(Ok((bytes, status))) => {
                        if bytes != att.size {
                            return self.fail(&format!(
                                "clips-b: Bia got {bytes} bytes, the message says {}",
                                att.size
                            ));
                        }
                        if status != 404 {
                            return self
                                .fail(&format!("clips-b: Caio got HTTP {status}, expected 404"));
                        }
                        tracing::info!(target: "autotest", "AUTOTEST clips-b: Bia has {bytes} bytes; Caio got 404; opening");
                        app.open_clip_attachment(att);
                        self.goto(9, "downloading for the player");
                    }
                    Some(Err(e)) => {
                        return self.fail(&format!("clips-b: the peer check failed: {e}"))
                    }
                    None => {
                        if self.waited(45) {
                            return self.fail("clips-b: the peer check never answered");
                        }
                    }
                }
            }
            9 => {
                if app.clips_player.frames() >= 5 {
                    super::shots::save(app, "clips-share-player");
                    tracing::info!(target: "autotest", "AUTOTEST clips-b: the received clip decoded {} frames", app.clips_player.frames());
                    app.clips_player.close();
                    if let Some(dir) = crate::settings::dir() {
                        let _ = std::fs::remove_dir_all(dir.join("clips"));
                        let _ = std::fs::remove_dir_all(dir.join("clips-recebidos"));
                    }
                    return self.pass();
                }
                if let Some(e) = app.clips_player.last_error() {
                    return self.fail(&format!(
                        "clips-b: the player failed on the received clip: {e}"
                    ));
                }
                if self.waited(60) {
                    return self.fail("clips-b: the received clip decoded no frame in 60 s");
                }
            }
            _ => {}
        }
        None
    }

    /// `clips-b`: start the rolling capture of the primary monitor and Bia's side of the DM (off
    /// the UI thread; her key goes to the hub before the first line).
    fn begin_clip_b(&mut self, app: &mut App) {
        let Some(cfg) = app.settings.clips.to_service() else {
            let _ = self.fail("clips-b: no folder in the settings");
            return;
        };
        let Some(monitors) = vox_capture::list_monitors().ok().filter(|m| !m.is_empty()) else {
            let _ = self.fail("clips-b: no monitor to record");
            return;
        };
        let index = monitors.iter().position(|m| m.primary).unwrap_or(0);
        // Bia, off the UI thread: her encryption key, a DM with Ana and a first line.
        if let Some(ana) = app.my_id() {
            let server = self.args.server.clone();
            let password = self.args.password.clone();
            let keys = crate::settings::dir().map(|d| d.join("bia-keys.json"));
            let err = self.clipsrun.dm_error.clone();
            std::thread::spawn(move || {
                let out = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                let out = match out {
                    Ok(rt) => {
                        rt.block_on(async move { bia_says_hi(&server, &password, keys, ana).await })
                    }
                    Err(e) => Err(anyhow::anyhow!("runtime: {e}")),
                };
                if let Err(e) = out {
                    *err.lock().unwrap_or_else(|x| x.into_inner()) = Some(format!("{e:#}"));
                }
            });
        }
        app.backend.send(Cmd::ClipStart {
            cfg,
            target: ClipTarget {
                video: VideoTarget::Monitor(index),
                app: "Autoteste".into(),
                pid: 0,
            },
        });
        self.goto(2, "recording; Bia is writing");
    }
}

/// Bia's side of `clips-b`, off the UI thread: publish her encryption key (the DM's seal needs a
/// peer to seal to), a DM with Ana and a first line.
async fn bia_says_hi(
    server: &str,
    password: &str,
    keys: Option<PathBuf>,
    ana: UserId,
) -> anyhow::Result<DmId> {
    let bia = HubClient::new(server)?;
    let me = bia.login("Bia", password).await?.user;
    let e2ee = crate::e2ee::E2ee::load(keys);
    e2ee.begin_session("clips-b", me.id);
    crate::e2ee::sync(&bia, &e2ee).await;
    let dm = bia.open_dm(ana).await?;
    bia.send_dm(dm.id, "oi! manda o clipe").await?;
    Ok(dm.id)
}

/// Bia must be able to download the clip (the DM's other side); Caio, a third person, must be
/// refused. The 404 is the hub's own ("not mine to see").
async fn peer_round(
    server: &str,
    password: &str,
    id: vox_proto::AttachmentId,
) -> anyhow::Result<(u64, u16)> {
    let bia = HubClient::new(server)?;
    bia.login("Bia", password).await?;
    let bytes = bia.attachment_file(id, false).await?.len() as u64;
    let caio = HubClient::new(server)?;
    caio.login("Caio", password).await?;
    let status = match caio.attachment_file(id, false).await {
        Ok(_) => 0,
        Err(e) => e.downcast_ref::<HttpStatusError>().map_or(1, |s| s.status),
    };
    Ok((bytes, status))
}

/// A real MP4 with one keyframe and the metadata box the gallery reads.
fn write_test_clip(dir: &Path) -> PathBuf {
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
    // An automatic clip: the card must badge it "AUTO" and the metadata carries the laugh.
    let mut meta = ClipMeta::new("Autoteste".into(), 1920, 1080, 30, 4_000, ClipMethod::Auto);
    meta.signals.push(ClipSignal {
        at_ms: 1_200,
        kind: SignalKind::Laughter,
    });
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
    .expect("the test clip must mux");
    let path = dir.join("galeria.mp4");
    std::fs::write(&path, bytes).expect("the test clip must be written");
    // The recorder leaves the card's picture beside the clip (`<stem>.jpg`). A synthetic clip
    // without one shows the fallback box, which is not what the gallery looks like in use.
    let (w, h) = (640u32, 360u32);
    let mut y = vec![0u8; (w * h) as usize];
    for row in 0..h as usize {
        for col in 0..w as usize {
            let t = (row as f32 / h as f32 + col as f32 / w as f32) / 2.0;
            y[row * w as usize + col] = (40.0 + t * 170.0) as u8;
        }
    }
    let uv = vec![128u8; (w * h / 2) as usize];
    let frame = vox_capture::Nv12Frame {
        width: w,
        height: h,
        timestamp_us: 0,
        y: &y,
        y_stride: w,
        uv: &uv,
        uv_stride: w,
    };
    let thumb = vox_capture::clips::thumb::jpeg(&frame, vox_capture::clips::thumb::THUMB_MAX_SIDE);
    std::fs::write(path.with_extension("jpg"), thumb).expect("the test thumbnail must be written");
    path
}

/// The exact shape of a CS2 Game State Integration update: the local endpoint reads it as JSON
/// and the parser turns the kill counter into a game event. A raw socket keeps the test free of
/// an HTTP client dependency and closer to what the game sends.
fn post_cs2_kill(port: u16) -> Result<(), String> {
    use std::io::{Read, Write};
    let body = serde_json::json!({
        "provider": { "name": "Counter-Strike: Global Offensive", "appid": 730 },
        "map": {
            "mode": "competitive", "name": "de_mirage", "phase": "live", "round": 1,
            "team_ct": { "score": 0 }, "team_t": { "score": 0 }
        },
        "round": { "phase": "live", "bomb": "carried", "win_team": "" },
        "player": {
            "steamid": "76561198000000000", "name": "Autoteste", "team": "CT",
            "match_stats": { "kills": 1, "assists": 0, "deaths": 0, "mvps": 0, "score": 0 }
        },
        "bomb": { "state": "carried" }
    })
    .to_string();
    let head = format!(
        "POST /cs2 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let mut stream =
        std::net::TcpStream::connect(("127.0.0.1", port)).map_err(|e| format!("connect: {e}"))?;
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(2)))
        .map_err(|e| format!("timeout: {e}"))?;
    stream
        .write_all(head.as_bytes())
        .map_err(|e| format!("head: {e}"))?;
    stream
        .write_all(body.as_bytes())
        .map_err(|e| format!("body: {e}"))?;
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    if !response.starts_with("HTTP/1.1 200") {
        return Err(format!(
            "status: {}",
            response.lines().next().unwrap_or("no response")
        ));
    }
    Ok(())
}

/// A kill record as the Arena Breakout log writes it: every letter carries the log's XOR 0x43
/// (digits and punctuation stay as they are). Appending is what the game does while a raid runs,
/// and the watcher reads it the same way.
fn append_arena_kill(path: &Path) -> Result<(), String> {
    use std::io::Write;
    let line = "[2026.12.14-21.33.04:512][  1]LogSG: [debugreplay] InsertPlayerKillInfo 12345\r\n";
    let encoded: Vec<u8> = line
        .bytes()
        .map(|b| if b.is_ascii_alphabetic() { b ^ 0x43 } else { b })
        .collect();
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("open {}: {e}", path.display()))?;
    file.write_all(&encoded)
        .map_err(|e| format!("write {}: {e}", path.display()))?;
    file.flush().map_err(|e| format!("flush: {e}"))?;
    Ok(())
}
