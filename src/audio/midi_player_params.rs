use super::midi_sequencer::TickRate;
use crate::audio::midi_event::EventSource;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

const WORDS: usize = 256 / 64;

/// Every file track and the click can hold a key independently.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct TrackSet {
    tracks: [u64; WORDS],
    metronome: bool,
}

impl TrackSet {
    pub const EMPTY: Self = Self {
        tracks: [0; WORDS],
        metronome: false,
    };

    pub fn contains(&self, source: EventSource) -> bool {
        match source {
            EventSource::Global => true,
            EventSource::Metronome => self.metronome,
            EventSource::Track(id) => self.tracks[usize::from(id / 64)] & (1 << (id % 64)) != 0,
        }
    }

    pub fn set(&mut self, source: EventSource, active: bool) {
        match source {
            EventSource::Global => {}
            EventSource::Metronome => self.metronome = active,
            EventSource::Track(id) => {
                let word = &mut self.tracks[usize::from(id / 64)];
                let bit = 1 << (id % 64);
                if active {
                    *word |= bit;
                } else {
                    *word &= !bit;
                }
            }
        }
    }

    pub fn retain(&mut self, other: &Self) {
        for (word, mask) in self.tracks.iter_mut().zip(other.tracks) {
            *word &= mask;
        }
        self.metronome &= other.metronome;
    }
}

#[derive(Default)]
struct TrackMask([AtomicU64; WORDS]);

impl TrackMask {
    fn toggle(&self, id: usize) {
        if let Some(word) = self.0.get(id / 64) {
            word.fetch_xor(1 << (id % 64), Ordering::Relaxed);
        }
    }

    fn contains(&self, id: usize) -> bool {
        self.0
            .get(id / 64)
            .is_some_and(|word| word.load(Ordering::Relaxed) & (1 << (id % 64)) != 0)
    }

    fn snapshot(&self) -> [u64; WORDS] {
        self.0.each_ref().map(|word| word.load(Ordering::Relaxed))
    }
}

/// Playback parameters shared lock-free between UI and audio callback.
pub struct MidiPlayerParams {
    tempo: AtomicU32,
    tempo_percentage: AtomicU32,
    /// Bit per soloed track; when zero, no solo filtering.
    solo_mask: TrackMask,
    mute_mask: TrackMask, // bit per muted track id
    metronome: AtomicBool,
    count_in: AtomicBool,
    finished: AtomicBool, // the sequence ran past its last event
    // pending count-in request: total ticks (high) | beat ticks (low), 0 = none
    count_in_request: AtomicU64,
    master_volume: AtomicU32, // f32 bits
}

impl MidiPlayerParams {
    pub fn new(tempo: u32, tempo_percentage: u32) -> Self {
        Self {
            tempo: AtomicU32::new(tempo),
            tempo_percentage: AtomicU32::new(tempo_percentage),
            solo_mask: TrackMask::default(),
            mute_mask: TrackMask::default(),
            metronome: AtomicBool::new(false),
            count_in: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            count_in_request: AtomicU64::new(0),
            master_volume: AtomicU32::new(1.0_f32.to_bits()),
        }
    }

    pub fn metronome_enabled(&self) -> bool {
        self.metronome.load(Ordering::Relaxed)
    }

    pub fn set_metronome(&self, enabled: bool) {
        self.metronome.store(enabled, Ordering::Relaxed);
    }

