//! Palm mute and let ring, drawn across the notes they last as scores write
//! them: a label where the effect starts, then a dashed line to its end.

use super::columns::{Column, measure_columns};
use super::effects::ANNOTATION_TEXT_SIZE;
use crate::parser::model::{Measure, Note, NoteType};
use crate::ui::utils::TablatureColors;
use iced::advanced::text::Shaping::Auto;
use iced::widget::canvas::{Frame, LineDash, Path, Stroke, Text};
use iced::{Point, Renderer};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SpanEffect {
    LetRing,
    PalmMute,
}

impl SpanEffect {
    pub(super) const ALL: [Self; 2] = [Self::LetRing, Self::PalmMute];

    const fn marks(self, note: &Note) -> bool {
        match self {
            Self::LetRing => note.effect.let_ring,
            Self::PalmMute => note.effect.palm_mute,
        }
    }

    /// Whether a beat of `measures[measure_id]` is under the effect.
    fn is_on(self, measures: &[Measure], measure_id: usize, voice: usize, beat: usize) -> bool {
        let notes = &measures[measure_id].voices[voice].beats[beat].notes;
        notes.iter().any(|note| {
            self.marks(note)
                // files may leave the mark out of a tie, which holds a note
                // still ringing; a palm mute is about the attack, so it ends
                || self == Self::LetRing
                    && note.kind == NoteType::Tie
                    && holds_a_ringing_note(measures, measure_id, voice, beat, note.string)
        })
    }

    const fn label(self) -> &'static str {
        match self {
            Self::LetRing => "L.R",
            Self::PalmMute => "P.M",
        }
    }

    /// The label of a run carried over from the line above.
    const fn reminder(self) -> &'static str {
        match self {
            Self::LetRing => "(L.R)",
            Self::PalmMute => "(P.M)",
        }
    }
}

/// Whether the tie on `string` comes from a note let ring, through the ties
/// before it.
fn holds_a_ringing_note(
    measures: &[Measure],
    measure_id: usize,
    voice: usize,
    beat: usize,
    string: i8,
) -> bool {
    let earlier = measures[..measure_id]
        .iter()
        .rev()
        .filter_map(|measure| measure.voices.get(voice))
        .flat_map(|voice| voice.beats.iter().rev());
    measures[measure_id].voices[voice].beats[..beat]
        .iter()
        .rev()
        .chain(earlier)
        .filter(|beat| !beat.empty)
        .find_map(|beat| {
            let rings = |note| SpanEffect::LetRing.marks(note);
            match beat.notes.iter().find(|note| note.string == string) {
                Some(note) if rings(note) => Some(true),
                Some(note) if note.kind == NoteType::Tie => None,
                Some(_) => Some(false),
                // it rings on under the other strings, until they stop to
                None if beat.notes.iter().any(rings) => None,
                None => Some(false),
            }
        })
        .unwrap_or(false)
}

/// Consecutive columns under the same effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct EffectRun {
    pub(super) effect: SpanEffect,
    pub(super) first: usize,
    pub(super) last: usize,
    /// Whether it carries on from the previous measure.
    pub(super) from_previous: bool,
    /// Whether it carries on into the next measure.
    pub(super) into_next: bool,
}

/// Whether each column of a measure is under `effect`, in any voice.
///
/// A beat of a voice lasts until the next one of that voice, a rest included:
/// the notes another voice plays meanwhile don't interrupt its effect.
fn covered_columns(
    effect: SpanEffect,
    measures: &[Measure],
    measure_id: usize,
    columns: &[Column],
) -> Vec<bool> {
    let mut covered = vec![false; columns.len()];
    for (voice_index, voice) in measures[measure_id].voices.iter().enumerate() {
        let on: Vec<bool> = (0..voice.beats.len())
            .map(|beat| effect.is_on(measures, measure_id, voice_index, beat))
            .collect();
        if !on.contains(&true) {
            continue;
        }
        for (column, covered) in columns.iter().zip(&mut covered) {
            let playing = column
                .beats
                .iter()
                .find(|&&(voice, _)| voice == voice_index)
                .map(|&(_, beat)| beat)
                .or_else(|| {
                    voice
                        .beats
                        .iter()
                        .rposition(|beat| beat.start <= column.start)
                });
            *covered |= playing.is_some_and(|beat| on[beat]);
        }
    }
    covered
}

