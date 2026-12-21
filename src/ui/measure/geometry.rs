//! Horizontal layout shared by the canvas and pointer hit testing.
use super::columns::{Column, column_at_tick, measure_columns};
use super::directions::directions_width;
use super::layout::{
    BEAT_LENGTH, HALF_BEAT_LENGTH, MEASURE_NOTES_PADDING, MIN_BEAT_WIDTH, MIN_MEASURE_WIDTH,
    column_natural_width, lead_in_width, spacing_for_quarter,
};
use crate::parser::model::{Beat, Measure, MeasureHeader};
use iced::Color;

/// A beat being drawn, with the measure around it.
pub(super) struct BeatSlot<'a> {
    /// The measure's beats, to reach neighbouring notes.
    pub(super) beats: &'a [Beat],
    /// Where each of the measure's beats starts.
    pub(super) positions: &'a [f32],
    pub(super) index: usize,
    /// Room for the glyphs drawn after the note, up to the next beat's grace note.
    pub(super) span: f32,
    /// How much the measure was stretched from its natural width.
    pub(super) width_scale: f32,
    /// The color of its fret numbers: the accent when it has the focus.
    pub(super) color: Color,
    /// The row each of its notes is drawn on, when one differs from its
    /// string (a drum note moved off a row already used); empty otherwise.
    pub(super) rows: &'a [i8],
}

impl BeatSlot<'_> {
    pub(super) fn beat(&self) -> &Beat {
        &self.beats[self.index]
    }

    pub(super) fn x(&self) -> f32 {
        self.positions[self.index]
    }
}

#[derive(Debug)]
pub(super) struct MeasureGeometry {
    pub(super) columns: Vec<Column>,
    pub(super) beat_columns: Vec<Vec<Option<usize>>>,
    widths: Vec<f32>,
    lead_ins: Vec<f32>,
    natural_width: f32,
    start: f32,
    overhead: f32,
    /// The width the labels above the staff need, whatever the notes.
    label_width: f32,
    last_visible: usize,
}

pub(super) struct ScaledColumns {
    pub(super) edges: Vec<f32>,
    pub(super) scale: f32,
}

impl MeasureGeometry {
    pub(super) fn new(
        measure: &Measure,
        header: &MeasureHeader,
        has_time_signature: bool,
        lyrics: &[String],
    ) -> Self {
        let columns = measure_columns(measure);
        // the measure is spaced by its shortest note, of any voice drawn. A
        // beat flagged empty carries no time, so it has no say, as
        // TuxGuitar's own skips it. The fallback is for a measure with
        // nothing to space by: a floor here would widen the long notes it is
        // meant to protect
        let quarter_spacing = columns
            .iter()
            .flat_map(|column| &column.beats)
            .map(|&(voice, beat)| &measure.voices[voice].beats[beat])
            .filter(|beat| !beat.empty)
            .map(|beat| spacing_for_quarter(&beat.duration))
            .fold(0.0_f32, f32::max);
        let quarter_spacing = if quarter_spacing > 0.0 {
            quarter_spacing
        } else {
            MIN_BEAT_WIDTH
        };

        let mut beat_columns: Vec<_> = measure
            .voices
            .iter()
            .map(|voice| vec![None; voice.beats.len()])
            .collect();
        let mut lead_ins = Vec::with_capacity(columns.len());
        let mut last_visible = columns.len().saturating_sub(1);
        for (index, column) in columns.iter().enumerate() {
            let mut lead_in = 0.0_f32;
            for &(voice, beat) in &column.beats {
                beat_columns[voice][beat] = Some(index);
                let beat = &measure.voices[voice].beats[beat];
                if !beat.empty {
                    last_visible = index;
                }
                lead_in = lead_in.max(lead_in_width(beat));
            }
            lead_ins.push(lead_in);
        }
        let multiple_voices = columns.iter().any(Column::has_other_voices);
        let widths: Vec<_> = (0..columns.len())
            .map(|index| {
                column_natural_width(
                    measure,
                    &columns,
                    multiple_voices,
                    index,
                    quarter_spacing,
                    lyrics,
                )
            })
            .collect();
        let natural_width = widths.iter().sum();
        let mut start = MEASURE_NOTES_PADDING;
        let mut overhead = MEASURE_NOTES_PADDING * 2.0;
        if has_time_signature {
            start += BEAT_LENGTH;
            overhead += BEAT_LENGTH;
        }
        if header.repeat_open {
            start += BEAT_LENGTH;
            overhead += BEAT_LENGTH + HALF_BEAT_LENGTH;
        }
        if header.repeat_close > 0 {
            overhead += BEAT_LENGTH + HALF_BEAT_LENGTH;
        }
        Self {
            columns,
            beat_columns,
            widths,
            lead_ins,
            natural_width,
            start,
            overhead,
            label_width: directions_width(header),
            last_visible,
        }
    }

    pub(super) fn width(&self) -> f32 {
        (self.overhead + self.natural_width.max(MIN_MEASURE_WIDTH)).max(self.label_width)
    }

    pub(super) fn scaled(&self, width: f32) -> ScaledColumns {
        let scale = if self.natural_width > 0.0 {
            (width - self.overhead).max(0.0) / self.natural_width
        } else {
            1.0
        };
        ScaledColumns {
            edges: column_edges(self.start, &self.widths, scale),
            scale,
        }
    }

    pub(super) fn beat_at_x(&self, x: f32, width: f32) -> usize {
        let layout = self.scaled(width);
        let index = layout.edges[1..].partition_point(|&end| end <= x);
        index.min(self.last_visible)
    }

    pub(super) fn span(&self, column: usize, scale: f32) -> f32 {
        self.widths[column] * scale - self.lead_ins.get(column + 1).copied().unwrap_or_default()
    }

    /// Where each beat of a voice starts: at its column, or for a beat not
    /// drawn (a rest of a voice past the first) where its tick falls between
    /// the columns around it, so neighbouring notes still find their way.
    pub(super) fn voice_positions(
        &self,
        measure: &Measure,
        voice: usize,
        column_x: &[f32],
    ) -> Vec<f32> {
        measure.voices[voice]
            .beats
            .iter()
            .enumerate()
            .map(|(index, beat)| {
                if let Some(column) = self.beat_columns[voice][index] {
                    return column_x[column];
                }
                let at = column_at_tick(&self.columns, beat.start);
                let (Some(column), Some(&x)) = (self.columns.get(at), column_x.get(at)) else {
                    return column_x.first().copied().unwrap_or(0.0);
                };
                match (self.columns.get(at + 1), column_x.get(at + 1)) {
                    (Some(next), Some(&next_x)) if next.start > column.start => {
                        let progress = beat.start.saturating_sub(column.start) as f32
                            / (next.start - column.start) as f32;
                        x + (next_x - x) * progress.min(1.0)
                    }
                    _ => x,
                }
            })
            .collect()
    }
}

/// Include the last right edge so a click on a boundary selects the next beat.
pub(super) fn column_edges(start: f32, widths: &[f32], scale: f32) -> Vec<f32> {
    let mut x = start;
    let mut edges = Vec::with_capacity(widths.len() + 1);
    edges.push(x);
    for width in widths {
        x += width * scale;
        edges.push(x);
    }
    edges
}
