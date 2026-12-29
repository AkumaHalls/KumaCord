//! The sharer's own preview (v0.3, item 8a): while we are live, our stream tile in the call view
//! shows a small, low-rate picture of what we share, so we can check that the right window is on.
//!
//! The picture comes from the capture itself (`vox_capture::ScreenPreview`: a GPU downscale of the
//! frame the encoder just got, a small readback, at most a few frames a second); our own encoded
//! stream is never decoded and our own screen-share audio is never subscribed (we are not a
//! remote participant of our own room). Frames go to a local viewer tile ([`SELF_SHARE_KEY`]) that
//! the app places in the call view.
//!
//! A source switch ("Trocar tela") runs a second capture next to the first for a moment; only the
//! capture that owns the stream shows its frames (`active` generation), the retired one is turned
//! off.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use tokio::sync::Notify;
use vox_capture::{FrameCallback, PreviewConfig, ScreenPreview};

use super::thumbnail::Nv12Image;
use super::viewer::ViewerStream;
use crate::stats::StreamCounters;

/// Viewer key of our own Go Live preview tile.
pub const SELF_SHARE_KEY: &str = "live:self";

struct State {
    sink: ViewerStream,
    counters: Arc<StreamCounters>,
    cfg: Mutex<PreviewConfig>,
    /// Generation of the capture whose frames are shown.
    active: AtomicU64,
    next: AtomicU64,
    /// Somebody asked for the next frame (v1.1 hover previews): the tap copies it once.
    snapshot_waiting: AtomicBool,
    snapshot: Mutex<Option<Nv12Image>>,
    snapshot_ready: Notify,
}

/// Where a share's preview frames go and how the preview is set (shared by the share's captures).
#[derive(Clone)]
pub struct SharePreview(Arc<State>);

impl SharePreview {
    /// `sink` is the tile [`SELF_SHARE_KEY`]; `counters` count the frames shown.
    pub fn new(sink: ViewerStream, counters: Arc<StreamCounters>, cfg: PreviewConfig) -> Self {
        Self(Arc::new(State {
            sink,
            counters,
            cfg: Mutex::new(cfg),
            active: AtomicU64::new(0),
            next: AtomicU64::new(1),
            snapshot_waiting: AtomicBool::new(false),
            snapshot: Mutex::new(None),
            snapshot_ready: Notify::new(),
        }))
    }

    /// The hover-preview snapshot tap of this share (v1.1): one frame on request, copied from
    /// the same preview tap, while the share is live.
    pub fn snapshots(&self) -> ShareSnapshots {
        ShareSnapshots(self.0.clone())
    }

    pub fn config(&self) -> PreviewConfig {
        *self.0.cfg.lock()
    }

    pub fn counters(&self) -> Arc<StreamCounters> {
        self.0.counters.clone()
    }

    pub(crate) fn set_config(&self, cfg: PreviewConfig) {
        *self.0.cfg.lock() = cfg;
    }

    /// The tap of one new capture: off until [`CaptureTap::activate`].
    pub(crate) fn attach(&self) -> Option<CaptureTap> {
        let sp = match ScreenPreview::new() {
            Ok(sp) => sp,
            Err(e) => {
                tracing::warn!(error = %e, "screen preview unavailable");
                return None;
            }
        };
        let gen = self.0.next.fetch_add(1, Ordering::Relaxed);
        Some(CaptureTap { sp, gen, owner: self.clone() })
    }
}

/// One capture's preview tap.
pub(crate) struct CaptureTap {
    pub(crate) sp: ScreenPreview,
    gen: u64,
    owner: SharePreview,
}

impl CaptureTap {
    /// The callback for `vox_capture::start_video*_with_preview`.
    pub(crate) fn callback(&self) -> FrameCallback {
        let (st, gen) = (self.owner.0.clone(), self.gen);
        Box::new(move |f| {
            // A retired capture may still deliver a frame or two while it shuts down.
            if st.active.load(Ordering::Acquire) == gen {
                st.counters.frame(f.width, f.height);
                st.sink.submit_nv12(f);
                offer(&st, f);
            }
        })
    }

    /// This capture now owns the stream: show its frames, with the share's current settings.
    pub(crate) fn activate(&self) {
        self.owner.0.active.store(self.gen, Ordering::Release);
        self.sp.set(self.owner.config());
    }

    /// This capture was retired: no more frames, no more GPU work.
    pub(crate) fn deactivate(&self) {
        let mut c = self.sp.config();
        c.on = false;
        self.sp.set(c);
    }

    pub(crate) fn apply(&self, cfg: PreviewConfig) {
        if self.owner.0.active.load(Ordering::Acquire) == self.gen {
            self.sp.set(cfg);
        }
    }
}

/// The snapshot tap of a running share (v1.1 hover previews, see `vox_proto::stream_preview`):
/// no second capture, one frame of the preview tap copied only when asked.
#[derive(Clone)]
pub struct ShareSnapshots(Arc<State>);

