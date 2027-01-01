//! First-pass vectored handler for foreign SEH exceptions (a native C++ `throw` crossing the
//! FFI, e.g. from webrtc-sys): the Rust runtime aborts on these (`__rust_foreign_exception` →
//! fastfail) without ever reaching the panic hook, so this observer is the only trace they
//! leave. It never swallows anything — crash handling proceeds exactly as before.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

const EXCEPTION_CONTINUE_SEARCH: i32 = 0;
/// MSVC C++ exception code (0xE06D7363 = ".MSC").
const CPP_EXCEPTION: u32 = 0xE06D_7363;
static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();
static COUNT: AtomicU64 = AtomicU64::new(0);

#[repr(C)]
struct ExceptionRecord {
    code: u32,
    flags: u32,
    record: *mut ExceptionRecord,
    address: *mut core::ffi::c_void,
    number_parameters: u32,
    information: [usize; 15],
}

#[repr(C)]
struct ContextRecord {
    _opaque: [u8; 0],
}

#[repr(C)]
struct ExceptionPointers {
    exception_record: *mut ExceptionRecord,
    context_record: *mut ContextRecord,
}

pub fn set_log_dir(dir: PathBuf) {
    let _ = LOG_PATH.set(dir.join("foreign_exception.log"));
}

pub fn install() {
    // SAFETY: the handler only reads the record and appends to a file; it always returns
    // EXCEPTION_CONTINUE_SEARCH, so existing crash handling is untouched.
    unsafe { AddVectoredExceptionHandler(1, handler as usize) };
}

unsafe extern "system" fn handler(pointers: *mut ExceptionPointers) -> i32 {
    // SAFETY: the system owns the pointed structures for the duration of the call.
    let rec = unsafe { &*(*pointers).exception_record };
    if rec.code == CPP_EXCEPTION {
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let mut bt = [0usize; 32];
        // SAFETY: `bt` is the output buffer of the stated length.
        let got = unsafe { RtlCaptureStackBackTrace(0, 32, bt.as_mut_ptr(), std::ptr::null_mut()) as usize };
        let mut text = format!("foreign C++ exception #{n} thrown at {:?}\n", rec.address);
        for (i, ip) in bt.iter().take(got).enumerate() {
            text.push_str(&format!("  #{i:02} 0x{ip:016X}\n"));
        }
        let path = LOG_PATH.get().cloned().unwrap_or_else(|| PathBuf::from("foreign_exception.log"));
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            use std::io::Write;
            let _ = f.write_all(text.as_bytes());
            let _ = f.flush();
        }
    }
    EXCEPTION_CONTINUE_SEARCH
}

unsafe extern "system" {
    fn AddVectoredExceptionHandler(first: u32, handler: usize) -> *mut core::ffi::c_void;
    fn RtlCaptureStackBackTrace(skip: u32, frames: u32, backtrace: *mut usize, hash: *mut usize) -> u16;
}
