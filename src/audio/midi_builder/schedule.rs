//! Resolve note timing and mutually exclusive effects before routing a note.
use super::pitch::PitchEffect;
use super::{CC_EXPRESSION, MeasureContext, MidiBuilder, Output, Span};
use crate::parser::model::{
    Beat, GraceEffect, Measure, Note, NoteType, QUARTER_TIME, TremoloPickingEffect, TrillEffect,
};

use super::effects::{
    DEFAULT_DURATION_DEAD, TripletAdjustment, apply_duration_effect, apply_static_duration,
    apply_triplet_feel, apply_velocity_effect, compute_stroke_offsets, next_note_on_string,
    previous_note_on_string,
};

#[derive(Clone, Copy)]
pub(super) enum NoteAction<'a> {
    Drum,
    Trill(&'a TrillEffect),
    Tremolo(&'a TremoloPickingEffect),
    Single(Option<PitchEffect<'a>>),
}

impl<'a> NoteAction<'a> {
    /// Repeated notes take priority over the shared pitch wheel.
    pub(super) fn resolve(
        note: &'a Note,
        percussion: bool,
        slide_target: impl FnOnce() -> Option<(u32, i16)>,
    ) -> Self {
        let e = &note.effect;
        match (&e.trill, &e.tremolo_picking, percussion) {
            (Some(trill), _, false) => Self::Trill(trill),
            (_, Some(picking), _) => Self::Tremolo(picking),
            (_, _, true) => Self::Drum,
            _ => Self::Single(match (&e.bend, &e.tremolo_bar, &e.slide, e.vibrato) {
                (Some(bend), _, _, _) => Some(PitchEffect::Bend(bend)),
                (_, Some(bar), _, _) => Some(PitchEffect::Whammy(bar)),
                (_, _, Some(slide), _) => {
                    let target = if slide.reaches_next() {
                        slide_target()
                    } else {
                        None
                    };
                    Some(PitchEffect::Slide(slide, target))
                }
                (_, _, _, true) => Some(PitchEffect::Vibrato),
                _ => None,
            }),
        }
    }

    pub(super) fn uses_effect_channel(self, note: &Note, percussion: bool) -> bool {
        !percussion && (note.effect.grace.is_some() || matches!(self, Self::Single(Some(_))))
    }
}

struct ScheduledNote<'a> {
    note: &'a Note,
    action: NoteAction<'a>,
    base_key: i32,
    span: Span,
    velocity: i16,
}

impl MidiBuilder {
    pub(super) fn add_beat_events(&mut self, context: &MeasureContext, measure: &Measure) {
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
                        .get(context.playback_order[context.playback_index].0 + 1)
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

    pub(super) fn add_notes(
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
        let tempo = header.tempo_at(beat.start);
        let beat_duration = triplet_adj.duration;
        let stroke = &beat.effect.stroke;
        // like TuxGuitar, the strum speed follows the written duration, not
        // the one the triplet feel gives the beat
        let stroke_increment = stroke.increment_for_duration(beat.duration.time());
        // pre-compute per-string stroke offsets (only for strings with non-tied notes)
        let stroke_offsets = compute_stroke_offsets(beat, stroke_increment, strings.len());
        for note in &beat.notes {
            if note.kind == NoteType::Tie {
                continue;
            }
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
            let duration = apply_duration_effect(context, voice_id, beat_id, note, beat_duration);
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
            let action = NoteAction::resolve(note, output.percussion, || {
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
            });
            let plan = ScheduledNote {
                action,
                note,
                span,
                // the tuning of a corrupt file can be anything: bounded, the
                // frets and harmonics added to it can't overflow
                base_key: track
                    .offset
                    .saturating_add(string_tuning)
                    .clamp(i16::MIN.into(), i16::MAX.into()),
                velocity: apply_velocity_effect(note, previous_note, midi_channel),
            };
            self.play_note(output, plan, playback_order[playback_index].1, tempo);
        }
    }

    fn play_note(&mut self, output: Output, plan: ScheduledNote, tick_offset: i64, tempo: u32) {
        let ScheduledNote {
            note,
            action,
            base_key,
            mut span,
            velocity,
        } = plan;
        let output = Output {
            bend_mode: action.uses_effect_channel(note, output.percussion),
            ..output
        };
        let fret_key = |fret: i8| base_key + i32::from(fret);
        // the fretted key, before any effect
        let initial_key = base_key + i32::from(note.value);

        if note.effect.fade_in {
            self.add_fade_in(output, span);
        }

        if let Some(grace) = &note.effect.grace {
            let sounds = self.add_grace_note(
                output,
                grace,
                fret_key(grace.fret),
                tempo,
                &mut span,
                tick_offset,
            );
            if !sounds {
                return;
            }
        }

        match action {
            NoteAction::Trill(trill) => self.add_repeated_notes(
                output,
                [initial_key, fret_key(trill.fret)],
                trill.duration.time(),
                span,
                velocity,
            ),
            NoteAction::Tremolo(picking) => self.add_repeated_notes(
                output,
                [initial_key; 2],
                picking.duration.time(),
                span,
                velocity,
            ),
            NoteAction::Drum => self.add_note(output, initial_key, span, velocity),
            NoteAction::Single(pitch) => {
                if let Some(effect) = pitch {
                    self.apply_pitch(output, span, note.value, effect);
                }
                let key = note
                    .effect
                    .harmonic
                    .as_ref()
                    .map_or(initial_key, |harmonic| {
                        self.add_harmonic(output, harmonic, note.value, initial_key, span, velocity)
                    });
                self.add_note(output, key, span, velocity);
            }
        }
    }

    /// Raise the channel expression over the note, then restore it.
    pub(super) fn add_fade_in(&mut self, output: Output, span: Span) {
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
    /// Returns whether the note has any time left to sound: a grace note as
    /// long as its note takes all of it, and the note is not played, as its
    /// release would land on the next note and cut it.
    pub(super) fn add_grace_note(
        &mut self,
        output: Output,
        grace: &GraceEffect,
        grace_key: i32,
        tempo: u32,
        span: &mut Span,
        tick_offset: i64,
    ) -> bool {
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
        span.duration > 0
    }

    /// Fill the note's span with notes of `step` ticks, alternating between
    /// the two keys. Like TuxGuitar, a span too short plays nothing.
    pub(super) fn add_repeated_notes(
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
}
