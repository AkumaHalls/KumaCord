//! Who is speaking right now: the ring around an avatar (v1.1, local detection).
//!
//! LiveKit's active-speaker events alone were not enough: the SFU decides from the audio-level
//! header with its own threshold and smoothing, so a quiet voice that our gate does send, or a
//! short word, often never lit the ring, and it came on and went off late. Every remote
//! microphone is decoded here anyway (it goes to the playback mixer), so each one also goes
//! through [`SpeakingDetector`]: the decoded PCM in 10 ms blocks ([`MIX_10MS`] samples), against
//! a low threshold, with the same hysteresis the mic gate uses (`super::gate`): open at
//! [`RISE_DB`], and once open, only closing after [`HOLD_MS`] continuous below
//! `RISE_DB - [`HYSTERESIS_DB`]`.
//!
//! The session feeds it from the track's receive task (the raw pre-gain PCM at the subscriber
//! push); a periodic loop calls [`SpeakingDetector::tick`] to harvest the state changes and to
//! take off people whose audio stopped arriving (paused track, network hiccup), so the ring
//! never stays on without audio behind it. The soundboard is merged in by the caller: clips
//! still playing carry their player's tag (`Mixer::speaking_sound_tags`) and count as speaking.

use std::collections::HashMap;
use std::time::Instant;

use parking_lot::Mutex;

use super::gate::rms_dbfs;
use super::mixer::MIX_10MS;

/// A 10 ms block at least this loud (RMS, dBFS) counts as voice and opens the ring.
/// Calibrable: a quiet voice the sender's gate still lets through sits around -50 dBFS (the
/// "perde voz baixa" regression this low threshold exists for).
pub const RISE_DB: f32 = -50.0;
/// While open, blocks down to this level still count as voice (hysteresis, as in `gate`): the
/// close threshold is `RISE_DB - HYSTERESIS_DB`. Calibrable.
pub const HYSTERESIS_DB: f32 = 3.0;
/// Open this long after the last block below the close threshold before closing, so word gaps
/// do not flicker the ring (the hold of `gate::DEFAULT_HOLD_MS`). Calibrable.
pub const HOLD_MS: f32 = 350.0;
/// One detection block in ms: [`MIX_10MS`] samples at the mixer's 48 kHz interleaved stereo are
/// 10 ms by construction (see `mixer`), and blocks are what the hold counts in.
const BLOCK_MS: f32 = 10.0;

/// The detector state of one identity: whether they are speaking, the hold left before a
/// silence closes them, the partial block accumulated from network frames, and the last
/// transition waiting for [`SpeakingDetector::tick`] to harvest.
struct Speaker {
    speaking: bool,
    /// Hold left in ms, refreshed by every block at or above the close threshold (`gate` style).
    hold_left_ms: f32,
    /// Samples of the current block that is not complete yet (network frames are not 10 ms).
    partial: Vec<i16>,
    /// When the last block arrived, ms since the detector was created (0 = at creation).
    last_block_ms: u64,
    /// The latest state change waiting for `tick`, as the new state. A transition overwriting
    /// an unharvested one leaves the net effect the caller would apply anyway (idempotent).
    changed: Option<bool>,
}

impl Default for Speaker {
    fn default() -> Self {
        Self { speaking: false, hold_left_ms: HOLD_MS, partial: Vec::new(), last_block_ms: 0, changed: None }
    }
}

/// The speaking detector of one voice session (see the module docs). One per session, shared
/// between the receive tasks that feed it and the periodic loop that ticks it; the lock is held
/// only for the block arithmetic and nothing is allocated on the hot path once the buffers have
/// grown once.
pub struct SpeakingDetector {
    epoch: Instant,
    st: Mutex<HashMap<String, Speaker>>,
}

impl Default for SpeakingDetector {
    fn default() -> Self {
        Self::new()
    }
}

impl SpeakingDetector {
    pub fn new() -> Self {
        Self { epoch: Instant::now(), st: Mutex::new(HashMap::new()) }
    }

    /// Monotonic ms since this detector was created. Pass it to [`SpeakingDetector::tick`].
    pub fn elapsed_ms(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64
    }

