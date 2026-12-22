//! Navigation signs above the staff: the segno and coda a jump lands on, at
//! the start of their measure, and the jumps with the fine at its end, where
//! playback leaves the measure.

use super::layout::Staff;
use crate::parser::model::{DirectionJump, DirectionTarget, MeasureHeader};
use crate::ui::utils::TablatureColors;
use iced::advanced::text::Shaping::Auto;
use iced::widget::canvas::{Frame, Path, Stroke, Text};
use iced::widget::text::Alignment;
use iced::{Color, Point, Renderer};

// The signs are drawn as shapes rather than glyphs: the fonts holding the
// musical symbols are missing from many systems. Their height:
const SIGN_SIZE: f32 = 13.0;
const SIGN_GAP: f32 = 3.0;
const TEXT_SIZE: f32 = 10.0;
// Room taken by a character of the text, as drawn.
const TEXT_CHAR_WIDTH: f32 = 5.0;
// Inset of the labels from the bar lines, and from the top of the row.
const LEFT_INSET: f32 = 2.0;
const RIGHT_INSET: f32 = 4.0;
const TOP_INSET: f32 = 2.0;
// Least room between the signs and the text, when a measure has both.
const GAP: f32 = 20.0;

/// A sign a jump lands on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sign {
    Segno,
    Coda,
}

impl Sign {
    /// Its width, drawn `size` high.
    fn width(self, size: f32) -> f32 {
        match self {
            Self::Segno => size * 0.75,
            Self::Coda => size,
        }
    }
}

/// The mark of a measure in the track overview: the sign a jump lands on,
/// else the way its jump goes, back (D.C. and D.S.) or ahead (To Coda).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectionMark {
    Sign(Sign),
    Back,
    Ahead,
}

/// Draw the signs of the measure in the directions row.
pub(super) fn draw_directions(
    frame: &mut Frame<Renderer>,
    colors: TablatureColors,
    staff: Staff,
    header: &MeasureHeader,
    width: f32,
) {
    let y = staff.rows.direction_y() + TOP_INSET;
    let mut x = LEFT_INSET;
    for sign in signs(header) {
        draw_sign(frame, sign, Point::new(x, y), SIGN_SIZE, colors.accent);
        x += sign.width(SIGN_SIZE) + SIGN_GAP;
    }
    let text = end_text(header);
    if !text.is_empty() {
        frame.fill_text(Text {
            shaping: Auto,
            content: text,
            color: colors.accent,
            size: TEXT_SIZE.into(),
            position: Point::new(width - RIGHT_INSET, y + (SIGN_SIZE - TEXT_SIZE) / 2.0 - 1.0),
            align_x: Alignment::Right,
            ..Text::default()
        });
    }
}

/// The width a measure needs for its signs and its end text not to overlap.
pub(super) fn directions_width(header: &MeasureHeader) -> f32 {
    let signs: f32 = signs(header)
        .map(|sign| sign.width(SIGN_SIZE) + SIGN_GAP)
        .sum();
    let text = end_text(header).chars().count() as f32 * TEXT_CHAR_WIDTH;
    if signs + text == 0.0 {
        return 0.0;
    }
    LEFT_INSET + signs + GAP + text + RIGHT_INSET
}

/// The signs drawn at the start of the measure: a double segno or coda
/// draws its sign twice.
fn signs(header: &MeasureHeader) -> impl Iterator<Item = Sign> + '_ {
    header
        .targets
        .iter()
        .flat_map(|&target| -> &'static [Sign] {
            match target {
                DirectionTarget::Segno => &[Sign::Segno],
                DirectionTarget::SegnoSegno => &[Sign::Segno, Sign::Segno],
                DirectionTarget::Coda => &[Sign::Coda],
                DirectionTarget::DoubleCoda => &[Sign::Coda, Sign::Coda],
                DirectionTarget::Fine => &[],
            }
        })
        .copied()
}

/// Draw a sign `size` high, from its top left corner.
fn draw_sign(frame: &mut Frame<Renderer>, sign: Sign, origin: Point, size: f32, color: Color) {
    let line = (size / 9.0).max(1.0);
    let stroke = Stroke::default().with_color(color).with_width(line);
    let width = sign.width(size);
    let at = |x: f32, y: f32| Point::new(origin.x + x * width, origin.y + y * size);
    match sign {
        // a slanted S, a slash across it, and a dot on either side
        Sign::Segno => {
            let curve = Path::new(|p| {
                p.move_to(at(0.8, 0.2));
                p.bezier_curve_to(at(0.65, 0.0), at(0.15, 0.05), at(0.25, 0.32));
                p.bezier_curve_to(at(0.32, 0.5), at(0.7, 0.48), at(0.76, 0.68));
                p.bezier_curve_to(at(0.85, 0.95), at(0.35, 1.0), at(0.2, 0.8));
            });
            frame.stroke(&curve, stroke);
            frame.stroke(&Path::line(at(0.05, 0.95), at(0.95, 0.05)), stroke);
            frame.fill(&Path::circle(at(0.1, 0.58), line), color);
            frame.fill(&Path::circle(at(0.9, 0.42), line), color);
        }
        // a circle with a cross through it, reaching past it
        Sign::Coda => {
            let center = at(0.5, 0.5);
            frame.stroke(&Path::circle(center, size * 0.3), stroke);
            frame.stroke(&Path::line(at(0.5, 0.0), at(0.5, 1.0)), stroke);
            frame.stroke(&Path::line(at(0.0, 0.5), at(1.0, 0.5)), stroke);
        }
    }
}

/// The mark of the measure in the track overview, if any.
pub fn direction_mark(header: &MeasureHeader) -> Option<DirectionMark> {
    if let Some(sign) = signs(header).next() {
        return Some(DirectionMark::Sign(sign));
    }
    header.jumps.first().map(|jump| match jump {
        DirectionJump::DaCoda | DirectionJump::DaDoubleCoda => DirectionMark::Ahead,
        _ => DirectionMark::Back,
    })
}

/// Draw a mark `size` high, from its top left corner.
pub fn draw_direction_mark(
    frame: &mut Frame<Renderer>,
    mark: DirectionMark,
    origin: Point,
    size: f32,
    color: Color,
) {
    let arrow = match mark {
        DirectionMark::Sign(sign) => return draw_sign(frame, sign, origin, size, color),
        DirectionMark::Back => "\u{21A9}",  // ↩
        DirectionMark::Ahead => "\u{21AA}", // ↪
    };
    frame.fill_text(Text {
        shaping: Auto,
        content: arrow.to_string(),
        color,
        size: size.into(),
        position: Point::new(origin.x, origin.y - 1.0),
        ..Text::default()
    });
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
