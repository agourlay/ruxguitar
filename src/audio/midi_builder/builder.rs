//! Port of TuxGuitar's `MidiSequenceParser.java`.

use crate::audio::midi_event::{FIRST_TICK, MidiEvent, MidiEventType};
use crate::audio::playback_order::playback_tick;
use crate::parser::song_parser::{
    Beat, BendEffect, BendPoint, GraceEffect, HarmonicEffect, HarmonicType, MIN_VELOCITY, Measure,
    MeasureHeader, MidiChannel, NATURAL_FREQUENCIES, Note, NoteType, QUARTER_TIME, SEMITONE_LENGTH,
    SlideType, Song, Track, TremoloBarEffect, VELOCITY_INCREMENT,
};
use std::rc::Rc;

#[cfg(test)]
use crate::audio::playback_order::compute_playback_order;

use super::effects::{
    DEFAULT_DURATION_DEAD, TripletAdjustment, apply_duration_effect, apply_static_duration,
    apply_triplet_feel, apply_velocity_effect, compute_stroke_offsets, next_note_on_string,
    previous_note_on_string,
};

const DEFAULT_BEND: f32 = 64.0;
const DEFAULT_BEND_SEMI_TONE: f32 = 2.75;
/// How far a slide into or out of a note travels, in semitones.
const SLIDE_IN_OUT_SEMITONES: i32 = 6;
/// The longest a slide into or out of a note takes: a sixteenth.
const SLIDE_IN_OUT_MAX_LENGTH: u32 = QUARTER_TIME / 4;
/// The pitch wheel moves every this many ticks while sliding in or out.
const SLIDE_IN_OUT_STEP: u32 = QUARTER_TIME / 32;

// MIDI control change numbers. The coarse (MSB) controllers are the ones that
// matter here: their LSB counterparts leave the coarse byte at its default,
// which silently ignores the setting.
const CC_BANK_SELECT: i32 = 0x00;
const CC_VOLUME: i32 = 0x07;
const CC_PAN: i32 = 0x0A;
pub const CC_EXPRESSION: i32 = 0x0B;
const CC_REVERB: i32 = 0x5B;
const CC_CHORUS: i32 = 0x5D;

/// Pseudo track id carried by metronome events, so playback can gate them
/// on the metronome toggle instead of the regular mute/solo filtering.
pub const METRONOME_TRACK: u8 = u8::MAX;
/// Claves layered with both woodblocks: a woody metronome tock. A single
/// key is too quiet in TimGM6mb to cut through the mix, and the side
/// stick (TuxGuitar's choice) sounds like a drum hit.
pub const METRONOME_KEYS: [i32; 3] = [75, 76, 77];
const PERCUSSION_CHANNEL: u8 = 9;
const METRONOME_CHANNEL: i32 = PERCUSSION_CHANNEL as i32;
/// The synthesizer's channel count.
pub const MAX_CHANNELS: u8 = 16;
pub const METRONOME_VELOCITY: i16 = 127;

pub struct MidiBuilder {
    events: Vec<MidiEvent>,
}