fn starts_under(effect: SpanEffect, measures: &[Measure], measure_id: usize) -> bool {
    let columns = measure_columns(&measures[measure_id]);
    covered_columns(effect, measures, measure_id, &columns).first() == Some(&true)
}

fn ends_under(effect: SpanEffect, measures: &[Measure], measure_id: usize) -> bool {
    let voices = &measures[measure_id].voices;
    voices.iter().enumerate().any(|(index, voice)| {
        let last = voice.beats.len().checked_sub(1);
        last.is_some_and(|beat| effect.is_on(measures, measure_id, index, beat))
    })
}

/// The runs of `effect` in `measures[measure_id]`, whose columns are given.
pub(super) fn effect_runs(
    effect: SpanEffect,
    measures: &[Measure],
    measure_id: usize,
    columns: &[Column],
) -> Vec<EffectRun> {
    let covered = covered_columns(effect, measures, measure_id, columns);
    let mut runs: Vec<EffectRun> = Vec::new();
    for (index, _) in covered.iter().enumerate().filter(|&(_, &covered)| covered) {
        match runs.last_mut() {
            Some(run) if run.last + 1 == index => run.last = index,
            _ => runs.push(EffectRun {
                effect,
                first: index,
                last: index,
                from_previous: false,
                into_next: false,
            }),
        }
    }
    if let Some(run) = runs.first_mut().filter(|run| run.first == 0) {
        run.from_previous = measure_id > 0 && ends_under(effect, measures, measure_id - 1);
    }
    if let Some(run) = runs
        .last_mut()
        .filter(|run| run.last + 1 == columns.len() && ends_under(effect, measures, measure_id))
    {
        let next = measure_id + 1;
        run.into_next = next < measures.len() && starts_under(effect, measures, next);
    }
    runs
}

/// Draw a run in its row at `y`. `edges` are the sides of the measure's
/// columns, `width` the one of the measure.
pub(super) fn draw_effect_run(
    frame: &mut Frame<Renderer>,
    colors: TablatureColors,
    run: EffectRun,
    edges: &[f32],
    is_first_on_line: bool,
    width: f32,
    y: f32,
) {
    // the advance of the monospace font, for its size
    const CHAR_WIDTH: f32 = ANNOTATION_TEXT_SIZE * 0.6;
    const LABEL_GAP: f32 = 3.0;
    // the line stops short of the next note
    const END_GAP: f32 = 6.0;
    const HOOK: f32 = 4.0;
    // a shorter line does not read as one: the label is enough
    const MIN_LINE: f32 = 6.0;

    let label = match (run.from_previous, is_first_on_line) {
        (false, _) => Some(run.effect.label()),
        (true, true) => Some(run.effect.reminder()),
        (true, false) => None,
    };
    let start = if let Some(label) = label {
        let x = edges[run.first] - 3.0;
        frame.fill_text(Text {
            shaping: Auto,
            content: label.to_string(),
            color: colors.foreground,
            size: ANNOTATION_TEXT_SIZE.into(),
            position: Point::new(x, y),
            ..Text::default()
        });
        x + label.len() as f32 * CHAR_WIDTH + LABEL_GAP
    } else {
        0.0
    };
    let end = if run.into_next {
        width
    } else {
        edges[run.last + 1] - END_GAP
    };
    if end - start < MIN_LINE {
        return;
    }
    let line_y = y + ANNOTATION_TEXT_SIZE * 0.65;
    let stroke = Stroke::default()
        .with_width(0.8)
        .with_color(colors.foreground);
    frame.stroke(
        &Path::line(Point::new(start, line_y), Point::new(end, line_y)),
        Stroke {
            line_dash: LineDash {
                segments: &[3.0, 3.0],
                offset: 0,
            },
            ..stroke
        },
    );
    if !run.into_next {
        frame.stroke(
            &Path::line(Point::new(end, line_y), Point::new(end, line_y + HOOK)),
            stroke,
        );
    }
}
