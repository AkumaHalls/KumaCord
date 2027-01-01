//! AkumaLabs desktop app (egui + glow). Logic lives in vox-client-core; this crate is the window.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod alerts;
mod app;
mod avatars;
mod autotest;
mod backend;
mod badges;
mod emoji;
mod brand;
mod call;
mod camera_cfg;
mod conn_info;
mod chat_images;
mod clipboard;
mod clips;
mod clips_player;
mod clips_share;
mod clips_ui;
mod context_menu;
mod e2ee;
mod filedlg;
mod foreign_exc;
mod forms;
mod game_icons;
mod game_integrations;
mod games;
mod host;
mod hotkey;
mod keybinds;
mod layout;
mod launcher;
mod links;
mod meter;
mod migrate;
mod platform;
mod previews;
mod profile;
mod repaint_watch;
mod roles;
mod servers;
mod settings;
mod soundboard;
mod soundtrim;
mod sources;
mod stream_cards;
mod theme;
mod tray;
mod ui_kit;
mod update;
mod whats_new;
#[cfg(target_os = "macos")]
mod video_gl;
mod voice_fx;

use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, Ordering};

use eframe::egui;

use crate::autotest::{Auto, AutoArgs, Role};
use crate::backend::{Backend, Repaint};
use crate::settings::Settings;

/// Process exit code (set by `--autotest`).
pub static EXIT_CODE: AtomicI32 = AtomicI32::new(0);

#[derive(Default)]
struct Args {
    autotest: Option<String>,
    server: String,
    name: String,
    password: String,
    hwnd: Option<isize>,
    switch_hwnd: Option<isize>,
    hold: Option<u64>,
    run_id: String,
    show: Option<String>,
    ptt_vk: Option<u32>,
    input_device: Option<String>,
    output_device: Option<String>,
    log_dir: Option<PathBuf>,
    popout: bool,
    watch_secs: Option<u64>,
    preview: bool,
    pv_mode: Option<String>,
    mode: Option<String>,
    audio_pid: Option<u32>,
    switch_pid: Option<u32>,
    audio_high: bool,
    kinds: bool,
    settings_dir: Option<PathBuf>,
}

fn parse_args() -> Args {
    let mut a = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--autotest" => a.autotest = it.next(),
            "--server" => a.server = it.next().unwrap_or_default(),
            "--name" => a.name = it.next().unwrap_or_default(),
            "--password" => a.password = it.next().unwrap_or_default(),
            "--hwnd" => a.hwnd = it.next().and_then(|v| v.parse().ok()),
            "--switch-hwnd" => a.switch_hwnd = it.next().and_then(|v| v.parse().ok()),
            "--hold" => a.hold = it.next().and_then(|v| v.parse().ok()),
            "--run-id" => a.run_id = it.next().unwrap_or_default(),
            "--show" => a.show = it.next(),
            "--input-device" => a.input_device = it.next(),
            "--output-device" => a.output_device = it.next(),
            "--ptt-vk" => a.ptt_vk = it.next().and_then(|v| v.parse().ok()),
            "--log-dir" => a.log_dir = it.next().map(PathBuf::from),
            "--popout" => a.popout = true,
            "--preview" => a.preview = true,
            "--pv-mode" => a.pv_mode = it.next(),
            "--mode" => a.mode = it.next(),
            "--audio-pid" => a.audio_pid = it.next().and_then(|v| v.parse().ok()),
            "--switch-pid" => a.switch_pid = it.next().and_then(|v| v.parse().ok()),
            "--audio-high" => a.audio_high = true,
            "--kinds" => a.kinds = true,
            "--settings-dir" => a.settings_dir = it.next().map(PathBuf::from),
            "--watch-secs" => a.watch_secs = it.next().and_then(|v| v.parse().ok()),
            _ => {}
        }
    }
    a
}

