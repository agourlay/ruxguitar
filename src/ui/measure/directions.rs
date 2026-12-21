//! Navigation signs above the staff: the segno and coda a jump lands on, at
//! the start of their measure, and the jumps with the fine at its end, where
//! playback leaves the measure.

use super::layout::Staff;
use crate::parser::model::{DirectionJump, DirectionTarget, MeasureHeader};
use crate::ui::utils::TablatureColors;
use iced::advanced::text::Shaping::Auto;
use iced::widget::canvas::{Frame, Text};
use iced::widget::text::Alignment;
use iced::{Point, Renderer};

// The sign glyphs, from the same Unicode block as the tempo sign, need a
// larger size than the text to read at the same height.
const SIGN_SIZE: f32 = 16.0;
const TEXT_SIZE: f32 = 10.0;
// Room taken by a sign glyph, and by a character of the text, as drawn.
const SIGN_WIDTH: f32 = 12.0;
const TEXT_CHAR_WIDTH: f32 = 5.0;
// Inset of the labels from the bar lines.
const LEFT_INSET: f32 = 2.0;
const RIGHT_INSET: f32 = 4.0;
// Least room between the signs and the text, when a measure has both.
const GAP: f32 = 20.0;

/// Draw the signs of the measure in the directions row.
pub(super) fn draw_directions(
    frame: &mut Frame<Renderer>,
    colors: TablatureColors,
    staff: Staff,
    header: &MeasureHeader,
    width: f32,
) {
    let y = staff.rows.direction_y();
    let mut x = LEFT_INSET;
    for sign in signs(header) {
        frame.fill_text(Text {
            shaping: Auto,
            content: sign.to_string(),
            color: colors.accent,
            size: SIGN_SIZE.into(),
            position: Point::new(x, y),
            ..Text::default()
        });
        x += SIGN_WIDTH;
    }
    let text = end_text(header);
    if !text.is_empty() {
        frame.fill_text(Text {
            shaping: Auto,
            content: text,
            color: colors.accent,
            size: TEXT_SIZE.into(),
            position: Point::new(width - RIGHT_INSET, y + (SIGN_SIZE - TEXT_SIZE) / 2.0),
            align_x: Alignment::Right,
            ..Text::default()
        });
    }
}

/// The width a measure needs for its signs and its end text not to overlap.
pub(super) fn directions_width(header: &MeasureHeader) -> f32 {
    let signs = signs(header).count() as f32 * SIGN_WIDTH;
    let text = end_text(header).chars().count() as f32 * TEXT_CHAR_WIDTH;
    if signs + text == 0.0 {
        return 0.0;
    }
    LEFT_INSET + signs + GAP + text + RIGHT_INSET
}

/// The glyphs drawn at the start of the measure, one per sign: a double
/// segno or coda doubles its glyph.
fn signs(header: &MeasureHeader) -> impl Iterator<Item = &'static str> + '_ {
    // 𝄋 https://unicodeplus.com/U+1D10B and 𝄌 https://unicodeplus.com/U+1D10C
    const SEGNO: &str = "\u{1D10B}";
    const CODA: &str = "\u{1D10C}";
    header
        .targets
        .iter()
        .flat_map(|&target| -> &'static [&'static str] {
            match target {
                DirectionTarget::Segno => &[SEGNO],
                DirectionTarget::SegnoSegno => &[SEGNO, SEGNO],
                DirectionTarget::Coda => &[CODA],
                DirectionTarget::DoubleCoda => &[CODA, CODA],
                DirectionTarget::Fine => &[],
            }
        })
        .copied()
}

/// The text written at the end of the measure: the fine, then the jumps.
fn end_text(header: &MeasureHeader) -> String {
    let fine = header
        .targets
        .contains(&DirectionTarget::Fine)
        .then_some("Fine");
    let jumps = header.jumps.iter().map(|&jump| jump_label(jump));
    fine.into_iter().chain(jumps).collect::<Vec<_>>().join(", ")
}

/// The mark of the measure in the track overview, one glyph wide: the sign
/// a jump lands on, else the way its jump goes, back (D.C. and D.S.) or
/// ahead (To Coda).
pub fn direction_glyph(header: &MeasureHeader) -> Option<&'static str> {
    if let Some(sign) = signs(header).next() {
        return Some(sign);
    }
    header.jumps.first().map(|jump| match jump {
        DirectionJump::DaCoda | DirectionJump::DaDoubleCoda => "\u{21AA}", // ↪
        _ => "\u{21A9}",                                                   // ↩
    })
}

/// The signs and jumps of the measure in words, for a tooltip.
pub fn direction_text(header: &MeasureHeader) -> Option<String> {
    let targets = header.targets.iter().map(|&target| target_name(target));
    let jumps = header.jumps.iter().map(|&jump| jump_label(jump));
    let text = targets.chain(jumps).collect::<Vec<_>>().join(", ");
    (!text.is_empty()).then_some(text)
}

const fn target_name(target: DirectionTarget) -> &'static str {
    match target {
        DirectionTarget::Segno => "Segno",
        DirectionTarget::SegnoSegno => "Segno Segno",
        DirectionTarget::Coda => "Coda",
        DirectionTarget::DoubleCoda => "Double Coda",
        DirectionTarget::Fine => "Fine",
    }
}

/// A jump as scores write it.
const fn jump_label(jump: DirectionJump) -> &'static str {
    match jump {
        DirectionJump::DaCapo => "D.C.",
        DirectionJump::DaCapoAlCoda => "D.C. al Coda",
        DirectionJump::DaCapoAlDoubleCoda => "D.C. al Double Coda",
        DirectionJump::DaCapoAlFine => "D.C. al Fine",
        DirectionJump::DaSegno => "D.S.",
        DirectionJump::DaSegnoAlCoda => "D.S. al Coda",
        DirectionJump::DaSegnoAlDoubleCoda => "D.S. al Double Coda",
        DirectionJump::DaSegnoAlFine => "D.S. al Fine",
        DirectionJump::DaSegnoSegno => "D.S.S.",
        DirectionJump::DaSegnoSegnoAlCoda => "D.S.S. al Coda",
        DirectionJump::DaSegnoSegnoAlDoubleCoda => "D.S.S. al Double Coda",
        DirectionJump::DaSegnoSegnoAlFine => "D.S.S. al Fine",
        DirectionJump::DaCoda => "To Coda",
        DirectionJump::DaDoubleCoda => "To Double Coda",
    }
}
