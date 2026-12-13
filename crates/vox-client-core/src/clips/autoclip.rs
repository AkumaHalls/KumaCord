//! The automatic highlight detector: it listens to the voice tracks of a running capture and
//! reports the moment it hears a laugh or a shout, so the service can save a clip of the last
//! seconds on its own.
//!
//! No model and no network: one RMS per 10 ms block, a short envelope window per track and two
//! patterns. Laughter is a run of short sound bursts separated by short gaps ("ha-ha-ha"); a
//! shout is a sustained level far above normal speech. The application track is ignored on
//! purpose — music and game effects look like bursts and would fill the folder on a loud scene.

use std::collections::VecDeque;

use vox_capture::clips::{AudioTrackKind, SignalKind};

const SAMPLE_RATE: f32 = 48_000.0;
/// How much per-block level the analyser keeps (the longest pattern is 1.6 s).
const HISTORY_MS: f32 = 2_500.0;
/// The patterns are evaluated at most ten times a second.
const EVAL_EVERY_MS: f32 = 100.0;

/// A block has to reach this level to be sound at all.
const LAUGH_DB: f32 = -30.0;
/// The loudest block of the laugh must reach this (a whisper is not a laugh out loud).
const LAUGH_LOUD_DB: f32 = -24.0;
/// A "ha" lasts between these two.
const LAUGH_BURST_MIN_MS: f32 = 40.0;
const LAUGH_BURST_MAX_MS: f32 = 400.0;
/// The pauses between the "ha"s.
const LAUGH_GAP_MIN_MS: f32 = 40.0;
const LAUGH_GAP_MAX_MS: f32 = 320.0;
/// Quieter blocks shorter than this do not split a burst.
const LAUGH_MERGE_MS: f32 = 45.0;
const LAUGH_BURSTS: usize = 4;
const LAUGH_SPAN_MIN_MS: f32 = 400.0;
const LAUGH_SPAN_MAX_MS: f32 = 1_600.0;

/// A shout holds this level for at least half a second.
const SHOUT_DB: f32 = -10.0;
const SHOUT_HOLD_MS: f32 = 500.0;
/// Fraction of the hold window that must be loud (a breath in the middle is fine).
const SHOUT_COVERAGE: f32 = 0.8;

/// The same kind stays quiet after a report: one laugh is one clip.
const KIND_COOLDOWN_US: i64 = 8_000_000;

/// The minimum ring the service needs before an automatic save makes sense.
pub const AUTO_MIN_BUFFER_MS: u64 = 3_000;
/// One automatic clip per half minute, so a long shouting match is not twenty clips.
pub const AUTO_COOLDOWN_US: i64 = 30_000_000;
/// Hard cap of automatic clips in one recording session (the plan's limit).
pub const AUTO_MAX_PER_SESSION: u32 = 20;

/// A highlight the detector just heard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Highlight {
    pub kind: SignalKind,
    /// Capture-clock timestamp of the block that closed the pattern.
    pub ts_us: i64,
}

#[derive(Debug, Clone, Copy)]
struct Block {
    db: f32,
    dur_ms: f32,
    at_ms: f32,
}

#[derive(Debug, Clone, Copy)]
struct Run {
    start: f32,
    end: f32,
}

#[derive(Debug, Default)]
struct Analyzer {
    blocks: VecDeque<Block>,
    ms_seen: f32,
    next_eval: f32,
    last_laugh_us: Option<i64>,
    last_shout_us: Option<i64>,
}

impl Analyzer {
    fn push(&mut self, pcm: &[i16], ts_us: i64) -> Option<Highlight> {
        if pcm.is_empty() {
            return None;
        }
        let frames = (pcm.len() / 2).max(1);
        let dur_ms = frames as f32 * 1000.0 / SAMPLE_RATE;
        let db = db_fs(pcm);
        // The block's place on the capture clock, not on an audio-only counter: a minute of
        // silence is a minute, even though no block was fed to this track.
        let at_ms = ts_us as f32 / 1000.0;
        self.blocks.push_back(Block { db, dur_ms, at_ms });
        self.ms_seen = at_ms + dur_ms;
        while self
            .blocks
            .front()
            .is_some_and(|b| b.at_ms + HISTORY_MS < self.ms_seen)
        {
            self.blocks.pop_front();
        }
        if self.ms_seen < self.next_eval {
            return None;
        }
        self.next_eval = self.ms_seen + EVAL_EVERY_MS;
        self.detect(ts_us)
    }

