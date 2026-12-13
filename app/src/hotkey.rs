//! Global hotkeys through `RegisterHotKey`: a key pressed while another app has the focus reaches
//! this thread as `WM_HOTKEY`. One thread per hotkey, with its own message loop; nothing is
//! intercepted (a low-level hook would see every key and could eat them), so the key keeps working
//! in the other app too.

use std::thread;

/// A registered hotkey. Dropping it unregisters the key and joins its thread.
#[cfg(windows)]
pub struct Hotkey {
    thread_id: u32,
    join: Option<thread::JoinHandle<()>>,
}

#[cfg(not(windows))]
pub struct Hotkey;

impl Hotkey {
    /// `vk` while Alt is held (Alt+C, the clips key). `None`: the key is already taken by
    /// another program (or the thread could not be started), and the caller says so in the UI.
    pub fn alt(vk: u32, cb: impl Fn() + Send + 'static) -> Option<Self> {
        imp::start(vk, cb)
    }
}

#[cfg(windows)]
impl Drop for Hotkey {
    fn drop(&mut self) {
        // SAFETY: posting WM_QUIT to the message loop of our own hotkey thread.
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::PostThreadMessageW(
                self.thread_id,
                windows_sys::Win32::UI::WindowsAndMessaging::WM_QUIT,
                0,
                0,
            )
        };
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_NOREPEAT,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, WM_HOTKEY};

    use super::Hotkey;

    /// Any id works as long as it is not shared with another hotkey of this thread: 0xC11P.
    const ID: i32 = 0x0C11;

    pub(super) fn start(vk: u32, cb: impl Fn() + Send + 'static) -> Option<Hotkey> {
        let (tx, rx) = std::sync::mpsc::channel::<Option<u32>>();
        let join = std::thread::Builder::new()
            .name("vox-hotkey".into())
            .spawn(move || {
                // SAFETY: a thread-scoped hotkey (no window), unregistered on the way out; the
                // message loop belongs to this thread, which is the one that registered it.
                unsafe {
                    if RegisterHotKey(std::ptr::null_mut(), ID, MOD_ALT | MOD_NOREPEAT, vk) == 0 {
                        let _ = tx.send(None);
                        return;
                    }
                    let _ = tx.send(Some(
                        windows_sys::Win32::System::Threading::GetCurrentThreadId(),
                    ));
                    let mut msg: MSG = std::mem::zeroed();
                    while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                        if msg.message == WM_HOTKEY {
                            cb();
                        }
                    }
                    UnregisterHotKey(std::ptr::null_mut(), ID);
                }
            })
            .ok()?;
        match rx.recv().ok().flatten() {
            Some(thread_id) => {
                tracing::info!(thread_id, vk, "global hotkey installed");
                Some(Hotkey {
                    thread_id,
                    join: Some(join),
                })
            }
            None => {
                tracing::warn!(vk, "global hotkey is taken by another program");
                let _ = join.join();
                None
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::Hotkey;

    pub(super) fn start(_vk: u32, _cb: impl Fn() + Send + 'static) -> Option<Hotkey> {
        None
    }
}