    /// Whether playback has run past the last event of the sequence.
    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Relaxed)
    }

    pub fn set_finished(&self, finished: bool) {
        self.finished.store(finished, Ordering::Relaxed);
    }

    pub fn count_in_enabled(&self) -> bool {
        self.count_in.load(Ordering::Relaxed)
    }

    pub fn set_count_in(&self, enabled: bool) {
        self.count_in.store(enabled, Ordering::Relaxed);
    }

    /// Ask the audio callback to click through a measure before playing.
    pub fn request_count_in(&self, total_ticks: u32, beat_ticks: u32) {
        let packed = (u64::from(total_ticks) << 32) | u64::from(beat_ticks);
        self.count_in_request.store(packed, Ordering::Relaxed);
    }

    /// Take the pending count-in request, if any: `(total ticks, beat ticks)`.
    pub fn take_count_in_request(&self) -> Option<(u32, u32)> {
        match self.count_in_request.swap(0, Ordering::Relaxed) {
            0 => None,
            packed => Some(((packed >> 32) as u32, packed as u32)),
        }
    }

    pub fn toggle_track_mute(&self, track_id: usize) {
        self.mute_mask.toggle(track_id);
    }
    pub fn is_track_muted(&self, track_id: usize) -> bool {
        self.mute_mask.contains(track_id)
    }
    pub fn toggle_track_solo(&self, track_id: usize) {
        self.solo_mask.toggle(track_id);
    }
    pub fn is_track_solo(&self, track_id: usize) -> bool {
        self.solo_mask.contains(track_id)
    }

    /// Mute wins over solo. Only the metronome toggle controls the click.
    pub fn audible_tracks(&self) -> TrackSet {
        let solo = self.solo_mask.snapshot();
        let muted = self.mute_mask.snapshot();
        let all = solo == [0; WORDS];
        TrackSet {
            tracks: std::array::from_fn(|i| (if all { u64::MAX } else { solo[i] }) & !muted[i]),
            metronome: self.metronome_enabled(),
        }
    }

    pub fn is_track_audible(&self, track_id: usize) -> bool {
        u8::try_from(track_id)
            .is_ok_and(|track| self.audible_tracks().contains(EventSource::Track(track)))
    }

    pub fn master_volume(&self) -> f32 {
        f32::from_bits(self.master_volume.load(Ordering::Relaxed))
    }

    pub fn set_master_volume(&self, volume: f32) {
        self.master_volume
            .store(volume.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn tick_rate(&self, sample_rate: u32) -> TickRate {
        // A zero rate would freeze playback before the next tempo event.
        TickRate::scaled(
            self.tempo.load(Ordering::Relaxed).max(1),
            self.tempo_percentage.load(Ordering::Relaxed).max(1),
            sample_rate,
        )
    }

    #[cfg(test)]
    pub fn adjusted_tempo(&self) -> u32 {
        (self.tick_rate(1).ticks_for_frames(60) / f64::from(crate::parser::model::QUARTER_TIME))
            as u32
    }

    pub fn set_tempo(&self, tempo: u32) {
        self.tempo.store(tempo, Ordering::Relaxed);
    }

    pub fn set_tempo_percentage(&self, tempo_percentage: u32) {
        self.tempo_percentage
            .store(tempo_percentage, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> MidiPlayerParams {
        MidiPlayerParams::new(120, 100)
    }

    #[test]
    fn the_tempo_follows_its_percentage() {
        let params = params();
        assert_eq!(params.adjusted_tempo(), 120);
        params.set_tempo_percentage(50);
        assert_eq!(params.adjusted_tempo(), 60);
        params.set_tempo(200);
        assert_eq!(params.adjusted_tempo(), 100);
    }

    #[test]
    fn reduced_speed_preserves_fractional_bpm() {
        let params = MidiPlayerParams::new(121, 50);
        assert_eq!(params.tick_rate(48_000).ticks_for_frames(48_000), 968.0);
    }

    #[test]
    fn the_tempo_never_reaches_zero() {
        let params = params();
        params.set_tempo(0);
        assert_eq!(params.adjusted_tempo(), 1);
    }

    #[test]
    fn mute_wins_over_solo() {
        let params = params();
        assert!(params.is_track_audible(0) && params.is_track_audible(1));
        params.toggle_track_solo(1);
        assert!(!params.is_track_audible(0));
        assert!(params.is_track_audible(1));
        params.toggle_track_mute(1);
        assert!(!params.is_track_audible(1));
        params.toggle_track_mute(1);
        params.toggle_track_solo(1);
        assert!(params.is_track_audible(0) && params.is_track_audible(1));
    }

    #[test]
    fn several_tracks_can_be_soloed_at_once() {
        let params = params();
        params.toggle_track_solo(0);
        params.toggle_track_solo(2);
        assert!(params.is_track_audible(0));
        assert!(!params.is_track_audible(1));
        assert!(params.is_track_audible(2));
        params.toggle_track_solo(0);
        assert!(!params.is_track_audible(0));
        assert!(params.is_track_audible(2));
    }

    #[test]
    fn high_tracks_and_the_click_are_independent() {
        let params = params();
        params.toggle_track_mute(64);
        assert!(params.is_track_muted(64));
        params.toggle_track_solo(255);
        assert!(params.is_track_audible(255));
        assert!(!params.is_track_audible(0));
        assert!(!params.audible_tracks().contains(EventSource::Metronome));
        params.set_metronome(true);
        params.toggle_track_mute(255);
        assert!(!params.is_track_audible(255));
        assert!(params.audible_tracks().contains(EventSource::Metronome));
        assert!(params.audible_tracks().contains(EventSource::Global));
    }

    #[test]
    fn a_count_in_request_is_taken_once() {
        let params = params();
        assert_eq!(params.take_count_in_request(), None);
        params.request_count_in(3840, 960);
        assert_eq!(params.take_count_in_request(), Some((3840, 960)));
        assert_eq!(params.take_count_in_request(), None);
    }

    #[test]
    fn the_master_volume_is_clamped() {
        let params = params();
        params.set_master_volume(1.5);
        assert_eq!(params.master_volume(), 1.0);
        params.set_master_volume(-1.0);
        assert_eq!(params.master_volume(), 0.0);
        params.set_master_volume(0.25);
        assert_eq!(params.master_volume(), 0.25);
    }
}
