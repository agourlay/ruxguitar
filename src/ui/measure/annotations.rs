//! Shared labels for sizing and drawing effects.
use crate::parser::model::{Beat, GraceEffect, HarmonicEffect, NoteEffect, SlapEffect};

/// An effect annotation stacked above a beat, one per line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Annotation {
    Text(&'static str),
    /// A wavy line along the beat, like TuxGuitar's `paintVibrato`.
    Vibrato,
    /// "Tr" followed by a wavy line, like TuxGuitar's `paintTrill`.
    Trill,
    /// A small V, like TuxGuitar's `paintTremoloBar`.
    TremoloBar,
}

/// Effect annotations stacked above a beat, deduplicated across its notes.
/// Shared by the row sizing and the drawing so both agree on the height.
pub(super) fn beat_annotations(beat: &Beat) -> Vec<Annotation> {
    let mut annotations: Vec<Annotation> = beat
        .notes
        .iter()
        .flat_map(|note| above_note_effect_annotation(&note.effect))
        .collect();
    annotations.sort_unstable();
    annotations.dedup();
    annotations
}

/// Label of a grace note: its fret, or a cross when it is dead.
pub(super) fn grace_label(grace: &GraceEffect) -> String {
    if grace.is_dead {
        "x".to_string()
    } else {
        grace.fret.to_string()
    }
}

// Similar to `https://www.tuxguitar.app/files/1.6.0/desktop/help/edit_effects.html`
pub(super) fn above_note_effect_annotation(note_effect: &NoteEffect) -> Vec<Annotation> {
    let mut texts: Vec<&'static str> = vec![];
    if note_effect.accentuated_note {
        texts.push(">");
    }
    if note_effect.heavy_accentuated_note {
        texts.push("^");
    }
    if note_effect.palm_mute {
        texts.push("P.M");
    }
    if note_effect.let_ring {
        texts.push("L.R");
    }
    if note_effect.fade_in {
        texts.push("<");
    }
    if let Some(harmonic) = &note_effect.harmonic {
        match harmonic {
            HarmonicEffect::Natural => texts.push("N.H"),
            HarmonicEffect::Artificial { .. } | HarmonicEffect::ArtificialPitch { .. } => {
                texts.push("A.H");
            }
            HarmonicEffect::Tapped { .. } => texts.push("T.H"),
            HarmonicEffect::Pinch { .. } => texts.push("P.H"),
            HarmonicEffect::Semi => texts.push("S.H"),
        }
    }
    match note_effect.slap {
        SlapEffect::Tapping => texts.push("T"),
        SlapEffect::Slapping => texts.push("S"),
        SlapEffect::Popping => texts.push("P"),
        SlapEffect::None => {}
    }
    let mut annotations: Vec<Annotation> = texts.into_iter().map(Annotation::Text).collect();
    if note_effect.vibrato {
        annotations.push(Annotation::Vibrato);
    }
    if note_effect.trill.is_some() {
        annotations.push(Annotation::Trill);
    }
    if note_effect.tremolo_bar.is_some() {
        annotations.push(Annotation::TremoloBar);
    }
    annotations
}
