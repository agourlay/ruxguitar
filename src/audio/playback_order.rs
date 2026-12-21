use crate::parser::model::{DirectionJump, DirectionTarget, MeasureHeader, QUARTER_TIME};

/// One constant-tempo segment in expanded playback order.
struct TempoPoint {
    tick: u32,
    bpm: u32,
    seconds: f64,
}

impl TempoPoint {
    fn seconds_at(&self, tick: u32) -> f64 {
        let ticks = tick.saturating_sub(self.tick);
        self.seconds
            + f64::from(ticks) * 60.0 / f64::from(QUARTER_TIME) / f64::from(self.bpm.max(1))
    }
}

struct MeasureTiming {
    score_start: u32,
    beat_ticks: u32,
    length: u32,
    /// Unused endings have no playback position.
    first_tick: Option<u32>,
}

/// All consumers use the same visits, including skipped and repeated endings.
pub struct PlaybackTimeline {
    pub(super) order: Vec<(usize, i64)>,
    measures: Vec<MeasureTiming>,
    tempos: Vec<TempoPoint>,
    end_tick: u32,
}

impl PlaybackTimeline {
    pub fn new(headers: &[MeasureHeader]) -> Self {
        let order = compute_playback_order(headers);
        let mut measures: Vec<_> = headers
            .iter()
            .map(|header| MeasureTiming {
                score_start: header.start,
                beat_ticks: header.time_signature.denominator.time(),
                length: header.length(),
                first_tick: None,
            })
            .collect();
        let mut tempos: Vec<TempoPoint> = Vec::new();
        let mut end_tick = 0;
        for &(measure, offset) in &order {
            let header = &headers[measure];
            let start = playback_tick(header.start, offset);
            measures[measure].first_tick.get_or_insert(start);
            end_tick = start.saturating_add(measures[measure].length);
            let changes = header
                .tempo_changes
                .iter()
                .map(|change| (start.saturating_add(change.offset), change.bpm));
            for (tick, bpm) in std::iter::once((start, header.tempo.value)).chain(changes) {
                if tempos.last().is_some_and(|point| point.bpm == bpm) {
                    continue;
                }
                let seconds = tempos.last().map_or(0.0, |point| point.seconds_at(tick));
                tempos.push(TempoPoint { tick, bpm, seconds });
            }
        }
        Self {
            order,
            measures,
            tempos,
            end_tick,
        }
    }

    pub(super) fn tempo_changes(&self, initial: u32) -> impl Iterator<Item = (u32, u32)> {
        self.tempos
            .iter()
            .enumerate()
            .filter(move |(i, point)| *i != 0 || point.bpm != initial)
            .map(|(_, point)| (point.tick, point.bpm))
    }

    fn segment(&self, tick: u32) -> Option<&TempoPoint> {
        let next = self.tempos.partition_point(|point| point.tick <= tick);
        self.tempos.get(next.saturating_sub(1))
    }

    pub(super) fn tempo_at(&self, tick: u32) -> Option<u32> {
        self.segment(tick).map(|point| point.bpm)
    }

    /// Elapsed and total seconds at the selected playback speed.
    pub fn time(&self, tick: u32, percentage: u32) -> (f64, f64) {
        let Some(last) = self.tempos.last() else {
            return (0.0, 0.0);
        };
        let scale = 100.0 / f64::from(percentage.max(1));
        let elapsed = self
            .segment(tick)
            .map_or(0.0, |point| point.seconds_at(tick.min(self.end_tick)));
        (elapsed * scale, last.seconds_at(self.end_tick) * scale)
    }

    pub(super) fn start_tick(&self) -> u32 {
        self.tempos
            .first()
            .map_or(super::midi_event::FIRST_TICK, |point| point.tick)
    }

    pub(super) fn count_in(&self, tick: u32) -> Option<(u32, u32)> {
        let (index, _) = self.position(tick)?;
        let measure = &self.measures[index];
        Some((measure.length, measure.beat_ticks))
    }

