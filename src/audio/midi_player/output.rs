//! RustySynth addresses voices by channel and key. Several tracks (including
//! the metronome and percussion) can share both.

use crate::audio::midi_builder::{CC_EXPRESSION, MAX_CHANNELS};
use crate::audio::midi_event::{EventSource, FIRST_TICK, MidiEvent, MidiEventType};
use crate::audio::midi_player_params::{MidiPlayerParams, TrackSet};
use rustysynth::Synthesizer;

#[derive(Clone)]
struct Channel {
    keys: [TrackSet; 128],
    bend: Option<EventSource>,
    expression: Option<EventSource>,
}

impl Channel {
    const EMPTY: Self = Self {
        keys: [TrackSet::EMPTY; 128],
        bend: None,
        expression: None,
    };
}

pub(super) struct MidiOutput {
    pub synth: Synthesizer,
    channels: Vec<Channel>,
    audible: TrackSet,
}

impl MidiOutput {
    pub fn new(synth: Synthesizer) -> Self {
        Self {
            synth,
            channels: vec![Channel::EMPTY; usize::from(MAX_CHANNELS)],
            audible: TrackSet::EMPTY,
        }
    }

    /// Seeking, stopping and looping discard the same state together.
    pub fn silence(&mut self) {
        self.synth.note_off_all(false);
        self.synth.reset_all_controllers();
        self.channels.fill(Channel::EMPTY);
    }

    /// Apply a mix change at the buffer boundary, even during a long note.
    /// Reset only the controllers that the newly inaudible tracks last wrote.
    pub fn set_audible(&mut self, audible: TrackSet) {
        if self.audible == audible {
            return;
        }
        self.audible = audible;
        for (index, channel) in self.channels.iter_mut().enumerate() {
            let id = index as i32;
            for (key, owners) in channel.keys.iter_mut().enumerate() {
                if *owners != TrackSet::EMPTY {
                    owners.retain(&audible);
                    if *owners == TrackSet::EMPTY {
                        self.synth.note_off(id, key as i32);
                    }
                }
            }
            if channel.bend.is_some_and(|track| !audible.contains(track)) {
                self.synth.process_midi_message(id, 0xE0, 0, 64);
                channel.bend = None;
            }
            if channel
                .expression
                .is_some_and(|track| !audible.contains(track))
            {
                self.synth
                    .process_midi_message(id, 0xB0, CC_EXPRESSION, 127);
                channel.expression = None;
            }
        }
    }

    pub fn send(&mut self, event: &MidiEvent, params: &MidiPlayerParams) {
        let track = event.source;
        // Channel setup must survive an initially muted track.
        if !self.audible.contains(track) && !(event.tick == FIRST_TICK && event.is_midi_message()) {
            return;
        }
        log::debug!("[{}] source {track:?}: {:?}", event.tick, event.event);
        match event.event {
            MidiEventType::NoteOn(channel, key, velocity) if velocity > 0 => {
                self.channels[channel as usize].keys[key as usize].set(track, true);
                self.synth.note_on(channel, key, i32::from(velocity));
            }
            MidiEventType::NoteOff(channel, key) | MidiEventType::NoteOn(channel, key, _) => {
                let owners = &mut self.channels[channel as usize].keys[key as usize];
                // An unmatched release can also arrive after unmuting or seeking.
                if owners.contains(track) {
                    owners.set(track, false);
                    if *owners == TrackSet::EMPTY {
                        self.synth.note_off(channel, key);
                    }
                }
            }
            MidiEventType::MidiMessage(channel, command, data1, data2) => {
                let state = &mut self.channels[channel as usize];
                // A reset can arrive after unmuting, when a different track
                // has already taken over this channel's controller.
                match (command, data1, data2) {
                    (0xE0, 0, 64) if state.bend.is_some_and(|owner| owner != track) => return,
                    (0xE0, 0, 64) => state.bend = None,
                    (0xE0, _, _) => state.bend = Some(track),
                    (0xB0, CC_EXPRESSION, 127)
                        if state.expression.is_some_and(|owner| owner != track) =>
                    {
                        return;
                    }
                    (0xB0, CC_EXPRESSION, 127) => state.expression = None,
                    (0xB0, CC_EXPRESSION, _) => state.expression = Some(track),
                    _ => {}
                }
                self.synth
                    .process_midi_message(channel, command, data1, data2);
            }
            MidiEventType::TempoChange(tempo) => params.set_tempo(tempo),
        }
    }
}