/// v1.9: a single KumaCord per Windows session. A second launch brings the open window forward
/// and leaves; the autotests (several at once) and `--settings-dir` runs skip the gate.
#[cfg(windows)]
fn focus_running_instance() -> bool {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE};

    let name: Vec<u16> = "Local\\AkumaLabs.KumaCord\0".encode_utf16().collect();
    // The handle is never closed: it lives as long as the process, and Windows releases it at
    // exit — exactly when the next launch may take it.
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    if handle.is_null() {
        // No mutex at all: never block the user because of this.
        return false;
    }
    if unsafe { GetLastError() } != ERROR_ALREADY_EXISTS {
        return false;
    }
    let title: Vec<u16> = format!("{}\0", brand::APP_NAME).encode_utf16().collect();
    let hwnd = unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) };
    if !hwnd.is_null() {
        unsafe {
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            SetForegroundWindow(hwnd);
        }
    }
    true
}

#[cfg(not(windows))]
fn focus_running_instance() -> bool {
    false
}

fn main() {
    // The hub lives behind https now, and rustls 0.23 has two providers compiled into this
    // process (AWS-LC through LiveKit, ring through the WebSocket/E2EE/hub). Pick ring once,
    // before any thread opens a TLS connection; without this the first HTTPS request panics.
    vox_client_core::install_crypto_provider();
    let args = parse_args();
    if args.autotest.is_none() && args.settings_dir.is_none() && focus_running_instance() {
        return;
    }
    if args.autotest.is_some() {
        // Autotests never take the foreground (`vox_client_core::testmode`). Set before any thread
        // starts, and before anything reads it.
        std::env::set_var(vox_client_core::testmode::ENV, "1");
    }
    // v1.0.1: the first start of AkumaLabs copies what voxhub kept (`migrate.rs`), before anything
    // reads it. Never in an autotest (they must not touch the real profile).
    let migrated = if args.autotest.is_none() { migrate::run_at_startup() } else { None };
    let log = vox_log::init("app", args.log_dir.as_deref(), false);
    if let Some(line) = migrated {
        tracing::info!("{line}");
    }
    // Configurações → Sobre → "Abrir pasta dos registros".
    app::set_log_dir(args.log_dir.clone().unwrap_or_else(|| vox_log::default_log_dir("app")));
    // A exceção nativa que cruza a FFI aborta sem passar pelo panic hook; o handler abaixo é o
    // único lugar onde ela deixa traço (endereço do throw + stack), no diretório de logs.
    foreign_exc::set_log_dir(args.log_dir.clone().unwrap_or_else(|| vox_log::default_log_dir("app")));
    foreign_exc::install();

    // winit allows one event loop per process and egui owns it, so the Go Live viewer uses a
    // plain Win32 window instead.
    vox_client_core::golive::Viewer::prefer_native_window();

    let auto = args.autotest.as_deref().map(|r| {
        let role = match r {
            "a" | "A" => Role::A,
            "b" | "B" => Role::B,
            "voice" => Role::Voice,
            "mictest" => Role::MicTest,
            "cam-a" => Role::CamA,
            "cam-b" => Role::CamB,
            "multi-a" => Role::MultiA,
            "multi-b" => Role::MultiB,
            "audio-a" => Role::AudioA,
            "audio-b" => Role::AudioB,
            "audio-c" => Role::AudioC,
            "mod-a" => Role::ModA,
            "mod-b" => Role::ModB,
            "modx-a" => Role::ModxA,
            "modx-b" => Role::ModxB,
            "avatar-a" => Role::AvatarA,
            "avatar-b" => Role::AvatarB,
            "profile-a" => Role::ProfileA,
            "profile-b" => Role::ProfileB,
            "sound-a" => Role::SoundA,
            "sound-b" => Role::SoundB,
            "sound-trim" => Role::SoundTrim,
            "dm-a" => Role::DmA,
            "dm-b" => Role::DmB,
            "menu-a" => Role::MenuA,
            "menu-b" => Role::MenuB,
            "img-a" => Role::ImgA,
            "img-b" => Role::ImgB,
            "notify-a" => Role::NotifyA,
            "notify-b" => Role::NotifyB,
            "notify-c" => Role::NotifyC,
            "chatx-a" => Role::ChatxA,
            "chatx-b" => Role::ChatxB,
            "fix-a" => Role::FixA,
            "fix-b" => Role::FixB,
            "priv-a" => Role::PrivA,
            "priv-b" => Role::PrivB,
            "priv-c" => Role::PrivC,
            "host-a" => Role::HostA,
            "host-b" => Role::HostB,
            "host-c" => Role::HostC,
            "camwin" => Role::CamWin,
            "srvlist" => Role::SrvList,
            "kit" => Role::Kit,
            "shots" => Role::Shots,
            "shots3" => Role::Shots3,
            "nav-a" => Role::NavA,
            "nav-b" => Role::NavB,
            "stage-b" => Role::StageB,
            "shots3b-a" => Role::Shots3bA,
            "shots3b-b" => Role::Shots3bB,
            "shots3b-host" => Role::Shots3bHost,
            "calladex" => Role::Calladex,
            "mac-view" => Role::MacView,
            "clips-a" => Role::ClipsA,
            "clips-g" => Role::ClipsG,
            "clips-p" => Role::ClipsP,
            "clips-s" => Role::ClipsS,
            "clips-e" => Role::ClipsE,
            "clips-ab" => Role::ClipsAb,
            "clips-b" => Role::ClipsB,
            "clips-w" => Role::ClipsW,
            _ => Role::Idle,
        };
        tracing::info!(role = r, own_settings_dir = args.settings_dir.is_some(), "AUTOTEST mode (the real settings are not read or written)");
        Auto::new(
            role,
            AutoArgs {
                server: args.server.clone(),
                name: args.name.clone(),
                password: args.password.clone(),
                hwnd: args.hwnd,
                switch_hwnd: args.switch_hwnd,
                hold_secs: args.hold.unwrap_or(25),
                run_id: args.run_id.clone(),
                show: args.show.clone(),
                popout: args.popout,
                watch_secs: args.watch_secs.unwrap_or(9),
                preview: args.preview,
                pv_mode: args.pv_mode.clone(),
                mode: args.mode.clone(),
                audio_pid: args.audio_pid,
                switch_pid: args.switch_pid,
                audio_high: args.audio_high,
                kinds: args.kinds,
            },
        )
    });
    let persist = auto.is_none();
    if let Some(dir) = args.settings_dir.clone().filter(|_| !persist) {
        // Autotest only: settings (and the saved server list) read from and written to this folder,
        // so a run can restart the app and find them (v0.9.1). The real ones are never touched.
        crate::settings::set_dir(dir);
    }
    let mut settings = if persist || crate::settings::dir_overridden() { Settings::load() } else { Settings::default() };
    // macOS: saved passwords live in the Keychain; drop the ones no settings file mentions.
    #[cfg(target_os = "macos")]
    if persist || crate::settings::dir_overridden() {
        crate::settings::keychain_gc();
    }
    if !persist {
        // Autotest: alert sounds only run when VOX_NO_PLAYBACK is set (then they are just logged),
        // so an unattended test can never make a noise.
        settings.alerts.enabled = std::env::var("VOX_NO_PLAYBACK").is_ok_and(|v| !v.is_empty() && v != "0");
        settings.alerts.presence = true;
        if args.autotest.as_deref() == Some("clips-a") {
            // The clips run turns the feature on and drives start/stop itself (there is no game
            // to detect); the files land in its own `--settings-dir`.
            settings.clips.enabled = true;
            settings.clips.auto = false;
            settings.clips.length_ms = 30_000;
        }
        if args.autotest.as_deref() == Some("clips-e") {
            // The game-event run records locally and posts a CS2 state payload to the endpoint.
            settings.clips.enabled = true;
            settings.clips.auto = false;
            settings.clips.length_ms = 30_000;
            settings.clips.game_events = true;
            settings.clips.game_cs2 = true;
            settings.clips.game_dota2 = false;
            settings.clips.game_league = false;
            settings.clips.game_rocket_league = false;
            settings.clips.game_arena_breakout = false;
        }
        if args.autotest.as_deref() == Some("clips-ab") {
            // The Arena Breakout run records locally and appends a kill record to the log the
            // watcher follows (`KUMA_ARENA_LOG`, set by the harness).
            settings.clips.enabled = true;
            settings.clips.auto = false;
            settings.clips.length_ms = 30_000;
            settings.clips.game_events = true;
            settings.clips.game_cs2 = false;
            settings.clips.game_dota2 = false;
            settings.clips.game_league = false;
            settings.clips.game_rocket_league = false;
            settings.clips.game_arena_breakout = true;
        }
        if args.autotest.as_deref() == Some("clips-g") {
            // The gallery run only reads and edits its own folder.
            settings.clips.enabled = true;
            settings.clips.auto = false;
        }
        if args.autotest.as_deref() == Some("clips-p") {
            // The player run records its own clip first, then edits it (no game to detect).
            settings.clips.enabled = true;
            settings.clips.auto = false;
            settings.clips.length_ms = 30_000;
        }
        if args.autotest.as_deref() == Some("clips-b") {
            // The share run records its own clip first, then sends it in a DM (no game to detect).
            settings.clips.enabled = true;
            settings.clips.auto = false;
            settings.clips.length_ms = 30_000;
        }
        if args.autotest.as_deref() == Some("clips-w") {
            // The "O que há de novo" run starts as if the previous version had been seen, so the
            // screen opens (and the running version is stamped).
            settings.last_seen_version = Some("1.9.3".into());
        }
        if std::env::var_os("VOX_AUTOTEST_SHOT_DIR").is_some() {
            // Design-review screenshots: never "Ausente" just because the PC happens to be idle.
            settings.profile.idle_away_minutes = 0;
        }
    }
    if let Some(vk) = args.ptt_vk.filter(|_| !persist) {
        // Autotest only: push-to-talk on this key without opening the settings dialog.
        settings.ptt_enabled = true;
        settings.ptt_vk = vk;
        settings.ptt_name = format!("VK {vk}");
    }

    if let Some(dev) = args.input_device.clone().filter(|_| !persist) {
        // Autotest only: pick the microphone (a name that does not exist exercises the
        // "joined without a microphone" path).
        settings.input_device = Some(dev);
    }

    if let Some(dev) = args.output_device.clone().filter(|_| !persist) {
        // Autotest only: pick the speakers (tests use an inaudible virtual device).
        settings.output_device = Some(dev);
    }

    if args.popout && !persist {
        // Autotest only: the "Abrir transmissões em janela separada" setting.
        settings.stream_popout = true;
    }
    // Watched streams show inside the call view unless the user prefers separate windows.
    vox_client_core::golive::Viewer::set_open_inline(!settings.stream_popout);

    let repaint = Repaint::default();
    {
        // The viewer thread wakes the UI when a stream changes place by itself (pop-out closed).
        let r = repaint.clone();
        // macOS: this is every new video frame (the app draws the video): one repaint each, not
        // the two a plain request asks egui for.
        #[cfg(target_os = "macos")]
        vox_client_core::golive::Viewer::set_waker(move || r.wake_once());
        #[cfg(not(target_os = "macos"))]
        vox_client_core::golive::Viewer::set_waker(move || r.wake());
    }
    let backend = Backend::start(repaint.clone());

    // (1060 × 660, or the design-review screenshots' size and display scale.)
    let (inner, zoom) = autotest::shots::window();
    let mut viewport = egui::ViewportBuilder::default();
    if let Some(icon) = brand::window_icon() {
        // The window and taskbar icon (eframe's own egui logo otherwise).
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport: viewport
            .with_title(brand::APP_NAME)
            .with_inner_size(inner)
            .with_min_inner_size([760.0, 440.0])
            // Background test mode: shown without taking the foreground (then kept behind, `app.rs`).
            .with_active(!vox_client_core::testmode::background())
            .with_visible(true),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    let rp = repaint.clone();
    let result = eframe::run_native(
        brand::APP_NAME,
        options,
        Box::new(move |cc| {
            rp.set(cc.egui_ctx.clone());
            // v1.0: the night-room theme, its fonts and the icon font (`theme.rs`). v1.5: the
            // palette is the one saved in "Aparência" (dark unless the light theme was chosen).
            theme::set_mode(settings.theme);
            theme::apply(&cc.egui_ctx);
            if zoom != 1.0 {
                cc.egui_ctx.set_zoom_factor(zoom);
            }
            Ok(Box::new(app::App::new(backend, repaint, settings, persist, auto)))
        }),
    );
    if let Err(e) = result {
        tracing::error!(error = %e, "ui failed");
    }
    tracing::info!("KumaCord exited");
    drop(log);
    std::process::exit(EXIT_CODE.load(Ordering::Relaxed));
}