/// Where events go: the track they belong to, and the MIDI channels it plays on.
#[derive(Debug, Clone, Copy)]
struct Output {
    track_id: usize,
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
    fn for_channel(track_id: usize, midi_channel: &MidiChannel) -> Self {
        Self {
            track_id,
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
pub(super) struct MeasureContext<'a> {
    pub(super) track_id: usize,
    pub(super) track: &'a Track,
    pub(super) header: &'a MeasureHeader,
    pub(super) midi_channel: &'a MidiChannel,
    pub(super) playback_order: &'a [(usize, i64)],
    pub(super) playback_index: usize,
}

impl MidiBuilder {
    pub const fn new() -> Self {
        Self { events: Vec::new() }
    }

    /// Parse song and record events, computing playback order internally.
    #[cfg(test)]
    pub fn build_for_song(self, song: &Rc<Song>) -> Vec<MidiEvent> {
        let playback_order = compute_playback_order(&song.measure_headers);
        self.build_for_song_with_order(song, &playback_order)
    }

    /// Parse song and record events using a pre-computed playback order.
    pub fn build_for_song_with_order(
        mut self,
        song: &Rc<Song>,
        playback_order: &[(usize, i64)],
    ) -> Vec<MidiEvent> {
        let mut track_channels: Vec<Option<MidiChannel>> = song
            .tracks
            .iter()
            .enumerate()
            .map(|(track_id, track)| track_midi_channel(song, track_id, track))
            .collect();
        route_main_channels(track_channels.iter_mut().flatten());
        route_effect_channels(track_channels.iter_mut().flatten());
        for (track_id, track) in song.tracks.iter().enumerate() {
            log::debug!("building events for track {track_id}");
            let Some(midi_channel) = &track_channels[track_id] else {
                continue;
            };
            self.add_track_events(
                song.tempo.value,
                track_id,
                track,
                &song.measure_headers,
                playback_order,
                midi_channel,
            );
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
    fn sort_events(&mut self) {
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
            track_id: usize::from(METRONOME_TRACK),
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
        song_tempo: u32,
        track_id: usize,
        track: &Track,
        measure_headers: &[MeasureHeader],
        playback_order: &[(usize, i64)],
        midi_channel: &MidiChannel,
    ) {
        // add MIDI control events for the track channels
        self.add_track_channel_midi_control(track_id, midi_channel);

        let mut prev_tempo = song_tempo;
        assert_eq!(track.measures.len(), measure_headers.len());
        for (playback_index, (measure_index, tick_offset)) in playback_order.iter().enumerate() {
            let measure = &track.measures[*measure_index];
            let header = &measure_headers[*measure_index];

            // add song info events once for all tracks
            if track_id == 0 {
                // change tempo if necessary
                let measure_tempo = header.tempo.value;
                if measure_tempo != prev_tempo {
                    let tick = playback_tick(header.start, *tick_offset);
                    self.add_tempo_change(tick, measure_tempo);
                    prev_tempo = measure_tempo;
                }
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

    fn add_beat_events(&mut self, context: &MeasureContext, measure: &Measure) {
        for (voice_id, voice) in measure.voices.iter().enumerate() {
            let beats = &voice.beats;
            for (beat_id, beat) in beats.iter().enumerate() {
                if beat.empty || beat.notes.is_empty() {
                    continue;
                }
                // extract surrounding beats
                let previous_beat = if beat_id == 0 {
                    None
                } else {
                    beats.get(beat_id - 1)
                };
                let next_beat = beats.get(beat_id + 1).or_else(|| {
                    // check the same voice in the next measure if it was the last beat
                    context
                        .track
                        .measures
                        .get(voice.measure_index as usize + 1)
                        .and_then(|next_measure| next_measure.voices.get(voice_id))
                        .and_then(|next_voice| next_voice.beats.first())
                });
                // apply triplet feel adjustment to beat timing
                let triplet_adj =
                    apply_triplet_feel(beat, previous_beat, next_beat, context.header.triplet_feel);
                self.add_notes(context, voice_id, beat_id, beat, triplet_adj);
            }
        }
    }

    fn add_notes(
        &mut self,
        context: &MeasureContext,
        voice_id: usize,
        beat_id: usize,
        beat: &Beat,
        triplet_adj: TripletAdjustment,
    ) {
        let MeasureContext {
            track_id,
            track,
            header,
            midi_channel,
            playback_order,
            playback_index,
        } = *context;
        let output = Output::for_channel(track_id, midi_channel);
        let strings = &track.strings;
        let tempo = header.tempo.value;
        let beat_duration = triplet_adj.duration;
        let stroke = &beat.effect.stroke;
        // like TuxGuitar, the strum speed follows the written duration, not
        // the one the triplet feel gives the beat
        let stroke_increment = stroke.increment_for_duration(beat.duration.time());
        // pre-compute per-string stroke offsets (only for strings with non-tied notes)
        let stroke_offsets = compute_stroke_offsets(beat, stroke_increment, strings.len());
        for note in &beat.notes {
            if note.kind != NoteType::Tie {
                // skip notes referencing a string the track does not have
                let Some(&(_, string_tuning)) = usize::try_from(note.string)
                    .ok()
                    .and_then(|s| s.checked_sub(1))
                    .and_then(|s| strings.get(s))
                else {
                    log::warn!("invalid string {} for track {track_id}", note.string);
                    continue;
                };

                // apply effects on duration
                let duration =
                    apply_duration_effect(context, voice_id, beat_id, note, beat_duration);
                // note starts on beat (adjusted for triplet feel); degenerate
                // durations (e.g. corrupt tuplet ratios) would emit a NoteOn
                // without NoteOff
                let mut span = Span {
                    start: triplet_adj.start,
                    duration: duration.max(1),
                };

                // apply stroke effect: stagger note start times across strings
                let stroke_offset = stroke_offsets[note.string as usize - 1];
                if stroke_offset > 0 {
                    span.start += stroke_offset;
                    // like TuxGuitar, keep the full duration when the offset would
                    // consume it: a zero duration emits a NoteOn without NoteOff
                    if span.duration > stroke_offset {
                        span.duration -= stroke_offset;
                    }
                }

                // previous note played on the same string (crossing barlines
                // and repeats), for the hammer-on velocity attenuation
                let previous_note = if output.percussion {
                    None
                } else {
                    previous_note_on_string(
                        track,
                        playback_order,
                        playback_index,
                        voice_id,
                        beat_id,
                        note.string,
                    )
                };

                // slide target: next note played on the same string, with its
                // tick expressed relative to the current playback entry since
                // this measure's events are shifted by its own offset later
                let slide_target = if note
                    .effect
                    .slide
                    .as_ref()
                    .is_some_and(SlideType::reaches_next)
                {
                    next_note_on_string(
                        track,
                        playback_order,
                        playback_index,
                        voice_id,
                        beat_id,
                        note.string,
                    )
                    .map(|(m_move, next_beat, next_note)| {
                        let current_move = playback_order[playback_index].1;
                        let tick2 = i64::from(next_beat.start) + m_move - current_move;
                        (tick2.max(0) as u32, next_note.value)
                    })
                } else {
                    None
                };

                // apply effects on velocity
                let velocity = apply_velocity_effect(note, previous_note, midi_channel);

                // apply effects on key
                let base_key = track.offset + string_tuning;
                let output = Output {
                    bend_mode: bend_mode(note, output.percussion),
                    ..output
                };
                if let Some(key) = self.add_key_effect(
                    output,
                    base_key,
                    &mut span,
                    playback_order[playback_index].1,
                    tempo,
                    note,
                    slide_target,
                    velocity,
                ) {
                    self.add_note(output, key, span, velocity);
                }
            }
        }
    }

    /// Play the effects that change a note's key or timing, and the extra
    /// notes they bring. `base_key` is the key of the open string. Returns
    /// the key the note itself sounds at, or `None` when an effect already
    /// played it as repeated notes.
    #[allow(clippy::too_many_arguments)]
    fn add_key_effect(
        &mut self,
        output: Output,
        base_key: i32,
        span: &mut Span,
        tick_offset: i64,
        tempo: u32,
        note: &Note,
        slide_target: Option<(u32, i16)>,
        velocity: i16,
    ) -> Option<i32> {
        let fret_key = |fret: i8| base_key + i32::from(fret);
        // the fretted key, before any effect
        let initial_key = base_key + i32::from(note.value);

        if note.effect.fade_in {
            self.add_fade_in(output, *span);
        }

        if let Some(grace) = &note.effect.grace {
            self.add_grace_note(
                output,
                grace,
                fret_key(grace.fret),
                tempo,
                span,
                tick_offset,
            );
        }

        // a trill or tremolo picking plays the note itself, as repeated notes
        if let Some(trill) = &note.effect.trill
            && !output.percussion
        {
            // the real fretted note sounds first, then alternates with the trill fret
            let keys = [initial_key, fret_key(trill.fret)];
            self.add_repeated_notes(output, keys, trill.duration.time(), *span, velocity);
            return None;
        }
        if let Some(tremolo_picking) = &note.effect.tremolo_picking {
            let keys = [initial_key, initial_key];
            self.add_repeated_notes(
                output,
                keys,
                tremolo_picking.duration.time(),
                *span,
                velocity,
            );
            return None;
        }

        if output.percussion {
            return Some(initial_key);
        }

        // pitch-modulating effects share the channel pitch wheel and are
        // mutually exclusive: bend > tremolo bar > slide > vibrato
        if let Some(bend_effect) = &note.effect.bend {
            self.add_bend(output, *span, bend_effect);
        } else if let Some(tremolo_bar) = &note.effect.tremolo_bar {
            self.add_tremolo_bar(output, *span, tremolo_bar);
        } else if let Some(slide) = &note.effect.slide {
            match slide {
                SlideType::ShiftSlideTo | SlideType::LegatoSlideTo => {
                    // the target must lie after the (triplet-adjusted) note start
                    if let Some(target) = slide_target.filter(|(tick, _)| *tick > span.start) {
                        self.add_slide(output, span.start, note.value, target);
                    }
                }
                SlideType::IntoFromBelow => {
                    self.add_slide_in(output, *span, -SLIDE_IN_OUT_SEMITONES);
                }
                SlideType::IntoFromAbove => {
                    self.add_slide_in(output, *span, SLIDE_IN_OUT_SEMITONES);
                }
                SlideType::OutDownwards => {
                    self.add_slide_out(output, *span, -SLIDE_IN_OUT_SEMITONES);
                }
                SlideType::OutUpWards => {
                    self.add_slide_out(output, *span, SLIDE_IN_OUT_SEMITONES);
                }
            }
        } else if note.effect.vibrato {
            self.add_vibrato(output, *span);
        }

        let Some(harmonic) = &note.effect.harmonic else {
            return Some(initial_key);
        };
        Some(self.add_harmonic(output, harmonic, note.value, initial_key, *span, velocity))
    }

    /// Raise the channel expression over the note, then restore it.
    fn add_fade_in(&mut self, output: Output, span: Span) {
        let mut expression = 31;
        let expression_increment = 1;
        let mut tick = span.start;
        let tick_increment = span.duration / ((127 - expression) / expression_increment);
        while tick < span.end() && expression < 127 {
            self.add_control_change(output, tick, CC_EXPRESSION, expression as i32);
            tick += tick_increment;
            expression += expression_increment;
        }
        // normalize the expression
        self.add_control_change(output, span.end(), CC_EXPRESSION, 127);
    }

    /// Play the grace note before the note. A grace note on the beat, or one
    /// with too little room before the note, delays the note instead. The
    /// room is counted in playback time, where `tick_offset` places the
    /// measure: the first beat of the song has none, but it does once repeated.
    fn add_grace_note(
        &mut self,
        output: Output,
        grace: &GraceEffect,
        grace_key: i32,
        tempo: u32,
        span: &mut Span,
        tick_offset: i64,
    ) {
        let grace_length = grace.duration_time() as u32;
        let grace_duration = if grace.is_dead {
            apply_static_duration(tempo, DEFAULT_DURATION_DEAD, grace_length)
        } else {
            grace_length
        };
        let grace_start = i64::from(span.start) + tick_offset - i64::from(grace_length);
        if grace.is_on_beat || grace_start < i64::from(QUARTER_TIME) {
            span.start = span.start.saturating_add(grace_length);
            span.duration = span.duration.saturating_sub(grace_length);
        }
        let grace_span = Span {
            start: span.start - grace_length,
            duration: grace_duration,
        };
        self.add_note(output, grace_key, grace_span, grace.velocity);
    }

    /// Fill the note's span with notes of `step` ticks, alternating between
    /// the two keys. Like TuxGuitar, a span too short plays nothing.
    fn add_repeated_notes(
        &mut self,
        output: Output,
        keys: [i32; 2],
        mut step: u32,
        span: Span,
        velocity: i16,
    ) {
        let tick_limit = span.end();
        let mut tick = span.start;
        let mut key_index = 0;
        while tick + 10 < tick_limit {
            if tick + step >= tick_limit {
                step = tick_limit - tick - 1;
            }
            let note = Span {
                start: tick,
                duration: step,
            };
            self.add_note(output, keys[key_index], note, velocity);
            key_index = 1 - key_index;
            tick += step;
        }
    }

    /// Glide the pitch wheel from the note to the next one on its string.
    fn add_slide(
        &mut self,
        output: Output,
        start: u32,
        from_value: i16,
        (target_tick, target_value): (u32, i16),
    ) {
        let distance = i32::from(target_value) - i32::from(from_value);
        let length = (target_tick - start) as i32;
        let points = length / (QUARTER_TIME / 8) as i32;
        for p_offset in 1..=points {
            let tone = ((length / points) * p_offset * distance) as f32 / length as f32;
            let bend = DEFAULT_BEND as i32 + (tone * DEFAULT_BEND_SEMI_TONE * 2.0) as i32;
            let bend_tick = start as i32 + (length / points) * p_offset;
            self.add_pitch_bend(output, bend_tick as u32, bend);
        }
        // normalise the bend
        self.add_pitch_bend(output, target_tick, DEFAULT_BEND as i32);
    }

    /// Start the note `offset` semitones away and glide to its pitch.
    fn add_slide_in(&mut self, output: Output, span: Span, offset: i32) {
        let end = span.start + slide_in_out_length(span);
        self.add_pitch_glide(output, (span.start, offset), (end, 0));
    }

    /// Glide away from the note's pitch by `offset` semitones as it ends,
    /// then recenter the wheel for the next note.
    fn add_slide_out(&mut self, output: Output, span: Span, offset: i32) {
        let start = span.end() - slide_in_out_length(span);
        self.add_pitch_glide(output, (start, 0), (span.end(), offset));
        self.add_pitch_bend(output, span.end(), DEFAULT_BEND as i32);
    }

    /// Move the pitch wheel in steps from one (tick, semitones) to another,
    /// both ends included.
    fn add_pitch_glide(&mut self, output: Output, from: (u32, i32), to: (u32, i32)) {
        let length = to.0 - from.0;
        let steps = (length / SLIDE_IN_OUT_STEP).max(1);
        for step in 0..=steps {
            let tick = from.0 + length * step / steps;
            let semitones = from.1 as f32 + (to.1 - from.1) as f32 * step as f32 / steps as f32;
            let value = DEFAULT_BEND + semitones * DEFAULT_BEND_SEMI_TONE * 2.0;
            self.add_pitch_bend(output, tick, value as i32);
        }
    }

    /// Play a harmonic: its octave below, softer, and for a semi harmonic the
    /// fretted note too. Returns the key the harmonic itself sounds at.
    fn add_harmonic(
        &mut self,
        output: Output,
        harmonic: &HarmonicEffect,
        note_value: i16,
        initial_key: i32,
        span: Span,
        velocity: i16,
    ) -> i32 {
        if harmonic.kind == HarmonicType::Semi {
            let velocity = MIN_VELOCITY.max(velocity - VELOCITY_INCREMENT * 3);
            self.add_note(output, initial_key, span, velocity);
        }
        let key = harmonic_key(harmonic, note_value, initial_key);
        if key - 12 > 0 {
            let velocity = MIN_VELOCITY.max(velocity - VELOCITY_INCREMENT * 4);
            self.add_note(output, key - 12, span, velocity);
        }
        key
    }

    fn add_vibrato(&mut self, output: Output, span: Span) {
        let end = span.end();
        let mut next_start = span.start;
        while next_start < end {
            next_start = if next_start + 160 > end {
                end
            } else {
                next_start + 160
            };
            self.add_pitch_bend(output, next_start, DEFAULT_BEND as i32);

            next_start = if next_start + 160 > end {
                end
            } else {
                next_start + 160
            };
            let value = DEFAULT_BEND + DEFAULT_BEND_SEMI_TONE / 2.0;
            self.add_pitch_bend(output, next_start, value as i32);
        }
        self.add_pitch_bend(output, next_start, DEFAULT_BEND as i32);
    }

    fn add_bend(&mut self, output: Output, span: Span, bend: &BendEffect) {
        for (point_id, point) in bend.points.iter().enumerate() {
            let value =
                DEFAULT_BEND + (f32::from(point.value) * DEFAULT_BEND_SEMI_TONE / SEMITONE_LENGTH);
            let value = value.clamp(0.0, 127.0) as i32;
            let bend_start = span.start + point.get_time(span.duration);
            self.add_pitch_bend(output, bend_start, value);

            // look ahead to next bend point
            if let Some(next_point) = bend.points.get(point_id + 1) {
                let next_value = DEFAULT_BEND
                    + (f32::from(next_point.value) * DEFAULT_BEND_SEMI_TONE / SEMITONE_LENGTH);
                self.process_next_bend_values(
                    output,
                    value,
                    next_value as i32,
                    bend_start,
                    span,
                    next_point,
                );
            }
        }
        self.add_pitch_bend(output, span.end(), DEFAULT_BEND as i32);
    }

    /// Step the pitch wheel one value at a time from a bend point to the next.
    fn process_next_bend_values(
        &mut self,
        output: Output,
        mut value: i32,
        next_value: i32,
        mut bend_start: u32,
        span: Span,
        next_point: &BendPoint,
    ) {
        if value != next_value {
            let next_bend_start = span.start + next_point.get_time(span.duration);
            let width = (next_bend_start - bend_start) as f32 / (next_value - value).abs() as f32;
            let width = width as u32;
            // ascending
            if value < next_value {
                while value < next_value {
                    value += 1;
                    bend_start += width;
                    // clamp to 127
                    let value = value.min(127);
                    self.add_pitch_bend(output, bend_start, value);
                }
            }
            // descending
            if value > next_value {
                while value > next_value {
                    value -= 1;
                    bend_start += width;
                    // clamp to 0
                    let value = value.max(0);
                    self.add_pitch_bend(output, bend_start, value);
                }
            }
        }
    }

    fn add_tremolo_bar(&mut self, output: Output, span: Span, tremolo_bar: &TremoloBarEffect) {
        for (point_id, point) in tremolo_bar.points.iter().enumerate() {
            // truncate the offset before adding, like TuxGuitar: adding first
            // rounds negative dips one unit lower
            let value = DEFAULT_BEND as i32
                + (f32::from(point.value) * DEFAULT_BEND_SEMI_TONE * 2.0) as i32;
            let bend_start = span.start + point.get_time(span.duration);
            self.add_pitch_bend(output, bend_start, value);

            // look ahead to next bend point
            if let Some(next_point) = tremolo_bar.points.get(point_id + 1) {
                let next_value = DEFAULT_BEND as i32
                    + (f32::from(next_point.value) * DEFAULT_BEND_SEMI_TONE * 2.0) as i32;
                self.process_next_bend_values(
                    output, value, next_value, bend_start, span, next_point,
                );
            }
        }
        self.add_pitch_bend(output, span.end(), DEFAULT_BEND as i32);
    }

    fn add_note(&mut self, output: Output, key: i32, span: Span, velocity: i16) {
        // clamp like TuxGuitar: harmonics can push the key past the MIDI
        // range, and the synthesizer silently drops out-of-range keys
        let key = key.clamp(0, 127);
        let channel = output.note_channel();
        self.add_event(MidiEvent::new_note_on(
            span.start,
            output.track_id,
            key,
            velocity,
            channel,
        ));
        // always release the key, at least a tick later: a note left without
        // a duration (e.g. one an on-beat grace note took all the time of)
        // would otherwise ring until a later note-off on the same key and
        // channel, which may never come on a track's effect channel
        let end = span.end().max(span.start + 1);
        self.add_event(MidiEvent::new_note_off(end, output.track_id, key, channel));
    }

    fn add_tempo_change(&mut self, tick: u32, tempo: u32) {
        self.add_event(MidiEvent::new_tempo_change(tick, tempo));
    }

    /// Emit a control change (0xB0) for the given controller number, on
    /// both of the track's channels.
    fn add_control_change(&mut self, output: Output, tick: u32, controller: i32, value: i32) {
        for channel in output.setup_channels() {
            self.add_event(MidiEvent::new_midi_message(
                tick,
                output.track_id,
                channel,
                0xB0,
                controller,
                value,
            ));
        }
    }

    fn add_pitch_bend(&mut self, output: Output, tick: u32, value: i32) {
        // clamp to a valid MIDI data byte, like TuxGuitar's fix():
        // steep slides can otherwise overshoot the wheel range
        let value = value.clamp(0, 127);
        // GP uses a value between 0 and 128
        // MIDI uses a value between 0 and 16383 (128 * 128)
        let midi_value = value * 128;

        // the bend value must be split into two bytes and sent to the synthesizer.
        let data1 = midi_value & 0x7F;
        let data2 = midi_value >> 7;
        self.add_event(MidiEvent::new_midi_message(
            tick,
            output.track_id,
            output.note_channel(),
            0xE0,
            data1,
            data2,
        ));
    }

    fn add_program_selection(&mut self, output: Output, tick: u32, program: i32) {
        for channel in output.setup_channels() {
            self.add_event(MidiEvent::new_midi_message(
                tick,
                output.track_id,
                channel,
                0xC0,
                program,
                0,
            ));
        }
    }

    /// Set the pitch bend range to 12 semitones through RPN 0/0.
    fn add_pitch_bend_range(&mut self, output: Output, tick: u32) {
        // RPN MSB: select RPN group (usually 0)
        self.add_control_change(output, tick, 0x65, 0);
        // RPN LSB: select RPN 0/0 (pitch bend sensitivity)
        self.add_control_change(output, tick, 0x64, 0);
        // Data entry MSB: the range in semitones
        self.add_control_change(output, tick, 0x06, 12);
        // Data entry LSB: cents (usually 0)
        self.add_control_change(output, tick, 0x26, 0);
    }

    fn add_track_channel_midi_control(&mut self, track_id: usize, midi_channel: &MidiChannel) {
        // publish MIDI control messages for the track channels at the start
        let tick = FIRST_TICK;
        let output = Output::for_channel(track_id, midi_channel);
        let mut control = |controller, value| {
            self.add_control_change(output, tick, controller, value);
        };
        control(CC_VOLUME, i32::from(midi_channel.volume));
        control(CC_PAN, i32::from(midi_channel.balance));
        control(CC_EXPRESSION, 127);
        control(CC_CHORUS, i32::from(midi_channel.chorus));
        control(CC_REVERB, i32::from(midi_channel.reverb));
        // phaser and tremolo are left out: the synthesizer has neither
        control(CC_BANK_SELECT, bank_select(midi_channel));
        self.add_program_selection(output, tick, midi_channel.instrument);
        self.add_pitch_bend_range(output, tick);
    }

    fn add_event(&mut self, event: MidiEvent) {
        self.events.push(event);
    }
}

/// Whether a note plays on its track's effect channel, like TuxGuitar's
/// `bendMode`: the effects that move the pitch wheel, and grace notes. A trill
/// or tremolo picking plays repeated notes instead of its pitch effect.
fn bend_mode(note: &Note, percussion: bool) -> bool {
    if percussion {
        return false;
    }
    let effect = &note.effect;
    let repeated = effect.trill.is_some() || effect.tremolo_picking.is_some();
    let pitch_effect = effect.bend.is_some()
        || effect.tremolo_bar.is_some()
        || effect.slide.is_some()
        || effect.vibrato;
    effect.grace.is_some() || (!repeated && pitch_effect)
}

/// The MIDI channel a track plays on, or `None` when the song does not define
/// it, in which case the track is skipped like in TuxGuitar.
fn track_midi_channel(song: &Song, track_id: usize, track: &Track) -> Option<MidiChannel> {
    let Some(midi_channel) = song
        .midi_channels
        .iter()
        .find(|c| c.channel_id == track.channel_id)
    else {
        log::warn!(
            "midi channel {} not found for track {track_id} - skipping track",
            track.channel_id
        );
        return None;
    };
    Some(midi_channel.clone())
}

/// The bank select value of a channel. A synthesizer plays the percussion
/// channel from the drum bank (128) on its own and adds the selected bank to
/// it, so drums select 0; other banks are capped to a valid MIDI value.
fn bank_select(midi_channel: &MidiChannel) -> i32 {
    if midi_channel.is_percussion() {
        0
    } else {
        i32::from(midi_channel.bank.min(127))
    }
}

/// Bring every track's main channel within the synthesizer's 16 channels.
///
/// GP files can use up to 64 channels (four ports of 16). An out-of-range
/// channel takes the first channel no other track uses, and the tracks sharing
/// it keep sharing its replacement. When none is left, it falls back to the
/// last channel, sharing it with the tracks already there.
fn route_main_channels<'a>(channels: impl Iterator<Item = &'a mut MidiChannel>) {
    let mut channels: Vec<&mut MidiChannel> = channels.collect();
    let mut taken: Vec<u8> = channels
        .iter()
        .map(|c| c.channel_id)
        .filter(|&c| c < MAX_CHANNELS)
        .collect();
    taken.push(PERCUSSION_CHANNEL);

    // (file channel, synthesizer channel) of the out-of-range channels
    let mut moved: Vec<(u8, u8)> = Vec::new();
    for channel in &mut channels {
        let file_channel = channel.channel_id;
        if file_channel < MAX_CHANNELS {
            continue;
        }
        let routed = if let Some(&(_, routed)) = moved.iter().find(|(f, _)| *f == file_channel) {
            routed
        } else {
            let routed = if channel.is_percussion() {
                PERCUSSION_CHANNEL
            } else if let Some(free) = (0..MAX_CHANNELS).find(|c| !taken.contains(c)) {
                taken.push(free);
                free
            } else {
                log::warn!("no free midi channel left for channel {file_channel}");
                MAX_CHANNELS - 1
            };
            moved.push((file_channel, routed));
            routed
        };
        channel.channel_id = routed;
    }
}

/// Set the effect channel of each track's channel.
///
/// Like TuxGuitar's `GMChannelRouter`, the effect channel must not be shared
/// with another track, or its pitch bends and program would reach that track's
/// notes. The file's choices are kept when free, then the channels left
/// without one get the first free channel, else their main channel (their
/// effects then bend the whole channel). Percussion never bends, so it keeps a
/// single channel. Tracks sharing a main channel share its effect channel.
fn route_effect_channels<'a>(channels: impl Iterator<Item = &'a mut MidiChannel>) {
    let mut channels: Vec<&mut MidiChannel> = channels.collect();
    let mut taken: Vec<u8> = channels.iter().map(|c| c.channel_id).collect();
    taken.push(PERCUSSION_CHANNEL);
    let is_free = |channel: u8, taken: &[u8]| {
        channel < MAX_CHANNELS && channel != PERCUSSION_CHANNEL && !taken.contains(&channel)
    };

    // (main, effect) for each main channel, in track order
    let mut routes: Vec<(u8, Option<u8>)> = Vec::new();
    for channel in &channels {
        let main = channel.channel_id;
        if routes.iter().any(|(m, _)| *m == main) {
            continue;
        }
        let effect = if channel.is_percussion() {
            Some(main)
        } else if is_free(channel.effect_channel_id, &taken) {
            taken.push(channel.effect_channel_id);
            Some(channel.effect_channel_id)
        } else {
            None
        };
        routes.push((main, effect));
    }
    for (main, effect) in &mut routes {
        if effect.is_none() {
            let free = (0..MAX_CHANNELS).find(|&c| is_free(c, &taken));
            taken.extend(free);
            *effect = Some(free.unwrap_or(*main));
        }
    }

    for channel in &mut channels {
        if let Some(&(_, Some(effect))) = routes.iter().find(|(m, _)| *m == channel.channel_id) {
            channel.effect_channel_id = effect;
        }
    }
}

/// How long a slide into or out of a note takes: half the note at most.
fn slide_in_out_length(span: Span) -> u32 {
    (span.duration / 2).min(SLIDE_IN_OUT_MAX_LENGTH)
}

/// The key a harmonic sounds at, from the fretted key, like TuxGuitar.
fn harmonic_key(harmonic: &HarmonicEffect, note_value: i16, initial_key: i32) -> i32 {
    match harmonic.kind {
        // the harmonic of the fret the note sits on, if it has one
        HarmonicType::Natural => NATURAL_FREQUENCIES
            .iter()
            .find(|(harmonic_value, _)| note_value % 12 == (harmonic_value % 12) as i16)
            .map_or(initial_key, |(_, frequency)| {
                initial_key + frequency - i32::from(note_value)
            }),
        HarmonicType::Semi => initial_key + NATURAL_FREQUENCIES[0].1,
        HarmonicType::Artificial | HarmonicType::Pinch => {
            let data = harmonic.data.min(NATURAL_FREQUENCIES.len() - 1);
            initial_key + NATURAL_FREQUENCIES[data].1
        }
        // like TuxGuitar, an unmatched tap interval still plays an octave harmonic
        HarmonicType::Tapped => harmonic
            .right_hand_fret
            .and_then(|right_hand_fret| {
                NATURAL_FREQUENCIES.iter().find(|(harmonic_value, _)| {
                    i16::from(right_hand_fret) - note_value == *harmonic_value as i16
                })
            })
            .map_or(initial_key + NATURAL_FREQUENCIES[0].1, |(_, frequency)| {
                initial_key + frequency
            }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::song_parser::{
        BeatStroke, BeatStrokeDirection, DEFAULT_BANK, DEFAULT_PERCUSSION_BANK, DEFAULT_VELOCITY,
        MeasureHeader, NoteEffect, SlideType, TrillEffect, Voice,
    };

    const OUTPUT: Output = Output {
        track_id: 0,
        channel_id: 0,
        effect_channel_id: 0,
        percussion: false,
        bend_mode: false,
    };

    const fn span(start: u32, duration: u32) -> Span {
        Span { start, duration }
    }

    fn harmonic(kind: HarmonicType) -> HarmonicEffect {
        HarmonicEffect {
            kind,
            ..Default::default()
        }
    }

    /// The (tick, key, length) of each note played, in order.
    fn notes_played(events: &[MidiEvent]) -> Vec<(u32, i32, u32)> {
        events
            .iter()
            .filter_map(|event| match event.event {
                MidiEventType::NoteOn(_, key, _) => {
                    let off = events.iter().find(|other| {
                        other.tick >= event.tick
                            && matches!(other.event, MidiEventType::NoteOff(_, k) if k == key)
                    });
                    Some((event.tick, key, off.map_or(0, |off| off.tick - event.tick)))
                }
                _ => None,
            })
            .collect()
    }

    /// The (tick, wheel value) of each pitch bend, in GP's 0-127 scale.
    fn pitch_bends(events: &[MidiEvent]) -> Vec<(u32, i32)> {
        events
            .iter()
            .filter_map(|event| match event.event {
                MidiEventType::MidiMessage(_, 0xE0, data1, data2) => {
                    Some((event.tick, ((data2 << 7) | data1) / 128))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_natural_harmonic_sounds_at_its_fret_harmonic() {
        let natural = harmonic(HarmonicType::Natural);
        // the 12th fret harmonic is the open string an octave up
        assert_eq!(harmonic_key(&natural, 12, 40 + 12), 40 + 12);
        // the 5th fret harmonic is two octaves up
        assert_eq!(harmonic_key(&natural, 5, 40 + 5), 40 + 24);
        // a fret without a harmonic plays the fretted note
        assert_eq!(harmonic_key(&natural, 2, 42), 42);
    }

    #[test]
    fn an_artificial_harmonic_picks_its_interval_from_data() {
        let mut artificial = harmonic(HarmonicType::Artificial);
        artificial.data = 3;
        assert_eq!(harmonic_key(&artificial, 2, 42), 42 + 19);
        // out of range data is clamped to the last interval
        artificial.data = 99;
        assert_eq!(harmonic_key(&artificial, 2, 42), 42 + 31);
    }

    #[test]
    fn a_tapped_harmonic_follows_the_right_hand_fret() {
        let mut tapped = harmonic(HarmonicType::Tapped);
        tapped.right_hand_fret = Some(7);
        // tapped 5 frets above the note
        assert_eq!(harmonic_key(&tapped, 2, 42), 42 + 24);
        // an interval without a harmonic plays the octave
        tapped.right_hand_fret = Some(3);
        assert_eq!(harmonic_key(&tapped, 2, 42), 42 + 12);
    }

    #[test]
    fn a_semi_harmonic_also_plays_the_fretted_note() {
        let mut builder = MidiBuilder::new();
        let key = builder.add_harmonic(
            OUTPUT,
            &harmonic(HarmonicType::Semi),
            2,
            42,
            span(0, 100),
            DEFAULT_VELOCITY,
        );
        assert_eq!(key, 54);
        // the fretted note, then the harmonic's octave below
        assert_eq!(notes_played(&builder.events), [(0, 42, 100), (0, 42, 100)]);
    }

    #[test]
    fn repeated_notes_alternate_and_stop_at_the_note_end() {
        let mut builder = MidiBuilder::new();
        builder.add_repeated_notes(OUTPUT, [40, 42], 100, span(100, 400), DEFAULT_VELOCITY);
        assert_eq!(
            notes_played(&builder.events),
            [
                (100, 40, 100),
                (200, 42, 100),
                (300, 40, 100),
                (400, 42, 99)
            ]
        );
    }

    #[test]
    fn a_note_without_duration_is_still_released() {
        let mut builder = MidiBuilder::new();
        builder.add_note(OUTPUT, 40, span(100, 0), DEFAULT_VELOCITY);
        assert_eq!(notes_played(&builder.events), vec![(100, 40, 1)]);
    }

    #[test]
    fn repeated_notes_need_room_to_play() {
        let mut builder = MidiBuilder::new();
        builder.add_repeated_notes(OUTPUT, [40, 40], 100, span(100, 10), DEFAULT_VELOCITY);
        assert!(builder.events.is_empty());
    }

    #[test]
    fn a_note_ending_where_another_starts_is_released_first() {
        let mut builder = MidiBuilder::new();
        // the second voice starts the key the first one ends, on that tick
        builder.add_note(OUTPUT, 60, span(480, 480), DEFAULT_VELOCITY);
        builder.add_note(OUTPUT, 60, span(0, 480), DEFAULT_VELOCITY);
        builder.add_control_change(OUTPUT, 480, CC_EXPRESSION, 127);
        builder.sort_events();
        let at_480: Vec<&MidiEventType> = builder
            .events
            .iter()
            .filter(|event| event.tick == 480)
            .map(|event| &event.event)
            .collect();
        assert_eq!(at_480[0], &MidiEventType::NoteOff(0, 60));
        assert_eq!(at_480[1], &MidiEventType::NoteOn(0, 60, DEFAULT_VELOCITY));
        assert!(matches!(at_480[2], MidiEventType::MidiMessage(..)));
    }

    #[test]
    fn a_stroke_keeps_its_written_speed_under_a_triplet_feel() {
        let mut beat = Beat {
            start: QUARTER_TIME,
            ..Default::default()
        };
        beat.duration.value = 8;
        beat.effect.stroke = BeatStroke {
            direction: BeatStrokeDirection::Up,
            value: 16,
        };
        for string in 1..=2 {
            let mut note = Note::new(NoteEffect::default());
            note.string = string;
            beat.notes.push(note);
        }
        let track = Track {
            strings: vec![(1, 64), (2, 59)],
            measures: vec![Measure {
                voices: vec![Voice {
                    measure_index: 0,
                    beats: vec![beat],
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        let header = MeasureHeader::default();
        let channel = file_channel(0, 0);
        let context = MeasureContext {
            track_id: 0,
            track: &track,
            header: &header,
            midi_channel: &channel,
            playback_order: &[(0, 0)],
            playback_index: 0,
        };
        // the triplet feel makes the eighth last two thirds of a quarter
        let swung = TripletAdjustment {
            start: QUARTER_TIME,
            duration: QUARTER_TIME * 2 / 3,
        };
        let beat = &track.measures[0].voices[0].beats[0];
        let mut builder = MidiBuilder::new();
        builder.add_notes(&context, 0, 0, beat, swung);
        let mut starts: Vec<u32> = notes_played(&builder.events)
            .iter()
            .map(|(tick, _, _)| *tick)
            .collect();
        starts.sort_unstable();
        // a sixteenth stroke over an eighth: 480 / 8 * 4 / 16 ticks per string
        assert_eq!(starts, [QUARTER_TIME, QUARTER_TIME + 15]);
    }

    #[test]
    fn a_grace_note_on_the_beat_delays_the_note() {
        let grace = GraceEffect {
            duration: 2,
            is_on_beat: true,
            ..Default::default()
        };
        let length = grace.duration_time() as u32;
        let mut note = span(QUARTER_TIME * 4, QUARTER_TIME);
        let mut builder = MidiBuilder::new();
        builder.add_grace_note(OUTPUT, &grace, 44, 120, &mut note, 0);
        assert_eq!(note, span(QUARTER_TIME * 4 + length, QUARTER_TIME - length));
        assert_eq!(
            notes_played(&builder.events),
            [(QUARTER_TIME * 4, 44, length)]
        );
    }

    #[test]
    fn a_grace_note_before_the_beat_leaves_the_note_in_place() {
        let grace = GraceEffect {
            duration: 2,
            ..Default::default()
        };
        let length = grace.duration_time() as u32;
        let mut note = span(QUARTER_TIME * 4, QUARTER_TIME);
        let mut builder = MidiBuilder::new();
        builder.add_grace_note(OUTPUT, &grace, 44, 120, &mut note, 0);
        assert_eq!(note, span(QUARTER_TIME * 4, QUARTER_TIME));
        assert_eq!(
            notes_played(&builder.events),
            [(QUARTER_TIME * 4 - length, 44, length)]
        );
    }

    #[test]
    fn a_grace_note_on_the_first_beat_has_room_once_the_measure_repeats() {
        let grace = GraceEffect {
            duration: 2,
            ..Default::default()
        };
        let length = grace.duration_time() as u32;
        // the first pass has nothing before the first beat of the song
        let mut note = span(QUARTER_TIME, QUARTER_TIME);
        let mut builder = MidiBuilder::new();
        builder.add_grace_note(OUTPUT, &grace, 44, 120, &mut note, 0);
        assert_eq!(note, span(QUARTER_TIME + length, QUARTER_TIME - length));
        assert_eq!(notes_played(&builder.events), [(QUARTER_TIME, 44, length)]);

        // the second pass plays it at the end of the previous measure
        let mut note = span(QUARTER_TIME, QUARTER_TIME);
        let mut builder = MidiBuilder::new();
        let repeat = i64::from(QUARTER_TIME * 4);
        builder.add_grace_note(OUTPUT, &grace, 44, 120, &mut note, repeat);
        assert_eq!(note, span(QUARTER_TIME, QUARTER_TIME));
        assert_eq!(
            notes_played(&builder.events),
            [(QUARTER_TIME - length, 44, length)]
        );
    }

    #[test]
    fn a_fade_in_ends_at_full_expression() {
        let mut builder = MidiBuilder::new();
        builder.add_fade_in(OUTPUT, span(0, QUARTER_TIME));
        let expressions: Vec<(u32, i32)> = builder
            .events
            .iter()
            .filter_map(|event| match event.event {
                MidiEventType::MidiMessage(_, 0xB0, CC_EXPRESSION, value) => {
                    Some((event.tick, value))
                }
                _ => None,
            })
            .collect();
        assert_eq!(expressions.first(), Some(&(0, 31)));
        assert_eq!(expressions.last(), Some(&(QUARTER_TIME, 127)));
        assert!(expressions.is_sorted_by_key(|(_, value)| *value));
    }

    #[test]
    fn a_slide_glides_to_the_target_then_resets_the_wheel() {
        let mut builder = MidiBuilder::new();
        builder.add_slide(OUTPUT, 0, 5, (QUARTER_TIME, 7));
        let bends = pitch_bends(&builder.events);
        // a point every 32nd note, ending two semitones up before the reset
        assert_eq!(bends.len(), 9);
        assert!(bends[..8].is_sorted_by_key(|(_, value)| *value));
        assert_eq!(bends[7], (QUARTER_TIME, 64 + 11));
        assert_eq!(bends[8], (QUARTER_TIME, 64));
    }

    #[test]
    fn a_slide_into_the_note_starts_away_and_reaches_its_pitch() {
        let mut builder = MidiBuilder::new();
        builder.add_slide_in(OUTPUT, span(0, QUARTER_TIME), -SLIDE_IN_OUT_SEMITONES);
        let bends = pitch_bends(&builder.events);
        // six semitones below on the note start, back on pitch a sixteenth later
        assert_eq!(bends.first(), Some(&(0, 64 - 33)));
        assert_eq!(bends.last(), Some(&(QUARTER_TIME / 4, 64)));
        assert!(bends.is_sorted_by_key(|(_, value)| *value));
    }

    #[test]
    fn a_slide_out_of_the_note_leaves_its_pitch_as_it_ends() {
        let mut builder = MidiBuilder::new();
        builder.add_slide_out(OUTPUT, span(0, QUARTER_TIME), -SLIDE_IN_OUT_SEMITONES);
        let bends = pitch_bends(&builder.events);
        // on pitch until the last sixteenth, six semitones down at the end,
        // then the wheel is recentered
        let (glide, reset) = bends.split_at(bends.len() - 1);
        assert_eq!(glide.first(), Some(&(QUARTER_TIME * 3 / 4, 64)));
        assert_eq!(glide.last(), Some(&(QUARTER_TIME, 64 - 33)));
        assert!(glide.is_sorted_by_key(|(_, value)| std::cmp::Reverse(*value)));
        assert_eq!(reset, [(QUARTER_TIME, 64)]);
    }

    #[test]
    fn a_short_note_slides_over_half_its_length() {
        let mut builder = MidiBuilder::new();
        builder.add_slide_out(OUTPUT, span(0, 100), SLIDE_IN_OUT_SEMITONES);
        let bends = pitch_bends(&builder.events);
        assert_eq!(bends.first(), Some(&(50, 64)));
        assert_eq!(bends[bends.len() - 2], (100, 64 + 33));
    }

    /// A channel as the file defines it: its main and effect channel.
    fn file_channel(channel_id: u8, effect_channel_id: u8) -> MidiChannel {
        MidiChannel {
            channel_id,
            effect_channel_id,
            instrument: 0,
            volume: 0,
            balance: 0,
            chorus: 0,
            reverb: 0,
            phaser: 0,
            tremolo: 0,
            bank: if channel_id == PERCUSSION_CHANNEL {
                DEFAULT_PERCUSSION_BANK
            } else {
                DEFAULT_BANK
            },
        }
    }

    /// The (main, effect) channels after routing.
    fn routed(mut channels: Vec<MidiChannel>) -> Vec<(u8, u8)> {
        route_effect_channels(channels.iter_mut());
        channels
            .iter()
            .map(|c| (c.channel_id, c.effect_channel_id))
            .collect()
    }

    #[test]
    fn drums_select_their_kit_through_the_percussion_channel() {
        // the synthesizer adds the drum bank (128) on the percussion channel
        assert_eq!(bank_select(&file_channel(PERCUSSION_CHANNEL, 0)), 0);
        assert_eq!(bank_select(&file_channel(0, 1)), 0);
        let mut out_of_range = file_channel(0, 1);
        out_of_range.bank = 200;
        assert_eq!(bank_select(&out_of_range), 127);
    }

    #[test]
    fn the_channel_setup_has_no_effects_the_synthesizer_ignores() {
        let mut builder = MidiBuilder::new();
        builder.add_track_channel_midi_control(0, &file_channel(PERCUSSION_CHANNEL, 0));
        let controllers: Vec<(i32, i32)> = builder
            .events
            .iter()
            .filter_map(|e| match e.event {
                MidiEventType::MidiMessage(_, 0xB0, controller, value) => Some((controller, value)),
                _ => None,
            })
            .collect();
        assert!(controllers.contains(&(CC_BANK_SELECT, 0)));
        assert!(!controllers.iter().any(|(c, _)| *c == 0x5C || *c == 0x5F));
    }

    /// The main channels after routing them into the synthesizer's range.
    fn routed_mains(mut channels: Vec<MidiChannel>) -> Vec<u8> {
        route_main_channels(channels.iter_mut());
        channels.iter().map(|c| c.channel_id).collect()
    }

    #[test]
    fn out_of_range_channels_take_free_channels() {
        // a second port's channels 1 and 2, the first one used by two tracks
        let channels = vec![
            file_channel(0, 1),
            file_channel(16, 17),
            file_channel(17, 18),
            file_channel(16, 17),
        ];
        assert_eq!(routed_mains(channels), vec![0, 1, 2, 1]);
    }

    #[test]
    fn without_a_free_channel_an_out_of_range_channel_takes_the_last_one() {
        let mut channels: Vec<MidiChannel> = (0..MAX_CHANNELS)
            .filter(|&c| c != PERCUSSION_CHANNEL)
            .map(|c| file_channel(c, c))
            .collect();
        channels.push(file_channel(20, 20));
        assert_eq!(routed_mains(channels).last(), Some(&(MAX_CHANNELS - 1)));
    }

    #[test]
    fn the_file_effect_channels_are_kept() {
        let channels = vec![file_channel(0, 1), file_channel(2, 3)];
        assert_eq!(routed(channels), vec![(0, 1), (2, 3)]);
    }

    #[test]
    fn percussion_keeps_a_single_channel() {
        let channels = vec![file_channel(9, 0)];
        assert_eq!(routed(channels), vec![(9, 9)]);
    }

    #[test]
    fn a_missing_effect_channel_takes_a_free_one() {
        // GPX songs set the effect channel to the main channel
        let channels = vec![file_channel(0, 0), file_channel(1, 1)];
        assert_eq!(routed(channels), vec![(0, 2), (1, 3)]);
    }

    #[test]
    fn an_effect_channel_used_by_another_track_is_not_shared() {
        // channel 2 is the second track's main channel
        let channels = vec![file_channel(0, 2), file_channel(2, 3)];
        assert_eq!(routed(channels), vec![(0, 1), (2, 3)]);
    }

    #[test]
    fn the_file_effect_channels_are_kept_before_free_ones_are_handed_out() {
        // the first track has no effect channel; the free channel it gets
        // must not be the second track's effect channel
        let channels = vec![file_channel(15, 15), file_channel(6, 7)];
        assert_eq!(routed(channels), vec![(15, 0), (6, 7)]);
    }

    #[test]
    fn without_a_free_channel_the_main_channel_is_used() {
        let channels = (0..MAX_CHANNELS)
            .filter(|&c| c != PERCUSSION_CHANNEL)
            .map(|c| file_channel(c, c))
            .collect();
        assert!(routed(channels).iter().all(|(main, effect)| main == effect));
    }

    #[test]
    fn tracks_sharing_a_channel_share_its_effect_channel() {
        let channels = vec![file_channel(0, 0), file_channel(0, 0)];
        assert_eq!(routed(channels), vec![(0, 1), (0, 1)]);
    }

    #[test]
    fn pitch_effects_and_grace_notes_play_on_the_effect_channel() {
        let with = |set: fn(&mut NoteEffect)| {
            let mut note = Note::new(NoteEffect::default());
            set(&mut note.effect);
            note
        };
        assert!(!bend_mode(&with(|_| {}), false));
        assert!(bend_mode(&with(|e| e.vibrato = true), false));
        assert!(bend_mode(
            &with(|e| e.slide = Some(SlideType::IntoFromBelow)),
            false
        ));
        assert!(bend_mode(
            &with(|e| e.grace = Some(GraceEffect::default())),
            false
        ));
        // drums never bend
        assert!(!bend_mode(&with(|e| e.vibrato = true), true));
        // a trill plays repeated notes instead of its vibrato
        let trill_and_vibrato = with(|e| {
            e.vibrato = true;
            e.trill = Some(TrillEffect::default());
        });
        assert!(!bend_mode(&trill_and_vibrato, false));
    }

    #[test]
    fn effect_channel_setup_matches_the_main_channel() {
        let output = Output {
            effect_channel_id: 1,
            ..OUTPUT
        };
        let mut builder = MidiBuilder::new();
        builder.add_program_selection(output, FIRST_TICK, 30);
        builder.add_control_change(output, FIRST_TICK, CC_VOLUME, 100);
        let on_channel = |channel| {
            builder
                .events
                .iter()
                .filter(|e| matches!(e.event, MidiEventType::MidiMessage(c, ..) if c == channel))
                .count()
        };
        assert_eq!(on_channel(0), 2);
        assert_eq!(on_channel(1), 2);
    }
}