    fn detect(&mut self, ts_us: i64) -> Option<Highlight> {
        if self.shouting()
            && self
                .last_shout_us
                .is_none_or(|t| ts_us - t >= KIND_COOLDOWN_US)
        {
            self.last_shout_us = Some(ts_us);
            return Some(Highlight {
                kind: SignalKind::Shouting,
                ts_us,
            });
        }
        if self.laughing()
            && self
                .last_laugh_us
                .is_none_or(|t| ts_us - t >= KIND_COOLDOWN_US)
        {
            self.last_laugh_us = Some(ts_us);
            return Some(Highlight {
                kind: SignalKind::Laughter,
                ts_us,
            });
        }
        None
    }

    /// A sustained level above [`SHOUT_DB`] covering [`SHOUT_HOLD_MS`].
    fn shouting(&self) -> bool {
        let since = self.ms_seen - SHOUT_HOLD_MS;
        let (mut loud, mut total, mut max) = (0.0f32, 0.0f32, f32::MIN);
        for b in &self.blocks {
            if b.at_ms + b.dur_ms < since {
                continue;
            }
            total += b.dur_ms;
            if b.db >= SHOUT_DB {
                loud += b.dur_ms;
                max = max.max(b.db);
            }
        }
        total >= SHOUT_HOLD_MS * 0.9 && loud >= SHOUT_HOLD_MS * SHOUT_COVERAGE && max >= SHOUT_DB
    }

    /// Short bursts of sound separated by short pauses, the shape of a laugh out loud.
    fn laughing(&self) -> bool {
        let since = self.ms_seen - LAUGH_SPAN_MAX_MS;
        let mut runs: Vec<Run> = Vec::new();
        let mut open: Option<Run> = None;
        let mut quiet_ms = 0.0f32;
        let mut max_db = f32::MIN;
        for b in &self.blocks {
            if b.at_ms + b.dur_ms < since {
                continue;
            }
            if b.db >= LAUGH_DB {
                max_db = max_db.max(b.db);
                match &mut open {
                    Some(r) => r.end = b.at_ms + b.dur_ms,
                    None => {
                        open = Some(Run {
                            start: b.at_ms,
                            end: b.at_ms + b.dur_ms,
                        })
                    }
                }
                quiet_ms = 0.0;
            } else if let Some(r) = open {
                quiet_ms += b.dur_ms;
                if quiet_ms > LAUGH_MERGE_MS {
                    runs.push(r);
                    open = None;
                }
            }
        }
        if let Some(r) = open {
            runs.push(r);
        }
        if max_db < LAUGH_LOUD_DB {
            return false;
        }
        let bursts: Vec<Run> = runs
            .into_iter()
            .filter(|r| (LAUGH_BURST_MIN_MS..=LAUGH_BURST_MAX_MS).contains(&(r.end - r.start)))
            .collect();
        if bursts.len() < LAUGH_BURSTS {
            return false;
        }
        let span = bursts.last().unwrap().end - bursts.first().unwrap().start;
        if !(LAUGH_SPAN_MIN_MS..=LAUGH_SPAN_MAX_MS).contains(&span) {
            return false;
        }
        bursts.windows(2).all(|w| {
            let gap = w[1].start - w[0].end;
            (LAUGH_GAP_MIN_MS..=LAUGH_GAP_MAX_MS).contains(&gap)
        })
    }
}

/// The two person tracks (microphone and the voice call's mix). The game's own audio is not a
/// person and is never analysed.
#[derive(Debug)]
pub struct AutoClipper {
    laugh: bool,
    shout: bool,
    mic: Analyzer,
    voice: Analyzer,
    saves: u32,
    last_save_us: Option<i64>,
}