    /// Playback tick range `[start, end)` for an inclusive measure index range.
    ///
    /// The range covers the first playthrough of the selected measures that
    /// the playback reaches: measures it never reaches (e.g. an unused
    /// alternative ending) are skipped at either edge, and it ends with the
    /// first occurrence of the last reached measure, so a repeat closing after
    /// that measure is never pulled into the loop. A repeat inside the
    /// selection plays as written, even through measures before the selection.
    /// Returns `None` when no selected measure is ever played.
    pub(super) fn loop_range(
        &self,
        start_measure: usize,
        end_measure: usize,
    ) -> Option<MeasureLoop> {
        let selected = self.measures.get(start_measure..=end_measure)?;
        let (first_offset, start) = selected
            .iter()
            .enumerate()
            .find_map(|(offset, measure)| measure.first_tick.map(|tick| (offset, tick)))?;
        let end = selected.iter().rev().find_map(|measure| {
            measure
                .first_tick
                .map(|tick| tick.saturating_add(measure.length))
        })?;
        (end > start).then_some(MeasureLoop {
            first_measure: start_measure + first_offset,
            start_tick: start,
            end_tick: end,
        })
    }

    /// Seek to the first visit. An unused ending falls back to the
    /// nearest preceding measure that plays.
    pub fn seek_tick(&self, measure: usize) -> u32 {
        self.measures
            .get(..=measure)
            .unwrap_or_default()
            .iter()
            .rev()
            .find_map(|measure| measure.first_tick)
            .unwrap_or(0)
    }

    /// The measure and original score tick at this playback position.
    /// Before playback begins, use the start of the first played measure.
    pub fn position(&self, tick: u32) -> Option<(usize, u32)> {
        let next = self.order.partition_point(|&(measure, offset)| {
            playback_tick(self.measures[measure].score_start, offset) <= tick
        });
        let &(measure, offset) = self.order.get(next.saturating_sub(1))?;
        let start = self.measures[measure].score_start;
        let elapsed = tick.saturating_sub(playback_tick(start, offset));
        Some((measure, start.saturating_add(elapsed)))
    }
}

/// Compute the playback order of measures, expanding repeats and alternative endings.
///
/// Used by the MIDI builder to generate events at the correct ticks,
/// and by the tablature to map playback ticks back to visual measures.
/// Returns a Vec of (measure_index, tick_offset) pairs.
/// The tick_offset is the difference between the playback tick and the original measure tick.
///
/// Port of TuxGuitar's `MidiRepeatController` semantics:
/// - the first measure implicitly opens a repeat section
/// - a repeat_open marker restarts the section (Guitar Pro has no nested repeats)
///   and resets the counters only on its first pass
/// - the alternative ending bitmask latches from the first marked measure until
///   a repeat_close, so unmarked measures under a volta bracket inherit it
/// - a repeat_close on a skipped measure only clears the latch, it never jumps
/// - a repeat_close inside an alternative ending always jumps back; the section
///   ends by falling through an ending without a repeat_close
///
/// Navigation signs, which TuxGuitar ignores, are followed like alphaTab's
/// `MidiPlaybackController` does:
/// - a D.C. or D.S. jumps back once its measure and its repeats are played,
///   to the start or to the nearest segno; each jump is taken once
/// - on the way back the repeats play once, through the last ending, and
///   other D.C. or D.S. are ignored; without "al Coda" or "al Fine" the way
///   back lasts to the end of the song
/// - "al Coda" skips from the To Coda sign to the coda, where repeats count
///   again; "al Fine" stops at the fine
/// - a jump to a sign the score lacks is ignored
pub fn compute_playback_order(headers: &[MeasureHeader]) -> Vec<(usize, i64)> {
    let mut order: Vec<(usize, i64)> = Vec::new();
    // i64: keeps the accumulator itself from overflowing on absurd repeat
    // counts; downstream event ticks remain u32 (the practical timeline limit)
    let mut running_tick: i64 = i64::from(QUARTER_TIME); // same starting tick as parser

    let mut index: usize = 0;
    let mut last_played: i64 = -1; // highest measure index played so far
    let mut repeat_start_index: usize = 0;
    let mut repeat_open = true; // first measure implicitly opens a repeat
    let mut repeat_number: i8 = 0; // 0-based repetition counter
    let mut repeat_alternative: u8 = 0; // latched alternative ending bitmask

    // the D.C. or D.S. being followed, until its coda or fine
    let mut way_back: Option<DirectionJump> = None;
    // on the way back, the ending of the current group that plays: its last
    let mut last_ending: u8 = 0;
    let mut jumped = vec![false; headers.len()];

    while index < headers.len() {
        let header = &headers[index];
        let mut should_play = true;

        if header.repeat_open {
            repeat_start_index = index;
            repeat_open = true;
            // reset counters only on the first pass over this measure
            if index as i64 > last_played || way_back.is_some() {
                repeat_number = 0;
                repeat_alternative = 0;
            }
        } else {
            // latch the alternative ending bitmask from the first marked measure
            if repeat_alternative == 0 {
                repeat_alternative = header.repeat_alternative;
                if way_back.is_some() && repeat_alternative > 0 {
                    last_ending = last_ending_of_group(headers, index);
                }
            }
            // inside an alternative ending, the measure only plays if the
            // latched mask matches the current repetition, or the last ending
            // on the way back
            let pass = if way_back.is_some() {
                last_ending
            } else {
                repetition_bit(repeat_number)
            };
            if (repeat_open || way_back.is_some())
                && repeat_alternative > 0
                && repeat_alternative & pass == 0
            {
                should_play = false;
                // the close of a skipped ending terminates the latch but never jumps
                if header.repeat_close > 0 {
                    repeat_alternative = 0;
                }
            }
        }

        if should_play {
            last_played = last_played.max(index as i64);
            let tick_offset = running_tick - i64::from(header.start);
            order.push((index, tick_offset));
            running_tick += i64::from(header.length());

            if way_back.is_some() {
                // the way back plays each repeat once
                if header.repeat_close > 0 {
                    repeat_alternative = 0;
                }
            } else if repeat_open && header.repeat_close > 0 {
                if repeat_number < header.repeat_close || repeat_alternative > 0 {
                    repeat_number += 1;
                    repeat_alternative = 0;
                    index = repeat_start_index;
                    continue;
                }
                // done repeating
                repeat_open = false;
                repeat_number = 0;
                repeat_alternative = 0;
            }

            if way_back.and_then(DirectionJump::until) == Some(DirectionTarget::Fine)
                && header.targets.contains(&DirectionTarget::Fine)
            {
                break;
            }
            if !jumped[index]
                && let Some((jump, destination)) = jump_from(headers, index, way_back)
            {
                jumped[index] = true;
                repeat_number = 0;
                repeat_alternative = 0;
                if jump.is_to_coda() {
                    // the coda plays on as written, opening a repeat section
                    way_back = None;
                    repeat_open = true;
                    repeat_start_index = destination;
                } else {
                    way_back = Some(jump);
                    repeat_open = false;
                }
                index = destination;
                continue;
            }
        }
        index += 1;
    }

    order
}