    /// One feed of a remote microphone's decoded PCM (interleaved stereo, pre-gain). Samples
    /// are accumulated until a whole 10 ms block ([`MIX_10MS`]) is there — a 20 ms network frame
    /// is sliced into two blocks, a short frame waits for its rest — and every block goes
    /// through the level gate ([`rms_dbfs`] + the [`RISE_DB`] / [`HYSTERESIS_DB`] / [`HOLD_MS`]
    /// hysteresis). State changes queue up for [`SpeakingDetector::tick`]; nothing is emitted
    /// here.
    pub fn feed(&self, identity: &str, samples: &[i16]) {
        if samples.is_empty() {
            return;
        }
        let now = self.elapsed_ms();
        let mut st = self.st.lock();
        if !st.contains_key(identity) {
            st.insert(identity.to_string(), Speaker::default());
        }
        let sp = st.get_mut(identity).expect("inserted above");
        sp.partial.extend_from_slice(samples);
        let mut at = 0;
        while sp.partial.len() - at >= MIX_10MS {
            let db = rms_dbfs(&sp.partial[at..at + MIX_10MS]);
            at += MIX_10MS;
            sp.last_block_ms = now;
            let need = if sp.speaking { RISE_DB - HYSTERESIS_DB } else { RISE_DB };
            if db >= need {
                sp.hold_left_ms = HOLD_MS;
                if !sp.speaking {
                    sp.speaking = true;
                    sp.changed = Some(true);
                }
            } else if sp.speaking {
                sp.hold_left_ms -= BLOCK_MS;
                if sp.hold_left_ms <= 0.0 {
                    sp.speaking = false;
                    sp.changed = Some(false);
                }
            }
        }
        sp.partial.drain(..at);
    }

    /// Expire the holds that ran out while no audio arrived — a speaking identity whose last
    /// block is older than [`HOLD_MS`] (the track was paused, the network hiccuped) comes off,
    /// even though nobody fed silence — and harvest every state change queued since the previous
    /// tick. Returns the changed identities with their new state, sorted.
    ///
    /// `now_ms`: monotonic ms on the same scale as [`SpeakingDetector::elapsed_ms`] — in
    /// practice, exactly that.
    pub fn tick(&self, now_ms: u64) -> Vec<(String, bool)> {
        let mut st = self.st.lock();
        let mut out: Vec<(String, bool)> = Vec::new();
        for (id, sp) in st.iter_mut() {
            if sp.speaking && now_ms.saturating_sub(sp.last_block_ms) > HOLD_MS as u64 {
                sp.speaking = false;
                sp.hold_left_ms = HOLD_MS;
                sp.changed = Some(false);
            }
            if let Some(new_state) = sp.changed.take() {
                out.push((id.clone(), new_state));
            }
        }
        out.sort();
        out
    }

    /// Whether `identity` is speaking right now.
    pub fn speaking(&self, identity: &str) -> bool {
        self.st.lock().get(identity).is_some_and(|sp| sp.speaking)
    }

    /// Every identity speaking right now, sorted: the detector's part of the speaking set (the
    /// caller merges the soundboard tags on top before sending `VoiceEvent::ActiveSpeakers`).
    pub fn speaking_identities(&self) -> Vec<String> {
        let mut v: Vec<String> = self.st.lock().iter().filter(|(_, sp)| sp.speaking).map(|(id, _)| id.clone()).collect();
        v.sort();
        v
    }

