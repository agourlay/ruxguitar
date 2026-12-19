use super::channels::{PERCUSSION_CHANNEL, allocate_channels};
use super::{METRONOME_KEYS, METRONOME_VELOCITY, MeasureContext, MidiBuilder, Output, Span};
use crate::audio::midi_event::{EventSource, MidiEvent, MidiEventType};
use crate::audio::playback_order::{PlaybackTimeline, playback_tick};
use crate::parser::model::{MeasureHeader, MidiChannel, Song, Track};

const METRONOME_CHANNEL: i32 = PERCUSSION_CHANNEL as i32;
impl MidiBuilder {
    pub const fn new() -> Self {
        Self { events: Vec::new() }
    }

    /// Parse song and record events, computing playback order internally.
    #[cfg(test)]
    pub fn build_for_song(self, song: &Song) -> Vec<MidiEvent> {
        self.build_for_timeline(song, &PlaybackTimeline::new(&song.measure_headers))
    }

    pub fn build_for_timeline(
        mut self,
        song: &Song,
        timeline: &PlaybackTimeline,
    ) -> Vec<MidiEvent> {
        let playback_order = &timeline.order;
        let mut tempos = timeline.tempo_changes(song.tempo.value).peekable();
        let track_channels = allocate_channels(song);
        for (track_id, track) in song.tracks.iter().enumerate() {
            log::debug!("building events for track {track_id}");
            let Some(midi_channel) = &track_channels[track_id] else {
                continue;
            };
            let Ok(track_id) = u8::try_from(track_id) else {
                log::warn!("Track {track_id} exceeds the 256 MIDI track limit");
                continue;
            };
            self.add_track_events(
                track_id,
                track,
                &song.measure_headers,
                playback_order,
                midi_channel,
                &mut tempos,
            );
        }
        // A score without a playable track still has a metronome.
        for (tick, bpm) in tempos {
            self.add_tempo_change(tick, bpm);
        }
        self.add_metronome_events(&song.measure_headers, playback_order);
        self.sort_events();
        self.events
    }

    /// Order the events by tick, the note-offs of a tick before the rest of
    /// it. A note is always released after it starts, so a note-off belongs
    /// to an earlier note: played after a note-on of the same key and tick,
    /// as when a voice starts the note another voice ends, it would cut the
    /// new note short.
    pub(super) fn sort_events(&mut self) {
        self.events.sort_by_key(|event| {
            let releases = matches!(event.event, MidiEventType::NoteOff(_, _));
            (event.tick, !releases)
        });
    }

    /// One percussion click per beat of every played measure, like
    /// TuxGuitar's `addMetronome`; playback gates them on the toggle.
    fn add_metronome_events(
        &mut self,
        measure_headers: &[MeasureHeader],
        playback_order: &[(usize, i64)],
    ) {
        let output = Output {
            source: EventSource::Metronome,
            channel_id: METRONOME_CHANNEL,
            effect_channel_id: METRONOME_CHANNEL,
            percussion: true,
            bend_mode: false,
        };
        for (measure_index, tick_offset) in playback_order {
            let header = &measure_headers[*measure_index];
            let length = header.time_signature.denominator.time();
            let mut start = header.start;
            for _ in 1..=header.time_signature.numerator {
                let tick = playback_tick(start, *tick_offset);
                for key in METRONOME_KEYS {
                    let span = Span {
                        start: tick,
                        duration: length,
                    };
                    self.add_note(output, key, span, METRONOME_VELOCITY);
                }
                start += length;
            }
        }
    }

    fn add_track_events(
        &mut self,
        track_id: u8,
        track: &Track,
        measure_headers: &[MeasureHeader],
        playback_order: &[(usize, i64)],
        midi_channel: &MidiChannel,
        tempos: &mut std::iter::Peekable<impl Iterator<Item = (u32, u32)>>,
    ) {
        // add MIDI control events for the track channels
        self.add_track_channel_midi_control(track_id, midi_channel);

        assert_eq!(track.measures.len(), measure_headers.len());
        for (playback_index, (measure_index, tick_offset)) in playback_order.iter().enumerate() {
            let measure = &track.measures[*measure_index];
            let header = &measure_headers[*measure_index];

            // Drain the global tempo map once, between the preceding
            // measure's pitch resets and this measure's attacks.
            let end = playback_tick(header.start, *tick_offset).saturating_add(header.length());
            while let Some((tick, bpm)) = tempos.next_if(|&(tick, _)| tick < end) {
                self.add_tempo_change(tick, bpm);
            }

            // record event count to shift new events by tick_offset
            let event_start = self.events.len();
            let context = MeasureContext {
                track_id,
                track,
                header,
                midi_channel,
                playback_order,
                playback_index,
            };
            self.add_beat_events(&context, measure);
            // shift events generated for this measure by tick_offset
            if *tick_offset != 0 {
                for event in &mut self.events[event_start..] {
                    event.tick = playback_tick(event.tick, *tick_offset);
                }
            }
        }
    }

    pub(super) fn add_note(&mut self, output: Output, key: i32, span: Span, velocity: i16) {
        // clamp like TuxGuitar: harmonics can push the key past the MIDI
        // range, and the synthesizer silently drops out-of-range keys
        let key = key.clamp(0, 127);
        let channel = output.note_channel();
        self.add_event(MidiEvent::new_note_on(
            span.start,
            output.source,
            key,
            velocity,
            channel,
        ));
        // always release the key, at least a tick later: a note left without
        // a duration (e.g. one an on-beat grace note took all the time of)
        // would otherwise ring until a later note-off on the same key and
        // channel, which may never come on a track's effect channel
        let end = span.end().max(span.start + 1);
        self.add_event(MidiEvent::new_note_off(end, output.source, key, channel));
    }

    fn add_tempo_change(&mut self, tick: u32, tempo: u32) {
        self.add_event(MidiEvent::new_tempo_change(tick, tempo));
    }

    pub(super) fn add_event(&mut self, event: MidiEvent) {
        self.events.push(event);
    }
}
