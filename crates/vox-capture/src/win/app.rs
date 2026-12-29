//! What a window's program is (v1.1 hover previews, see `vox_proto::stream_preview`): the
//! display name from the exe's version resource (FileDescription, else ProductName, else the
//! exe's stem) and whether it looks like a game (packaging conventions and game runtimes next
//! to the exe). Read on demand: once when a live starts, never per frame.

use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

use super::enumerate::exe_path_of;
use crate::{looks_like_game, WindowAppInfo};

/// The window's program: display name and game guess. `None` when the window has no process or
/// the process's exe cannot be read (elevated, gone).
pub fn window_app(hwnd: isize) -> Option<WindowAppInfo> {
    if hwnd == 0 {
        return None;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(HWND(hwnd as *mut _), Some(&mut pid)) };
    if pid == 0 {
        return None;
    }
    let path = exe_path_of(pid)?;
    let file = path.rsplit(['\\', '/']).next().unwrap_or(path.as_str());
    let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
    if stem.is_empty() {
        return None;
    }
    let name = display_name(&path).unwrap_or_else(|| stem.to_string());
    let dir = std::path::Path::new(&path).parent().unwrap_or_else(|| std::path::Path::new("."));
    let is_game = looks_like_game(&name, file) || dir_marks_game(dir, stem);
    Some(WindowAppInfo { name, is_game })
}

/// `FileDescription`, else `ProductName`, from `path`'s version resource.
fn display_name(path: &str) -> Option<String> {
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let mut handle = 0u32;
        let size = GetFileVersionInfoSizeW(PCWSTR(wide.as_ptr()), Some(&mut handle));
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        GetFileVersionInfoW(PCWSTR(wide.as_ptr()), Some(0), size, buf.as_mut_ptr().cast()).ok()?;
        let block = buf.as_ptr().cast();
        for key in ["FileDescription", "ProductName"] {
            if let Some(s) = query_version_string(block, key) {
                return Some(s);
            }
        }
        None
    }
}

/// One `StringFileInfo` value of the loaded version block: every language/codepage the block
/// lists (or English US when it lists none).
unsafe fn query_version_string(block: *const core::ffi::c_void, key: &str) -> Option<String> {
    let mut langs: Vec<(u16, u16)> = Vec::new();
    let translation: Vec<u16> = "\\VarFileInfo\\Translation".encode_utf16().chain(std::iter::once(0)).collect();
    let mut ptr = std::ptr::null_mut();
    let mut len = 0u32;
    if unsafe { VerQueryValueW(block, PCWSTR(translation.as_ptr()), &mut ptr, &mut len) }.as_bool()
        && !ptr.is_null()
        && len >= 4
    {
        let bytes = unsafe { std::slice::from_raw_parts(ptr as *const u8, (len as usize) & !3) };
        for pair in bytes.chunks_exact(4) {
            let lang = u16::from_le_bytes([pair[0], pair[1]]);
            let cp = u16::from_le_bytes([pair[2], pair[3]]);
            langs.push((lang, cp));
            if langs.len() >= 8 {
                break;
            }
        }
    }
    if langs.is_empty() {
        langs.push((0x0409, 0x04b0));
    }
    for (lang, cp) in langs {
        let sub = format!("\\StringFileInfo\\{lang:04x}{cp:04x}\\{key}");
        let sub_w: Vec<u16> = sub.encode_utf16().chain(std::iter::once(0)).collect();
        let mut ptr = std::ptr::null_mut();
        let mut len = 0u32;
        if !unsafe { VerQueryValueW(block, PCWSTR(sub_w.as_ptr()), &mut ptr, &mut len) }.as_bool() || ptr.is_null() || len == 0 || len >= 4096 {
            continue;
        }
        let chars = unsafe { std::slice::from_raw_parts(ptr as *const u16, len as usize) };
        let end = chars.iter().position(|&c| c == 0).unwrap_or(chars.len());
        let s = String::from_utf16_lossy(&chars[..end]);
        let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
        if !s.is_empty() {
            return Some(s);
        }
    }
    None
}

/// Game runtime markers next to the exe: Unity (`UnityPlayer.dll`, `<name>_Data`), Godot
/// (`<name>.pck`), Steamworks (`steam_api*.dll`), Epic Online Services, GOG Galaxy, and the
/// anti-cheat folders games ship. Also install roots that only hold games.
fn dir_marks_game(dir: &std::path::Path, stem: &str) -> bool {
    let lower_dir = dir.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
    if lower_dir.contains("\\steamapps\\common\\")
        || lower_dir.contains("\\steamapps\\workshop\\")
        || lower_dir.contains("\\gog games\\")
        || lower_dir.contains("\\ubisoft game launcher\\games\\")
        || (lower_dir.contains("\\epic games\\") && !lower_dir.contains("\\epic games launcher"))
    {
        return true;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
    let stem = stem.to_ascii_lowercase();
    let data_dir = format!("{stem}_data");
    let pck = format!("{stem}.pck");
    for entry in rd.flatten() {
        let fname = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if matches!(
            fname.as_str(),
            "unityplayer.dll"
                | "gameassembly.dll"
                | "unitycrashhandler64.exe"
                | "unitycrashhandler32.exe"
                | "steam_api.dll"
                | "steam_api64.dll"
                | "eossdk-win64-shipping.dll"
                | "galaxy.dll"
                | "galaxy64.dll"
                | "easyanticheat"
                | "easyanticheat_eos"
                | "battleye"
                | "start_protected_game.exe"
        ) || fname == data_dir
            || fname == pck
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bogus_windows_give_nothing_and_game_dirs_are_recognised() {
        assert!(window_app(0).is_none());
        let dir = std::env::temp_dir().join(format!("vox-capture-app-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!dir_marks_game(&dir, "MyApp"));
        std::fs::write(dir.join("UnityPlayer.dll"), b"").unwrap();
        assert!(dir_marks_game(&dir, "MyApp"));
        std::fs::remove_dir_all(&dir).unwrap();
        let dir = std::env::temp_dir().join(format!("vox-capture-app-test-pck-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("MyGame.pck"), b"").unwrap();
        assert!(dir_marks_game(&dir, "MyGame"));
        assert!(!dir_marks_game(&dir, "Other"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
