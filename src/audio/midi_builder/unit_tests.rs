use super::channels::*;
use super::effects::TripletAdjustment;
use super::pitch::*;
use super::schedule::NoteAction;
use super::*;
use crate::audio::midi_event::{FIRST_TICK, MidiEventType};
use crate::parser::model::{
    Beat, BeatStroke, BeatStrokeDirection, BendEffect, BendPoint, DEFAULT_BANK,
    DEFAULT_PERCUSSION_BANK, DEFAULT_VELOCITY, GraceEffect, HarmonicEffect, Measure, MeasureHeader,
    Note, NoteEffect, QUARTER_TIME, SlideType, Song, TempoChange, Track, TrillEffect, Voice,
};

fn bend_mode(note: &Note, percussion: bool) -> bool {
    NoteAction::resolve(note, percussion, || None).uses_effect_channel(note, percussion)
}

const OUTPUT: Output = Output {
    source: EventSource::Track(0),
    channel_id: 0,
    effect_channel_id: 0,
    percussion: false,
    bend_mode: false,
};

const fn span(start: u32, duration: u32) -> Span {
    Span { start, duration }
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
    let natural = HarmonicEffect::Natural;
    // the 12th fret harmonic is the open string an octave up
    assert_eq!(harmonic_key(&natural, 12, 40 + 12), 40 + 12);
    // the 5th fret harmonic is two octaves up
    assert_eq!(harmonic_key(&natural, 5, 40 + 5), 40 + 24);
    // a fret without a harmonic plays the fretted note
    assert_eq!(harmonic_key(&natural, 2, 42), 42);
}

#[test]
fn an_artificial_harmonic_picks_its_interval_from_data() {
    let artificial = HarmonicEffect::Artificial { interval: 3 };
    assert_eq!(harmonic_key(&artificial, 2, 42), 42 + 19);
    // out of range data is clamped to the last interval
    let artificial = HarmonicEffect::Artificial { interval: 99 };
    assert_eq!(harmonic_key(&artificial, 2, 42), 42 + 31);
}

#[test]
fn a_tapped_harmonic_follows_the_right_hand_fret() {
    let tapped = HarmonicEffect::Tapped {
        right_hand_fret: Some(7),
    };
    // tapped 5 frets above the note
    assert_eq!(harmonic_key(&tapped, 2, 42), 42 + 24);
    // an interval without a harmonic plays the octave
    let tapped = HarmonicEffect::Tapped {
        right_hand_fret: Some(3),
    };
    assert_eq!(harmonic_key(&tapped, 2, 42), 42 + 12);
}