    /// Forget an identity (they left the room or their track went away): nothing of theirs is
    /// lit any more, and feeding them again starts fresh.
    pub fn remove(&self, identity: &str) {
        self.st.lock().remove(identity);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic generator for synthetic signals (the same shapes as `gate`'s tests), on
    /// one 10 ms block: interleaved stereo, [`MIX_10MS`] samples.
    struct Sig {
        phase: f32,
        rng: u32,
    }

    impl Sig {
        fn new() -> Self {
            Self { phase: 0.0, rng: 12345 }
        }

        /// 1 kHz sine whose RMS is `db` dBFS, on both channels (the block RMS is the channel
        /// RMS, so the detector measures `db`).
        fn tone(&mut self, db: f32) -> Vec<i16> {
            let amp = 32768.0 * 10f32.powf(db / 20.0) * std::f32::consts::SQRT_2;
            (0..MIX_10MS / 2)
                .flat_map(|_| {
                    self.phase = (self.phase + 1000.0 / 48000.0).fract();
                    let s = ((self.phase * std::f32::consts::TAU).sin() * amp) as i16;
                    [s, s]
                })
                .collect()
        }

        /// Speech-like: the level wanders between about -20 and -40 dBFS from block to block.
        fn speech(&mut self, i: usize) -> Vec<i16> {
            const SHAPE: [f32; 12] = [-20.0, -22.0, -26.0, -32.0, -38.0, -30.0, -22.0, -20.0, -24.0, -34.0, -40.0, -28.0];
            self.tone(SHAPE[i % SHAPE.len()])
        }

        /// White noise whose RMS is `db` dBFS, on both channels.
        fn noise(&mut self, db: f32) -> Vec<i16> {
            let amp = 32768.0 * 10f32.powf(db / 20.0) * 3f32.sqrt(); // uniform: rms = amp / sqrt 3
            (0..MIX_10MS / 2)
                .flat_map(|_| {
                    self.rng = self.rng.wrapping_mul(1664525).wrapping_add(1013904223);
                    let u = (self.rng >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0;
                    let s = (u * amp) as i16;
                    [s, s]
                })
                .collect()
        }
    }

    /// One 10 ms block of constant amplitude (a square wave, so the RMS is the amplitude
    /// exactly) at about `db` dBFS: for the exact-threshold tests, where a tone's discretization
    /// could land a hair under [`RISE_DB`] and the test would assert the wrong thing.
    fn block_at(db: f32) -> Vec<i16> {
        let amp = (32768.0 * 10f32.powf(db / 20.0)).round() as i16;
        (0..MIX_10MS).map(|i| if i % 4 < 2 { amp } else { -amp }).collect()
    }

    fn silence() -> Vec<i16> {
        vec![0; MIX_10MS]
    }

    #[test]
    fn onset_on_the_first_loud_block() {
        let d = SpeakingDetector::new();
        let mut sig = Sig::new();
        d.feed("ana", &silence());
        assert!(!d.speaking("ana"));
        // The first loud block opens it at once (no attack delay: a word is one block).
        d.feed("ana", &sig.tone(-20.0));
        assert!(d.speaking("ana"));
        assert_eq!(d.tick(d.elapsed_ms()), vec![("ana".to_string(), true)]);
        // Identities are independent; an unknown one is closed and keeps no state.
        d.feed("bob", &sig.tone(-20.0));
        assert!(d.speaking("bob"));
        d.feed("bob", &silence());
        assert!(d.speaking("bob"), "the hold still runs");
        assert!(!d.speaking("carla"));
    }

    #[test]
    fn a_200ms_pause_does_not_close_the_hold() {
        let d = SpeakingDetector::new();
        let mut sig = Sig::new();
        d.feed("ana", &sig.speech(0));
        assert_eq!(d.tick(d.elapsed_ms()), vec![("ana".to_string(), true)]);
        // 200 ms of silence: shorter than the hold (350 ms), the ring stays on.
        for _ in 0..20 {
            d.feed("ana", &silence());
        }
        assert!(d.speaking("ana"), "a word gap must not close the ring");
        assert!(d.tick(d.elapsed_ms()).is_empty());
        // Speech again: the hold is refreshed and the pause bridged.
        d.feed("ana", &sig.speech(3));
        assert!(d.speaking("ana"));
        assert!(d.tick(d.elapsed_ms()).is_empty());
        // Let the hold run out: it closes on the 35th silent block (350 ms).
        for _ in 0..34 {
            d.feed("ana", &silence());
        }
        assert!(d.speaking("ana"));
        d.feed("ana", &silence());
        assert!(!d.speaking("ana"));
        assert_eq!(d.tick(d.elapsed_ms()), vec![("ana".to_string(), false)]);
    }

    #[test]
    fn a_quiet_voice_at_the_threshold_opens_it() {
        let d = SpeakingDetector::new();
        // -50 dBFS is exactly the rise level (the "perde voz baixa" regression: a quiet voice
        // the sender's gate still lets through must light the ring). Square wave: the RMS is
        // the amplitude exactly, so the block lands on the threshold, not a hair under it.
        d.feed("ana", &block_at(-50.0));
        assert!(d.speaking("ana"));
        // From closed, a block below the rise level does not open (the hysteresis only helps
        // while open).
        let d2 = SpeakingDetector::new();
        d2.feed("bob", &block_at(-54.0));
        assert!(!d2.speaking("bob"));
        // A quiet talker with room to spare: speech-like noise at -48 dBFS opens on block one.
        let d3 = SpeakingDetector::new();
        let mut sig = Sig::new();
        d3.feed("carla", &sig.noise(-48.0));
        assert!(d3.speaking("carla"));
    }

    #[test]
    fn silence_closes_after_the_hold() {
        let d = SpeakingDetector::new();
        let mut sig = Sig::new();
        d.feed("ana", &sig.tone(-20.0));
        assert!(d.speaking("ana"));
        // 34 silent blocks (340 ms): the hold (350 ms) has not run out yet.
        for _ in 0..34 {
            d.feed("ana", &silence());
        }
        assert!(d.speaking("ana"));
        // The 35th (350 ms): closed, and tick reports it.
        d.feed("ana", &silence());
        assert!(!d.speaking("ana"));
        assert_eq!(d.tick(d.elapsed_ms()), vec![("ana".to_string(), false)]);
        // And it opens again from closed.
        d.feed("ana", &sig.tone(-20.0));
        assert!(d.speaking("ana"));
        assert_eq!(d.tick(d.elapsed_ms()), vec![("ana".to_string(), true)]);
        // Room tone far below the threshold never lights it.
        let d2 = SpeakingDetector::new();
        let mut sig2 = Sig::new();
        for _ in 0..100 {
            d2.feed("bob", &sig2.noise(-70.0));
        }
        assert!(!d2.speaking("bob"));
        assert!(d2.tick(d2.elapsed_ms()).is_empty());
    }

    #[test]
    fn a_20ms_frame_is_sliced_into_two_blocks() {
        let d = SpeakingDetector::new();
        let mut sig = Sig::new();
        // One 20 ms frame: loud first half, silent second half. Both blocks are processed:
        // the first opens the ring, the second is bridged by the hold.
        let mut frame = sig.tone(-20.0);
        frame.extend_from_slice(&silence());
        d.feed("ana", &frame);
        assert!(d.speaking("ana"), "the loud first half opened it");
        assert_eq!(d.tick(d.elapsed_ms()), vec![("ana".to_string(), true)]);
        // A frame shorter than a block waits for its rest: the two halves arrive separately.
        let d2 = SpeakingDetector::new();
        let block = sig.tone(-20.0);
        d2.feed("bob", &block[..MIX_10MS / 2]);
        assert!(!d2.speaking("bob"), "a block is not complete yet");
        assert!(!d2.speaking("carla"), "an identity with no state is closed");
        d2.feed("bob", &block[MIX_10MS / 2..]);
        assert!(d2.speaking("bob"), "the two halves make the first block");
    }

    #[test]
    fn the_hysteresis_band_keeps_a_dip_open() {
        let d = SpeakingDetector::new();
        let mut sig = Sig::new();
        d.feed("ana", &sig.tone(-40.0));
        assert!(d.speaking("ana"));
        // Blocks between the close threshold (-53) and the rise level (-50) still count as
        // voice while open: 400 ms of them never close the ring.
        for _ in 0..40 {
            d.feed("ana", &sig.tone(-52.0));
        }
        assert!(d.speaking("ana"), "a dip into the hysteresis band refreshes the hold");
        // Below the band, the hold counts down and closes (35 blocks).
        for _ in 0..34 {
            d.feed("ana", &sig.tone(-56.0));
        }
        assert!(d.speaking("ana"));
        d.feed("ana", &sig.tone(-56.0));
        assert!(!d.speaking("ana"));
    }

    #[test]
    fn tick_expires_a_speaking_identity_whose_audio_stopped_arriving() {
        let d = SpeakingDetector::new();
        let mut sig = Sig::new();
        d.feed("ana", &sig.tone(-20.0));
        assert_eq!(d.tick(d.elapsed_ms()), vec![("ana".to_string(), true)]);
        // The track pauses (or the network hiccups): no more blocks arrive. Once HOLD_MS has
        // passed with no audio, the ring comes off even though nobody fed silence.
        let changes = d.tick(d.elapsed_ms() + HOLD_MS as u64 + 50);
        assert_eq!(changes, vec![("ana".to_string(), false)]);
        assert!(!d.speaking("ana"));
        // A fresh block starts it again.
        d.feed("ana", &sig.tone(-20.0));
        assert!(d.speaking("ana"));
    }

    #[test]
    fn remove_forgets_an_identity() {
        let d = SpeakingDetector::new();
        let mut sig = Sig::new();
        d.feed("ana", &sig.tone(-20.0));
        d.feed("bob", &sig.tone(-20.0));
        assert_eq!(d.speaking_identities(), ["ana", "bob"]);
        d.remove("ana");
        assert!(!d.speaking("ana"));
        assert_eq!(d.speaking_identities(), ["bob"]);
        // Feeding again after a remove starts fresh (a re-subscribed track).
        d.feed("ana", &sig.tone(-20.0));
        assert!(d.speaking("ana"));
        assert_eq!(d.speaking_identities(), ["ana", "bob"]);
    }
}