/// The jump of measure `index` to follow, with the measure it lands on: a
/// D.C. or D.S. on the way forward, the To Coda of the "al Coda" being
/// followed back. A jump to a sign the score lacks is ignored.
fn jump_from(
    headers: &[MeasureHeader],
    index: usize,
    way_back: Option<DirectionJump>,
) -> Option<(DirectionJump, usize)> {
    headers[index].jumps.iter().find_map(|&jump| {
        let to_coda = jump.is_to_coda();
        let follow = if to_coda {
            way_back.is_some_and(|back| back.until() == jump.destination())
        } else {
            way_back.is_none()
        };
        if !follow {
            return None;
        }
        let destination = match jump.destination() {
            None => 0,
            // a segno is looked for backwards first, a coda forwards
            Some(target) => nearest_sign(headers, index, target, !to_coda)?,
        };
        Some((jump, destination))
    })
}

/// The measure carrying `target` closest to `index`, searching first in one
/// direction then in the other, like alphaTab: a score may repeat a sign.
fn nearest_sign(
    headers: &[MeasureHeader],
    index: usize,
    target: DirectionTarget,
    backwards_first: bool,
) -> Option<usize> {
    let has_target = |i: &usize| headers[*i].targets.contains(&target);
    let mut backwards = (0..=index).rev();
    let mut forwards = index..headers.len();
    if backwards_first {
        backwards
            .find(has_target)
            .or_else(|| forwards.find(has_target))
    } else {
        forwards
            .find(has_target)
            .or_else(|| backwards.find(has_target))
    }
}

/// The bit of the last ending in the group of alternative endings that
/// starts at `index`, the one played on the way back after a jump. Like the
/// playback, an ending latches over unmarked measures until its repeat_close.
fn last_ending_of_group(headers: &[MeasureHeader], index: usize) -> u8 {
    let mut endings = 0_u8;
    let mut latch = 0_u8;
    for header in &headers[index..] {
        if header.repeat_open {
            break;
        }
        if latch == 0 {
            latch = header.repeat_alternative;
            if latch == 0 {
                break;
            }
        }
        endings |= latch;
        if header.repeat_close > 0 {
            latch = 0;
        }
    }
    match endings.checked_ilog2() {
        Some(bit) => 1 << bit,
        None => 0,
    }
}

/// Translate a tick from the original timeline into the expanded playback timeline.
pub fn playback_tick(original_tick: u32, tick_offset: i64) -> u32 {
    (i64::from(original_tick) + tick_offset) as u32
}

