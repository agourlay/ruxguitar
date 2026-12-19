//! Port of TuxGuitar's MIDI sequence parser.

mod builder;
mod channels;
mod effects;
mod pitch;
mod schedule;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod unit_tests;

use crate::audio::midi_event::{EventSource, MidiEvent};
use crate::parser::model::{MeasureHeader, MidiChannel, Track};

/// Coarse expression controller, also reset when muting a track.
pub const CC_EXPRESSION: i32 = 0x0B;
/// The synthesizer's channel count.
pub const MAX_CHANNELS: u8 = 16;

/// Claves layered with both woodblocks: a woody metronome tock. A single
/// key is too quiet in TimGM6mb to cut through the mix, and the side
/// stick (TuxGuitar's choice) sounds like a drum hit.
pub const METRONOME_KEYS: [i32; 3] = [75, 76, 77];
pub const METRONOME_VELOCITY: i16 = 127;

pub struct MidiBuilder {
    events: Vec<MidiEvent>,
}

/// Where events go: the track they belong to, and the MIDI channels it plays on.
#[derive(Debug, Clone, Copy)]
struct Output {
    source: EventSource,
    channel_id: i32,
    /// The track's second channel, for notes that bend the pitch wheel, so
    /// that they don't bend the other notes ringing on the main channel. Like
    /// TuxGuitar's `GMChannel`, it gets the same setup as the main channel.
    effect_channel_id: i32,
    /// Whether the channel plays drums, which take no pitch effects.
    percussion: bool,
    /// Whether the notes being played go to the effect channel.
    bend_mode: bool,
}

impl Output {
    fn for_channel(track_id: u8, midi_channel: &MidiChannel) -> Self {
        Self {
            source: EventSource::Track(track_id),
            channel_id: i32::from(midi_channel.channel_id),
            effect_channel_id: i32::from(midi_channel.effect_channel_id),
            percussion: midi_channel.is_percussion(),
            bend_mode: false,
        }
    }

    const fn note_channel(self) -> i32 {
        if self.bend_mode {
            self.effect_channel_id
        } else {
            self.channel_id
        }
    }

    /// The channels that control changes and programs go to.
    fn setup_channels(self) -> impl Iterator<Item = i32> {
        let effect = (self.effect_channel_id != self.channel_id).then_some(self.effect_channel_id);
        std::iter::once(self.channel_id).chain(effect)
    }
}

/// When a note sounds, in ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Span {
    start: u32,
    duration: u32,
}

impl Span {
    const fn end(self) -> u32 {
        self.start + self.duration
    }
}

/// A measure of a track being turned into events, and where it sits in
/// the playback order.
struct MeasureContext<'a> {
    track_id: u8,
    track: &'a Track,
    header: &'a MeasureHeader,
    midi_channel: &'a MidiChannel,
    playback_order: &'a [(usize, i64)],
    playback_index: usize,
}