impl AutoClipper {
    pub fn new(laugh: bool, shout: bool) -> Self {
        Self {
            laugh,
            shout,
            mic: Analyzer::default(),
            voice: Analyzer::default(),
            saves: 0,
            last_save_us: None,
        }
    }

    /// The switches of the settings page ("Risadas" / "Gritos").
    pub fn set_kinds(&mut self, laugh: bool, shout: bool) {
        self.laugh = laugh;
        self.shout = shout;
    }

    /// Feeds one block of a track. Returns the highlight the block completed, if any.
    pub fn push(&mut self, track: AudioTrackKind, pcm: &[i16], ts_us: i64) -> Option<Highlight> {
        let analyzer = match track {
            AudioTrackKind::Mic => &mut self.mic,
            AudioTrackKind::Voice => &mut self.voice,
            AudioTrackKind::App => return None,
        };
        let hit = analyzer.push(pcm, ts_us)?;
        match hit.kind {
            SignalKind::Laughter if !self.laugh => None,
            SignalKind::Shouting if !self.shout => None,
            _ => Some(hit),
        }
    }

    /// The service may save now: enough ring, under the session cap, outside the cooldown.
    pub fn can_save(&self, ts_us: i64, buffered_ms: u64) -> bool {
        buffered_ms >= AUTO_MIN_BUFFER_MS
            && self.saves < AUTO_MAX_PER_SESSION
            && self
                .last_save_us
                .is_none_or(|t| ts_us - t >= AUTO_COOLDOWN_US)
    }

    /// The save landed on disk: start the cooldown and count the session.
    pub fn note_saved(&mut self, ts_us: i64) {
        self.saves += 1;
        self.last_save_us = Some(ts_us);
    }

    /// Automatic clips written by this session (the recap).
    pub fn saved(&self) -> u32 {
        self.saves
    }
}