/// A loop over a measure selection, on the playback timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeasureLoop {
    /// First selected measure the playback reaches, where each pass starts.
    pub first_measure: usize,
    pub start_tick: u32,
    /// Exclusive end tick.
    pub end_tick: u32,
}

/// Bit for the given repetition in an alternative ending bitmask.
/// Repetitions beyond the 8th never match.
const fn repetition_bit(repetition: i8) -> u8 {
    if repetition >= 0 && repetition < 8 {
        1 << repetition
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn repeat_restarts_tempo_and_time_includes_each_visit() {
        let header = MeasureHeader {
            start: QUARTER_TIME,
            repeat_close: 1,
            tempo: crate::parser::model::Tempo::new(120, None),
            tempo_changes: vec![crate::parser::model::TempoChange {
                offset: 3 * QUARTER_TIME,
                bpm: 60,
            }],
            ..Default::default()
        };
        let timeline = PlaybackTimeline::new(&[header]);
        let repeat = 5 * QUARTER_TIME;
        assert_eq!(timeline.tempo_at(repeat - 1), Some(60));
        assert_eq!(timeline.tempo_at(repeat), Some(120));
        assert_eq!(timeline.time(repeat, 100), (2.5, 5.0));
        assert_eq!(timeline.time(repeat + QUARTER_TIME, 50), (6.0, 10.0));
        assert_eq!(timeline.time(u32::MAX, 100), (5.0, 5.0));
        assert_eq!(timeline.tempo_changes(120).count(), 3);
    }

    use super::*;

    fn make_header(start: u32, repeat_open: bool, repeat_close: i8) -> MeasureHeader {
        MeasureHeader {
            start,
            repeat_open,
            repeat_close,
            ..MeasureHeader::default()
        }
    }

    #[test]
    fn no_repeats() {
        let headers = vec![
            make_header(960, false, 0),
            make_header(4800, false, 0),
            make_header(8640, false, 0),
        ];
        let order = compute_playback_order(&headers);
        assert_eq!(order.len(), 3);
        assert_eq!(order[0], (0, 0));
        assert_eq!(order[1], (1, 0));
        assert_eq!(order[2], (2, 0));
    }

    #[test]
    fn simple_repeat() {
        // |: M0 | M1 :|  M2
        // Plays: M0 M1 M0 M1 M2
        let measure_len = 3840_u32;
        let headers = vec![
            make_header(960, true, 0),
            make_header(960 + measure_len, false, 1),
            make_header(960 + measure_len * 2, false, 0),
        ];
        let order = compute_playback_order(&headers);
        let indices: Vec<usize> = order.iter().map(|(i, _)| *i).collect();
        assert_eq!(indices, vec![0, 1, 0, 1, 2]);

        // tick offsets: first pass is 0, second pass shifts by 2 measures
        assert_eq!(order[0].1, 0);
        assert_eq!(order[1].1, 0);
        assert_eq!(order[2].1, i64::from(measure_len) * 2);
        assert_eq!(order[3].1, i64::from(measure_len) * 2);
        assert_eq!(order[4].1, i64::from(measure_len) * 2);
    }

    #[test]
    fn repeat_three_times() {
        // |: M0 :| x3  M1
        // Plays: M0 M0 M0 M1
        let measure_len = 3840_u32;
        let headers = vec![
            make_header(960, true, 2),
            make_header(960 + measure_len, false, 0),
        ];
        let order = compute_playback_order(&headers);
        let indices: Vec<usize> = order.iter().map(|(i, _)| *i).collect();
        assert_eq!(indices, vec![0, 0, 0, 1]);
    }

    #[test]
    fn two_repeat_sections() {
        // |: M0 :|  |: M1 :|  M2
        // Plays: M0 M0 M1 M1 M2
        let measure_len = 3840_u32;
        let headers = vec![
            make_header(960, true, 1),
            make_header(960 + measure_len, true, 1),
            make_header(960 + measure_len * 2, false, 0),
        ];
        let order = compute_playback_order(&headers);
        let indices: Vec<usize> = order.iter().map(|(i, _)| *i).collect();
        assert_eq!(indices, vec![0, 0, 1, 1, 2]);
    }

    #[test]
    fn alternative_endings() {
        // |: M0 | M1[1.] :| M2[2.] | M3
        // Each ending carries its own close (as in real GP files); the last
        // ending has none and falls through.
        // Plays: M0 M1 M0 M2 M3
        let measure_len = 3840_u32;
        let headers = vec![
            make_header(960, true, 0),
            MeasureHeader {
                start: 960 + measure_len,
                repeat_alternative: 1,
                repeat_close: 1,
                ..MeasureHeader::default()
            },
            MeasureHeader {
                start: 960 + measure_len * 2,
                repeat_alternative: 2,
                ..MeasureHeader::default()
            },
            make_header(960 + measure_len * 3, false, 0),
        ];
        let order = compute_playback_order(&headers);
        let indices: Vec<usize> = order.iter().map(|(i, _)| *i).collect();
        assert_eq!(indices, vec![0, 1, 0, 2, 3]);
    }

    #[test]
    fn first_playback_ticks_carry_over_never_played_measures() {
        // |: M0 | M1[1.] :| M2[3.] :| M3
        // One repeat only: ending "3." never plays.
        // Plays: M0 M1 M0 M3
        let measure_len = 3840_u32;
        let headers = vec![
            make_header(960, true, 0),
            MeasureHeader {
                start: 960 + measure_len,
                repeat_alternative: 0b001,
                repeat_close: 1,
                ..MeasureHeader::default()
            },
            MeasureHeader {
                start: 960 + measure_len * 2,
                repeat_alternative: 0b100,
                repeat_close: 1,
                ..MeasureHeader::default()
            },
            make_header(960 + measure_len * 3, false, 0),
        ];
        let timeline = PlaybackTimeline::new(&headers);
        let indices: Vec<usize> = timeline.order.iter().map(|(i, _)| *i).collect();
        assert_eq!(indices, vec![0, 1, 0, 3]);

        // seeking to the never-played M2 falls back to M1's first playback tick
        let first_ticks: Vec<_> = (0..headers.len()).map(|m| timeline.seek_tick(m)).collect();
        assert_eq!(first_ticks, vec![960, 4800, 4800, 12480]);
    }

    #[test]
    fn three_alternatives() {
        // |: M0 | M1[1.] :| M2[2.] :| M3[3.] | M4
        // Plays: M0 M1 M0 M2 M0 M3 M4
        let measure_len = 3840_u32;
        let headers = vec![
            make_header(960, true, 0),
            MeasureHeader {
                start: 960 + measure_len,
                repeat_alternative: 1,
                repeat_close: 1,
                ..MeasureHeader::default()
            },
            MeasureHeader {
                start: 960 + measure_len * 2,
                repeat_alternative: 2,
                repeat_close: 1,
                ..MeasureHeader::default()
            },
            MeasureHeader {
                start: 960 + measure_len * 3,
                repeat_alternative: 4,
                ..MeasureHeader::default()
            },
            make_header(960 + measure_len * 4, false, 0),
        ];
        let order = compute_playback_order(&headers);
        let indices: Vec<usize> = order.iter().map(|(i, _)| *i).collect();
        assert_eq!(indices, vec![0, 1, 0, 2, 0, 3, 4]);
    }

    #[test]
    fn nested_repeats() {
        // |: M0 |: M1 :| M2 :|  M3
        // Guitar Pro has no nested repeats: the second open restarts the
        // section, and the outer close is ignored once the inner section
        // completed (TuxGuitar semantics).
        // Plays: M0 M1 M1 M2 M3
        let measure_len = 3840_u32;
        let headers = vec![
            make_header(960, true, 0),
            make_header(960 + measure_len, true, 1),
            make_header(960 + measure_len * 2, false, 1),
            make_header(960 + measure_len * 3, false, 0),
        ];
        let order = compute_playback_order(&headers);
        let indices: Vec<usize> = order.iter().map(|(i, _)| *i).collect();
        assert_eq!(indices, vec![0, 1, 1, 2, 3]);
    }

    #[test]
    fn repeat_close_without_open() {
        // M0 | M1 :|  M2
        // Plays: M0 M1 M0 M1 M2
        let measure_len = 3840_u32;
        let headers = vec![
            make_header(960, false, 0),
            make_header(960 + measure_len, false, 1),
            make_header(960 + measure_len * 2, false, 0),
        ];
        let order = compute_playback_order(&headers);
        let indices: Vec<usize> = order.iter().map(|(i, _)| *i).collect();
        assert_eq!(indices, vec![0, 1, 0, 1, 2]);
    }

    #[test]
    fn single_measure_repeat() {
        // |: M0 :|
        // Plays: M0 M0
        let headers = vec![make_header(960, true, 1)];
        let order = compute_playback_order(&headers);
        let indices: Vec<usize> = order.iter().map(|(i, _)| *i).collect();
        assert_eq!(indices, vec![0, 0]);
    }

    #[test]
    fn tick_offsets_are_consistent() {
        let measure_len = 3840_u32;
        let headers = vec![
            make_header(960, true, 0),
            make_header(960 + measure_len, false, 1),
            make_header(960 + measure_len * 2, false, 0),
        ];
        let order = compute_playback_order(&headers);
        let playback_ticks: Vec<i64> = order
            .iter()
            .map(|(idx, offset)| i64::from(headers[*idx].start) + offset)
            .collect();
        assert!(playback_ticks.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn alternative_on_last_pass_with_close() {
        // |: M0 | M1[1.+2.] :|
        // A close inside an alternative ending always jumps back, so M0 plays
        // once more before M1 (matching no further ending) falls through
        // (TuxGuitar semantics).
        // Plays: M0 M1 M0 M1 M0
        let measure_len = 3840_u32;
        let headers = vec![
            make_header(960, true, 0),
            MeasureHeader {
                start: 960 + measure_len,
                repeat_alternative: 3,
                repeat_close: 1,
                ..MeasureHeader::default()
            },
        ];
        let order = compute_playback_order(&headers);
        let indices: Vec<usize> = order.iter().map(|(i, _)| *i).collect();
        assert_eq!(indices, vec![0, 1, 0, 1, 0]);
    }

    #[test]
    fn empty() {
        let headers: Vec<MeasureHeader> = vec![];
        let order = compute_playback_order(&headers);
        assert!(order.is_empty());
    }

    #[test]
    fn trailing_alternative_after_close() {
        // |: M0 | M1[1.] :| M2[2.] | M3
        // The second ending lives after the closing measure; the repetition
        // counter must survive the repeat completing for M2 to match.
        // Plays: M0 M1 M0 M2 M3
        let measure_len = 3840_u32;
        let headers = vec![
            make_header(960, true, 0),
            MeasureHeader {
                start: 960 + measure_len,
                repeat_alternative: 1,
                repeat_close: 1,
                ..MeasureHeader::default()
            },
            MeasureHeader {
                start: 960 + measure_len * 2,
                repeat_alternative: 2,
                ..MeasureHeader::default()
            },
            make_header(960 + measure_len * 3, false, 0),
        ];
        let order = compute_playback_order(&headers);
        let indices: Vec<usize> = order.iter().map(|(i, _)| *i).collect();
        assert_eq!(indices, vec![0, 1, 0, 2, 3]);
    }

    #[test]
    fn completed_repeat_then_bare_close() {
        // |: M0 :|  M1 :|
        // A close without a new open after a completed section is ignored
        // (TuxGuitar semantics); it must not replay the song from measure 0.
        // Plays: M0 M0 M1
        let measure_len = 3840_u32;
        let headers = vec![
            make_header(960, true, 1),
            make_header(960 + measure_len, false, 1),
        ];
        let order = compute_playback_order(&headers);
        let indices: Vec<usize> = order.iter().map(|(i, _)| *i).collect();
        assert_eq!(indices, vec![0, 0, 1]);
    }

    #[test]
    fn bare_close_does_not_leak_into_next_repeat() {
        // M0 | M1 :|  |: M2 :|  M3
        // The jump back to measure 0 (which has no repeat_open) must not
        // corrupt the state of the later explicit repeat on M2.
        // Plays: M0 M1 M0 M1 M2 M2 M3
        let measure_len = 3840_u32;
        let headers = vec![
            make_header(960, false, 0),
            make_header(960 + measure_len, false, 1),
            make_header(960 + measure_len * 2, true, 1),
            make_header(960 + measure_len * 3, false, 0),
        ];
        let order = compute_playback_order(&headers);
        let indices: Vec<usize> = order.iter().map(|(i, _)| *i).collect();
        assert_eq!(indices, vec![0, 1, 0, 1, 2, 2, 3]);
    }

    #[test]
    fn sequential_sections_with_alternatives() {
        // |: M0 | M1[1.] :| M2[2.]  |: M3 | M4[1.] :| M5[2.]
        // The second section starts right after the first one; the repetition
        // counter must reset on its repeat_open for M4's first ending to match.
        // Plays: M0 M1 M0 M2 M3 M4 M3 M5
        let measure_len = 3840_u32;
        let alt = |idx: u32, repeat_alternative: u8, repeat_close: i8| MeasureHeader {
            start: 960 + measure_len * idx,
            repeat_alternative,
            repeat_close,
            ..MeasureHeader::default()
        };
        let headers = vec![
            make_header(960, true, 0),
            alt(1, 1, 1),
            alt(2, 2, 0),
            make_header(960 + measure_len * 3, true, 0),
            alt(4, 1, 1),
            alt(5, 2, 0),
        ];
        let order = compute_playback_order(&headers);
        let indices: Vec<usize> = order.iter().map(|(i, _)| *i).collect();
        assert_eq!(indices, vec![0, 1, 0, 2, 3, 4, 3, 5]);
    }

    #[test]
    fn measure_loop_tick_range_without_repeats() {
        let measure_len = 3840_u32;
        let headers: Vec<_> = (0..4)
            .map(|i| make_header(960 + measure_len * i, false, 0))
            .collect();
        let timeline = PlaybackTimeline::new(&headers);
        assert_eq!(
            timeline.loop_range(1, 2),
            Some(MeasureLoop {
                first_measure: 1,
                start_tick: 960 + measure_len,
                end_tick: 960 + measure_len * 3
            })
        );
        // last measure: ends with the song
        assert_eq!(
            timeline.loop_range(3, 3),
            Some(MeasureLoop {
                first_measure: 3,
                start_tick: 960 + measure_len * 3,
                end_tick: 960 + measure_len * 4
            })
        );
        // out of range
        assert_eq!(timeline.loop_range(2, 4), None);
    }

    #[test]
    fn measure_loop_tick_range_stops_before_repeat_jump() {
        // |: M0 | M1[1.] :| M2[2.] | M3
        // Plays: M0 M1 M0 M2 M3
        let measure_len = 3840_u32;
        let headers = vec![
            make_header(960, true, 0),
            MeasureHeader {
                start: 960 + measure_len,
                repeat_alternative: 1,
                repeat_close: 1,
                ..MeasureHeader::default()
            },
            MeasureHeader {
                start: 960 + measure_len * 2,
                repeat_alternative: 2,
                ..MeasureHeader::default()
            },
            make_header(960 + measure_len * 3, false, 0),
        ];
        let timeline = PlaybackTimeline::new(&headers);
        // looping the first ending alone must not replay M0
        assert_eq!(
            timeline.loop_range(1, 1),
            Some(MeasureLoop {
                first_measure: 1,
                start_tick: 960 + measure_len,
                end_tick: 960 + measure_len * 2
            })
        );
    }

    #[test]
    fn measure_loop_tick_range_skips_never_played_measures() {
        // |: M0 | M1[1.] :| M2[3.] :| M3
        // One repeat only: ending "3." never plays.
        // Plays: M0 M1 M0 M3
        let measure_len = 3840_u32;
        let headers = vec![
            make_header(960, true, 0),
            MeasureHeader {
                start: 960 + measure_len,
                repeat_alternative: 0b001,
                repeat_close: 1,
                ..MeasureHeader::default()
            },
            MeasureHeader {
                start: 960 + measure_len * 2,
                repeat_alternative: 0b100,
                repeat_close: 1,
                ..MeasureHeader::default()
            },
            make_header(960 + measure_len * 3, false, 0),
        ];
        let timeline = PlaybackTimeline::new(&headers);
        assert_eq!(timeline.measures[2].first_tick, None);
        let m1 = timeline.measures[1].first_tick.unwrap();
        let m3 = timeline.measures[3].first_tick.unwrap();
        // unplayed measure at the end: the loop stops after M1
        assert_eq!(
            timeline.loop_range(1, 2),
            Some(MeasureLoop {
                first_measure: 1,
                start_tick: m1,
                end_tick: m1 + measure_len
            })
        );
        // unplayed measure at the start: the loop starts on M3, not on
        // the M1 tick it would borrow for seeking
        assert_eq!(
            timeline.loop_range(2, 3),
            Some(MeasureLoop {
                first_measure: 3,
                start_tick: m3,
                end_tick: m3 + measure_len
            })
        );
        // nothing selected is ever played
        assert_eq!(timeline.loop_range(2, 2), None);
    }

    use DirectionJump::{DaCapo, DaCapoAlFine, DaCoda, DaSegno, DaSegnoAlCoda};
    use DirectionTarget::{Coda, Fine, Segno};

    /// One 4/4 measure per entry, with its navigation signs.
    fn score(signs: &[(&[DirectionTarget], &[DirectionJump])]) -> Vec<MeasureHeader> {
        signs
            .iter()
            .enumerate()
            .map(|(i, (targets, jumps))| MeasureHeader {
                start: 960 + 3840 * i as u32,
                targets: targets.to_vec(),
                jumps: jumps.to_vec(),
                ..MeasureHeader::default()
            })
            .collect()
    }

    /// The measures played, checking the playback ticks keep moving forward.
    fn played(headers: &[MeasureHeader]) -> Vec<usize> {
        let order = compute_playback_order(headers);
        let ticks: Vec<u32> = order
            .iter()
            .map(|&(i, offset)| playback_tick(headers[i].start, offset))
            .collect();
        assert!(ticks.windows(2).all(|w| w[1] == w[0] + 3840), "{ticks:?}");
        order.iter().map(|(i, _)| *i).collect()
    }

    #[test]
    fn da_segno_al_coda_goes_back_then_skips_to_the_coda() {
        let headers = score(&[
            (&[], &[]),
            (&[Segno], &[]),
            (&[], &[DaCoda]),
            (&[], &[]),
            (&[], &[DaSegnoAlCoda]),
            (&[Coda], &[]),
            (&[], &[]),
        ]);
        assert_eq!(played(&headers), [0, 1, 2, 3, 4, 1, 2, 5, 6]);
    }

    #[test]
    fn da_capo_al_fine_stops_at_the_fine() {
        let headers = score(&[(&[], &[]), (&[Fine], &[]), (&[], &[DaCapoAlFine])]);
        assert_eq!(played(&headers), [0, 1, 2, 0, 1]);
    }

    #[test]
    fn a_jump_is_taken_once() {
        let headers = score(&[(&[], &[]), (&[], &[DaCapo])]);
        assert_eq!(played(&headers), [0, 1, 0, 1]);
    }

    #[test]
    fn a_jump_without_its_sign_is_ignored() {
        let headers = score(&[(&[], &[]), (&[], &[DaSegno])]);
        assert_eq!(played(&headers), [0, 1]);
    }

    #[test]
    fn to_coda_is_only_followed_on_the_way_back_al_coda() {
        // a plain D.S. plays on to the end, past the To Coda sign
        let headers = score(&[
            (&[Segno], &[]),
            (&[], &[DaCoda]),
            (&[], &[DaSegno]),
            (&[Coda], &[]),
        ]);
        assert_eq!(played(&headers), [0, 1, 2, 0, 1, 2, 3]);
    }

    #[test]
    fn a_jump_waits_for_the_repeats_of_its_measure() {
        let mut headers = score(&[(&[Segno], &[]), (&[], &[DaSegno])]);
        headers[1].repeat_open = true;
        headers[1].repeat_close = 1;
        // the way back plays the repeat once
        assert_eq!(played(&headers), [0, 1, 1, 0, 1]);
    }

    #[test]
    fn the_way_back_plays_the_last_ending() {
        // |: M0 | M1[1.] :| M2[2.] To Coda | M3 D.S. al Coda | M4 coda
        let mut headers = score(&[
            (&[Segno], &[]),
            (&[], &[]),
            (&[], &[DaCoda]),
            (&[], &[DaSegnoAlCoda]),
            (&[Coda], &[]),
        ]);
        headers[0].repeat_open = true;
        headers[1].repeat_alternative = 0b01;
        headers[1].repeat_close = 1;
        headers[2].repeat_alternative = 0b10;
        assert_eq!(played(&headers), [0, 1, 0, 2, 3, 0, 2, 4]);
    }

    #[test]
    fn a_jump_lands_on_the_nearest_sign() {
        // the D.S. goes back to the segno before it, To Coda on to the coda
        // after it
        let headers = score(&[
            (&[Segno, Coda], &[]),
            (&[Segno], &[]),
            (&[], &[DaCoda]),
            (&[], &[DaSegnoAlCoda]),
            (&[Coda], &[]),
        ]);
        assert_eq!(played(&headers), [0, 1, 2, 3, 1, 2, 4]);
    }

    #[test]
    fn al_coda_without_a_coda_plays_on_to_the_end() {
        let headers = score(&[
            (&[Segno], &[]),
            (&[], &[DaCoda]),
            (&[], &[DaSegnoAlCoda]),
            (&[], &[]),
        ]);
        assert_eq!(played(&headers), [0, 1, 2, 0, 1, 2, 3]);
    }

    #[test]
    fn the_coda_repeats_as_written() {
        let mut headers = score(&[
            (&[Segno], &[]),
            (&[], &[DaCoda]),
            (&[], &[DaSegnoAlCoda]),
            (&[Coda], &[]),
            (&[], &[]),
        ]);
        headers[4].repeat_close = 1;
        assert_eq!(played(&headers), [0, 1, 2, 0, 1, 3, 4, 3, 4]);
    }
}