#[test]
fn a_semi_harmonic_also_plays_the_fretted_note() {
    let mut builder = MidiBuilder::new();
    let key = builder.add_harmonic(
        OUTPUT,
        &HarmonicEffect::Semi,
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
            voices: vec![Voice { beats: vec![beat] }],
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
    assert!(builder.add_grace_note(OUTPUT, &grace, 44, 120, &mut note, 0));
    assert_eq!(note, span(QUARTER_TIME * 4 + length, QUARTER_TIME - length));
    assert_eq!(
        notes_played(&builder.events),
        [(QUARTER_TIME * 4, 44, length)]
    );
}

#[test]
fn a_grace_note_on_the_beat_as_long_as_its_note_silences_it() {
    let grace = GraceEffect {
        duration: 3,
        is_on_beat: true,
        ..Default::default()
    };
    let length = grace.duration_time() as u32;
    // a sixteenth grace on a sixteenth note: the note would start where the
    // next one does, and its release would cut that one
    let mut note = span(QUARTER_TIME * 4, length);
    let mut builder = MidiBuilder::new();
    assert!(!builder.add_grace_note(OUTPUT, &grace, 44, 120, &mut note, 0));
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
            MidiEventType::MidiMessage(_, 0xB0, CC_EXPRESSION, value) => Some((event.tick, value)),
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
fn a_slide_between_corrupt_frets_stays_in_the_wheel_range() {
    let mut builder = MidiBuilder::new();
    let target = (QUARTER_TIME * 64, i16::MAX);
    builder.add_slide(OUTPUT, 0, i16::MIN, target);
    let bends = pitch_bends(&builder.events);
    assert!(bends.iter().all(|(_, value)| (0..=127).contains(value)));
    assert_eq!(bends.last(), Some(&(target.0, 64)));
}

#[test]
fn a_bend_going_back_in_time_jumps_to_its_next_point() {
    let mut builder = MidiBuilder::new();
    let point = |position, value| BendPoint { position, value };
    let bend = BendEffect {
        points: vec![point(12, 0), point(0, 4)],
    };
    let effect = PitchEffect::Bend(&bend);
    builder.apply_pitch(OUTPUT, span(0, QUARTER_TIME), 5, effect);
    // no step leaves the note
    let bends = pitch_bends(&builder.events);
    assert!(bends.len() > 2);
    assert!(bends.iter().all(|&(tick, _)| tick <= QUARTER_TIME));
}

#[test]
fn a_corrupt_tuning_plays_in_the_key_range() {
    for (offset, tuning, key) in [
        (i32::MAX, i32::MAX, 127),
        (0, i32::MAX, 127),
        (i32::MIN, i32::MIN, 0),
    ] {
        let mut note = Note::new(NoteEffect {
            harmonic: Some(HarmonicEffect::Natural),
            ..NoteEffect::default()
        });
        note.string = 1;
        note.value = 12;
        let beat = Beat {
            start: QUARTER_TIME,
            empty: false,
            notes: vec![note],
            ..Beat::default()
        };
        let song = Song {
            midi_channels: vec![file_channel(0, 1)],
            measure_headers: vec![MeasureHeader::default()],
            tracks: vec![Track {
                offset,
                strings: vec![(1, tuning)],
                measures: vec![Measure {
                    voices: vec![Voice { beats: vec![beat] }],
                }],
                ..Track::default()
            }],
            ..Song::default()
        };
        let events = MidiBuilder::new().build_for_song(&song);
        let track: Vec<MidiEvent> = events
            .into_iter()
            .filter(|event| event.source == EventSource::Track(0))
            .collect();
        let keys: Vec<i32> = notes_played(&track).iter().map(|note| note.1).collect();
        assert!(
            !keys.is_empty() && keys.iter().all(|&k| k == key),
            "{keys:?}"
        );
    }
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
fn tempo_changes_survive_a_missing_first_track_channel() {
    let mut song = Song::default();
    song.measure_headers.push(MeasureHeader {
        start: QUARTER_TIME,
        tempo_changes: vec![TempoChange {
            offset: QUARTER_TIME,
            bpm: 111,
        }],
        ..Default::default()
    });
    song.midi_channels.push(file_channel(0, 1));
    for channel_id in [42, 0] {
        song.tracks.push(Track {
            channel_id,
            measures: vec![Measure::default()],
            ..Default::default()
        });
    }
    let tempos: Vec<_> = MidiBuilder::new()
        .build_for_song(&song)
        .into_iter()
        .filter(|event| matches!(event.event, MidiEventType::TempoChange(_)))
        .collect();
    assert_eq!(tempos, [MidiEvent::new_tempo_change(2 * QUARTER_TIME, 111)]);
}

#[test]
fn repeated_notes_and_bends_take_priority_over_a_slide() {
    let mut note = Note::new(NoteEffect {
        trill: Some(TrillEffect::default()),
        tremolo_picking: Some(crate::parser::model::TremoloPickingEffect {
            duration: Default::default(),
        }),
        bend: Some(Default::default()),
        slide: Some(SlideType::ShiftSlideTo),
        vibrato: true,
        ..Default::default()
    });
    let no_slide = || panic!("a suppressed slide should not look up a target");
    assert!(matches!(
        NoteAction::resolve(&note, false, no_slide),
        NoteAction::Trill(_)
    ));
    assert!(matches!(
        NoteAction::resolve(&note, true, no_slide),
        NoteAction::Tremolo(_)
    ));
    note.effect.trill = None;
    note.effect.tremolo_picking = None;
    assert!(matches!(
        NoteAction::resolve(&note, false, no_slide),
        NoteAction::Single(Some(PitchEffect::Bend(_)))
    ));
    assert!(matches!(
        NoteAction::resolve(&note, true, no_slide),
        NoteAction::Drum
    ));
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