impl ShareSnapshots {
    /// The next frame from the running share's tap, waiting up to `wait` for one to arrive
    /// (the capture delivers preview frames a few times a second while it is on). `None` when
    /// no frame came in time.
    pub async fn take(&self, wait: Duration) -> Option<Nv12Image> {
        let st = &*self.0;
        *st.snapshot.lock() = None;
        let _disarm = Disarm(&st.snapshot_waiting);
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let notified = st.snapshot_ready.notified();
            tokio::pin!(notified);
            // Register before arming the flag: a frame offered right after cannot slip between.
            notified.as_mut().enable();
            st.snapshot_waiting.store(true, Ordering::Release);
            if let Some(img) = st.snapshot.lock().take() {
                return Some(img);
            }
            match tokio::time::timeout_at(deadline, notified.as_mut()).await {
                Err(_) => return None,
                Ok(()) => {
                    if let Some(img) = st.snapshot.lock().take() {
                        return Some(img);
                    }
                }
            }
        }
    }
}

/// Clears the request on every exit (answered, timed out or cancelled).
struct Disarm<'a>(&'a AtomicBool);

impl Drop for Disarm<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Copies the frame when somebody is waiting for one; a late second frame is dropped.
fn offer(st: &State, f: &vox_capture::Nv12Frame<'_>) {
    if !st.snapshot_waiting.load(Ordering::Acquire) {
        return;
    }
    let Some(img) = Nv12Image::copy_of(f) else { return };
    if st.snapshot_waiting.swap(false, Ordering::AcqRel) {
        *st.snapshot.lock() = Some(img);
        st.snapshot_ready.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    fn frame_of(cb: &mut FrameCallback) {
        let (y, uv) = (vec![0u8; 16 * 16], vec![128u8; 16 * 8]);
        cb(&vox_capture::Nv12Frame { width: 16, height: 16, timestamp_us: 0, y: &y, y_stride: 16, uv: &uv, uv_stride: 16 });
    }

    #[test]
    fn only_the_active_capture_shows_frames() {
        let counters = Arc::new(StreamCounters::default());
        let p = SharePreview::new(ViewerStream::null(), counters.clone(), PreviewConfig::default());
        let (old, new) = (p.attach().unwrap(), p.attach().unwrap());
        let (mut cb_old, mut cb_new) = (old.callback(), new.callback());
        // Nobody owns the stream yet.
        frame_of(&mut cb_old);
        assert_eq!(counters.frames.load(Ordering::Relaxed), 0);
        old.activate();
        frame_of(&mut cb_old);
        frame_of(&mut cb_new);
        assert_eq!(counters.frames.load(Ordering::Relaxed), 1);
        // A source switch hands the stream over; the retired capture is quiet and switched off.
        p.set_config(PreviewConfig { on: true, fps: 15, max_width: 960, max_height: 540 });
        new.activate();
        old.deactivate();
        frame_of(&mut cb_old);
        frame_of(&mut cb_new);
        assert_eq!(counters.frames.load(Ordering::Relaxed), 2);
        assert!(!old.sp.config().on);
        assert_eq!(new.sp.config(), p.config());
        // Settings changes reach only the capture that owns the stream.
        let cfg = PreviewConfig { on: false, ..p.config() };
        old.apply(cfg);
        assert!(!old.sp.config().on);
        new.apply(cfg);
        assert_eq!(new.sp.config(), cfg);
    }

    #[tokio::test]
    async fn snapshots_come_from_the_active_captures_tap() {
        let counters = Arc::new(StreamCounters::default());
        let p = SharePreview::new(ViewerStream::null(), counters.clone(), PreviewConfig::default());
        let snaps = p.snapshots();
        let tap = p.attach().unwrap();
        let mut cb = tap.callback();
        // Not active yet: a frame is not copied for the tap, even when requested.
        let waiter = {
            let s = snaps.clone();
            tokio::spawn(async move { s.take(Duration::from_millis(80)).await })
        };
        tokio::time::sleep(Duration::from_millis(15)).await;
        frame_of(&mut cb);
        assert!(waiter.await.unwrap().is_none());
        tap.activate();
        // No frame: the request times out.
        assert!(snaps.take(Duration::from_millis(20)).await.is_none());
        // A frame arriving while a request waits is copied and handed over.
        let waiter = {
            let s = snaps.clone();
            tokio::spawn(async move { s.take(Duration::from_secs(2)).await })
        };
        tokio::time::sleep(Duration::from_millis(30)).await;
        frame_of(&mut cb);
        let img = waiter.await.unwrap().unwrap();
        assert_eq!((img.width, img.height, img.y.len(), img.uv.len()), (16, 16, 256, 128));
        // After the request was answered, frames are not copied.
        frame_of(&mut cb);
        assert!(snaps.take(Duration::from_millis(20)).await.is_none());
        // A retired capture's frames are neither shown nor offered.
        let new = p.attach().unwrap();
        let mut cb_new = new.callback();
        new.activate();
        let waiter = {
            let s = snaps.clone();
            tokio::spawn(async move { s.take(Duration::from_millis(150)).await })
        };
        tokio::time::sleep(Duration::from_millis(20)).await;
        frame_of(&mut cb);
        assert!(waiter.await.unwrap().is_none());
        let waiter = {
            let s = snaps.clone();
            tokio::spawn(async move { s.take(Duration::from_secs(2)).await })
        };
        tokio::time::sleep(Duration::from_millis(20)).await;
        frame_of(&mut cb_new);
        assert!(waiter.await.unwrap().is_some());
    }
}
