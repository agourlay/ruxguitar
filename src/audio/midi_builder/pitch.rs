//! Pitch wheel curves and harmonic voicings.
use super::{MidiBuilder, Output, Span};
use crate::audio::midi_event::MidiEvent;
use crate::parser::model::{
    BendEffect, BendPoint, HarmonicEffect, MIN_VELOCITY, NATURAL_FREQUENCIES, QUARTER_TIME,
    SEMITONE_LENGTH, SlideType, TremoloBarEffect, VELOCITY_INCREMENT,
};

const DEFAULT_BEND: f32 = 64.0;
const DEFAULT_BEND_SEMI_TONE: f32 = 2.75;
/// How far a slide into or out of a note travels, in semitones.
pub(super) const SLIDE_IN_OUT_SEMITONES: i32 = 6;
/// The longest a slide into or out of a note takes: a sixteenth.
const SLIDE_IN_OUT_MAX_LENGTH: u32 = QUARTER_TIME / 4;
/// The pitch wheel moves every this many ticks while sliding in or out.
const SLIDE_IN_OUT_STEP: u32 = QUARTER_TIME / 32;

#[derive(Clone, Copy)]
pub(super) enum PitchEffect<'a> {
    Bend(&'a BendEffect),
    Whammy(&'a TremoloBarEffect),
    Slide(&'a SlideType, Option<(u32, i16)>),
    Vibrato,
}

impl MidiBuilder {
    pub(super) fn apply_pitch(
        &mut self,
        output: Output,
        span: Span,
        value: i16,
        effect: PitchEffect,
    ) {
        match effect {
            PitchEffect::Bend(bend) => self.add_bend(output, span, bend),
            PitchEffect::Whammy(bar) => self.add_tremolo_bar(output, span, bar),
            PitchEffect::Vibrato => self.add_vibrato(output, span),
            PitchEffect::Slide(slide, slide_target) => match slide {
                SlideType::ShiftSlideTo | SlideType::LegatoSlideTo => {
                    // the target must lie after the (triplet-adjusted) note start
                    if let Some(target) = slide_target.filter(|(tick, _)| *tick > span.start) {
                        self.add_slide(output, span.start, value, target);
                    }
                }
                SlideType::IntoFromBelow => {
                    self.add_slide_in(output, span, -SLIDE_IN_OUT_SEMITONES);
                }
                SlideType::IntoFromAbove => {
                    self.add_slide_in(output, span, SLIDE_IN_OUT_SEMITONES);
                }
                SlideType::OutDownwards => {
                    self.add_slide_out(output, span, -SLIDE_IN_OUT_SEMITONES);
                }
                SlideType::OutUpWards => {
                    self.add_slide_out(output, span, SLIDE_IN_OUT_SEMITONES);
                }
            },
        }
    }

    /// Glide the pitch wheel from the note to the next one on its string.
    pub(super) fn add_slide(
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
            let tone =
                ((length / points) * p_offset).saturating_mul(distance) as f32 / length as f32;
            let bend = DEFAULT_BEND as i32 + (tone * DEFAULT_BEND_SEMI_TONE * 2.0) as i32;
            let bend_tick = start as i32 + (length / points) * p_offset;
            self.add_pitch_bend(output, bend_tick as u32, bend);
        }
        // normalise the bend
        self.add_pitch_bend(output, target_tick, DEFAULT_BEND as i32);
    }

    /// Start the note `offset` semitones away and glide to its pitch.
    pub(super) fn add_slide_in(&mut self, output: Output, span: Span, offset: i32) {
        let end = span.start + slide_in_out_length(span);
        self.add_pitch_glide(output, (span.start, offset), (end, 0));
    }

    /// Glide away from the note's pitch by `offset` semitones as it ends,
    /// then recenter the wheel for the next note.
    pub(super) fn add_slide_out(&mut self, output: Output, span: Span, offset: i32) {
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
    pub(super) fn add_harmonic(
        &mut self,
        output: Output,
        harmonic: &HarmonicEffect,
        note_value: i16,
        initial_key: i32,
        span: Span,
        velocity: i16,
    ) -> i32 {
        if matches!(harmonic, HarmonicEffect::Semi) {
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
            // the points of a corrupt file may go back in time
            let length = next_bend_start.saturating_sub(bend_start);
            let width = length as f32 / (next_value - value).abs() as f32;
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
            output.source,
            output.note_channel(),
            0xE0,
            data1,
            data2,
        ));
    }
}

/// How long a slide into or out of a note takes: half the note at most.
fn slide_in_out_length(span: Span) -> u32 {
    (span.duration / 2).min(SLIDE_IN_OUT_MAX_LENGTH)
}

/// The key a harmonic sounds at, from the fretted key, like TuxGuitar.
pub(super) fn harmonic_key(harmonic: &HarmonicEffect, note_value: i16, initial_key: i32) -> i32 {
    match harmonic {
        // the harmonic of the fret the note sits on, if it has one
        HarmonicEffect::Natural => NATURAL_FREQUENCIES
            .iter()
            .find(|(harmonic_value, _)| note_value % 12 == (harmonic_value % 12) as i16)
            .map_or(initial_key, |(_, frequency)| {
                initial_key + frequency - i32::from(note_value)
            }),
        HarmonicEffect::Semi | HarmonicEffect::ArtificialPitch { .. } => {
            initial_key + NATURAL_FREQUENCIES[0].1
        }
        HarmonicEffect::Artificial { interval } | HarmonicEffect::Pinch { interval } => {
            let data = (*interval).min(NATURAL_FREQUENCIES.len() - 1);
            initial_key + NATURAL_FREQUENCIES[data].1
        }
        // like TuxGuitar, an unmatched tap interval still plays an octave harmonic
        HarmonicEffect::Tapped { right_hand_fret } => right_hand_fret
            .and_then(|right_hand_fret| {
                NATURAL_FREQUENCIES.iter().find(|(harmonic_value, _)| {
                    i16::from(right_hand_fret).saturating_sub(note_value) == *harmonic_value as i16
                })
            })
            .map_or(initial_key + NATURAL_FREQUENCIES[0].1, |(_, frequency)| {
                initial_key + frequency
            }),
    }
}