fn db_fs(pcm: &[i16]) -> f32 {
    let sum: f64 = pcm.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
    let rms = (sum / pcm.len() as f64).sqrt();
    if rms <= 1.0 {
        return -100.0;
    }
    (20.0 * (rms / 32_768.0).log10()) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Alternating samples at a level: a square wave whose RMS is the requested dBFS.
    fn tone(db: f32, ms: u32) -> Vec<i16> {
        let amp = 32_767.0 * 10f32.powf(db / 20.0);
        let frames = (SAMPLE_RATE * ms as f32 / 1000.0) as usize;
        let mut v = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let s = if i % 2 == 0 { amp } else { -amp } as i16;
            v.push(s);
            v.push(s);
        }
        v
    }

    /// Feeds `ms` of audio in 10 ms blocks (the callbacks' own size).
    fn feed(
        clip: &mut AutoClipper,
        track: AudioTrackKind,
        db: f32,
        ms: u32,
        ts_us: &mut i64,
    ) -> Option<Highlight> {
        let mut hit = None;
        let mut sent = 0;
        while sent < ms {
            let n = (ms - sent).min(10);
            if let Some(h) = clip.push(track, &tone(db, n), *ts_us) {
                hit = Some(h);
            }
            *ts_us += i64::from(n) * 1_000;
            sent += n;
        }
        hit
    }

    fn laugh_at(clip: &mut AutoClipper, ts_us: &mut i64) -> Option<Highlight> {
        let mut hit = None;
        for _ in 0..5 {
            if let Some(h) = feed(clip, AudioTrackKind::Voice, -18.0, 140, ts_us) {
                hit = Some(h);
            }
            feed(clip, AudioTrackKind::Voice, -100.0, 90, ts_us);
        }
        hit
    }

    #[test]
    fn silence_and_normal_speech_do_not_trigger() {
        let mut clip = AutoClipper::new(true, true);
        let mut ts = 0;
        feed(&mut clip, AudioTrackKind::Mic, -100.0, 3_000, &mut ts);
        assert_eq!(ts, 3_000_000);
        assert!(feed(&mut clip, AudioTrackKind::Mic, -30.0, 5_000, &mut ts).is_none());
        // A steady loud voice below the shout threshold is a highlight only through its content.
        assert!(feed(&mut clip, AudioTrackKind::Voice, -16.0, 3_000, &mut ts).is_none());
    }

    #[test]
    fn laughter_bursts_trigger() {
        let mut clip = AutoClipper::new(true, true);
        let mut ts = 0;
        let hit = laugh_at(&mut clip, &mut ts);
        assert_eq!(hit.map(|h| h.kind), Some(SignalKind::Laughter));
    }

    #[test]
    fn a_sustained_shout_triggers() {
        let mut clip = AutoClipper::new(true, true);
        let mut ts = 0;
        feed(&mut clip, AudioTrackKind::Voice, -30.0, 1_000, &mut ts);
        let hit = feed(&mut clip, AudioTrackKind::Mic, -6.0, 700, &mut ts);
        assert_eq!(hit.map(|h| h.kind), Some(SignalKind::Shouting));
    }

    #[test]
    fn the_application_track_is_ignored() {
        let mut clip = AutoClipper::new(true, true);
        let mut ts = 0;
        for _ in 0..5 {
            assert!(feed(&mut clip, AudioTrackKind::App, -18.0, 140, &mut ts).is_none());
            feed(&mut clip, AudioTrackKind::App, -100.0, 90, &mut ts);
        }
        assert!(feed(&mut clip, AudioTrackKind::App, -6.0, 800, &mut ts).is_none());
    }

    #[test]
    fn the_switches_turn_each_kind_off() {
        let mut only_shout = AutoClipper::new(false, true);
        let mut ts = 0;
        assert!(laugh_at(&mut only_shout, &mut ts).is_none());
        let hit = feed(&mut only_shout, AudioTrackKind::Mic, -6.0, 700, &mut ts);
        assert_eq!(hit.map(|h| h.kind), Some(SignalKind::Shouting));

        let mut only_laugh = AutoClipper::new(true, false);
        let mut ts = 0;
        assert!(feed(&mut only_laugh, AudioTrackKind::Mic, -6.0, 700, &mut ts).is_none());
        assert!(laugh_at(&mut only_laugh, &mut ts).is_some());
    }

    /// Ten minutes of speech with one laugh a minute: ten candidates, no false positives.
    #[test]
    fn ten_minutes_of_speech_with_laughs_is_coherent() {
        let mut clip = AutoClipper::new(true, true);
        let mut ts = 0;
        let mut hits = 0;
        for second in 0..600 {
            if second % 60 == 30 {
                if laugh_at(&mut clip, &mut ts).is_some() {
                    hits += 1;
                }
            } else {
                // "Speech": a level that goes up and down slowly, well under the shout threshold.
                let db = if second % 2 == 0 { -28.0 } else { -22.0 };
                feed(&mut clip, AudioTrackKind::Mic, db, 1_000, &mut ts);
            }
        }
        assert_eq!(hits, 10, "one candidate per laugh");
        // Ten laughs of 1.15 s replace ten seconds of speech: the fed timeline is a little past
        // the ten minutes the loop names.
        assert_eq!(ts, 601_500_000);
    }

    #[test]
    fn the_cap_and_the_cooldown_hold_inside_a_session() {
        let mut clip = AutoClipper::new(true, true);
        assert!(!clip.can_save(0, 1_000), "a short ring is not saved");
        assert!(clip.can_save(0, 3_000));
        clip.note_saved(0);
        assert!(!clip.can_save(10_000_000, 30_000), "too soon");
        assert!(clip.can_save(AUTO_COOLDOWN_US, 30_000));
        clip.note_saved(AUTO_COOLDOWN_US);
        for i in 2..AUTO_MAX_PER_SESSION {
            let ts = i64::from(i) * AUTO_COOLDOWN_US;
            assert!(clip.can_save(ts, 30_000));
            clip.note_saved(ts);
        }
        assert_eq!(clip.saved(), AUTO_MAX_PER_SESSION);
        assert!(
            !clip.can_save(AUTO_COOLDOWN_US * 100, 30_000),
            "the session cap"
        );
    }
}
