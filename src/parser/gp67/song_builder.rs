//! Map a parsed GPX document into the engine `Song` model (Layer 3).
//!
//! Port of Tuxguitar's `GPXDocumentParser`, adapted to ruxguitar's model where
//! each `Measure` holds its voices directly and each `Beat` carries a single
//! duration (rather than Tuxguitar's beat-with-multiple-voices layout).

use crate::RuxError;
use crate::parser::gp67::archive::read_gp7_gpif;
use crate::parser::gp67::document::{
    DEFAULT_PERCUSSION_CHANNEL, GpxBar, GpxBeat, GpxBendCurve, GpxChord, GpxDirection, GpxDocument,
    GpxDynamic, GpxHarmonicType, GpxMasterBar, GpxNote, GpxRhythm,
};
use crate::parser::gp67::document_reader::{GpifVersion, read_document};
use crate::parser::gp67::file_system::GpxFileSystem;
use crate::parser::model::{
    BEND_EFFECT_MAX_POSITION_LENGTH, Beat, BeatEffects, BeatStroke, BeatStrokeDirection,
    BendEffect, BendPoint, Chord, DEFAULT_BANK, DEFAULT_PERCUSSION_BANK, DEFAULT_VELOCITY,
    DURATION_SIXTEENTH, DURATION_SIXTY_FOURTH, DURATION_THIRTY_SECOND, DirectionJump,
    DirectionTarget, Duration, GP_BEND_SEMITONE, GpVersion, GraceEffect, GraceEffectTransition,
    HarmonicEffect, KeySignature, MAX_VOICES, Marker, Measure, MeasureHeader, MidiChannel,
    NATURAL_FREQUENCIES, Note, NoteEffect, NoteType, QUARTER, QUARTER_TIME, SEMITONE_LENGTH,
    SlapEffect, SlideType, Song, SongInfo, Tempo, TempoChange, Track, TremoloBarEffect,
    TremoloPickingEffect, TrillEffect, TripletFeel, Voice, convert_velocity, round_half_up,
};

/// Position units used by GPX bend/whammy offsets (a full bar = 100%).
const GP_POSITION_GPX: f32 = 100.0;
/// Whammy-bar value units in GPX (a full step = 50).
const GP_WHAMMY_SEMITONE: f32 = 50.0;
/// Clamp for tremolo-bar point values.
const TREMOLO_BAR_MAX_VALUE: i8 = 12;
/// Stroke speed assigned to GPX brushes (the score stores only a direction).
const BRUSH_STROKE_VALUE: u16 = DURATION_THIRTY_SECOND as u16;

/// `(midi_value, element, variation)` drum-kit lookup, from Tuxguitar's `GPXDrumkit`.
const DRUMKITS: [(i32, i32, i32); 20] = [
    (36, 0, 0),
    (37, 1, 2),
    (38, 1, 0),
    (41, 5, 0),
    (42, 10, 0),
    (43, 6, 0),
    (44, 11, 0),
    (45, 7, 0),
    (46, 10, 2),
    (47, 8, 0),
    (48, 9, 0),
    (49, 12, 0),
    (50, 9, 0),
    (51, 15, 0),
    (52, 16, 0),
    (53, 15, 2),
    (55, 14, 0),
    (56, 3, 0),
    (57, 13, 0),
    (59, 15, 1),
];

/// Decode a `.gpx` file (Guitar Pro 6) all the way to a `Song`.
pub fn parse_gpx_data(data: &[u8]) -> Result<Song, RuxError> {
    let fs = GpxFileSystem::load(data)?;
    let xml = fs
        .file_contents("score.gpif")
        .ok_or_else(|| RuxError::ParsingError("no score.gpif in GPX file".to_string()))?;
    build_from_gpif(xml, GpifVersion::Gp6, GpVersion::GP6)
}

/// Decode a `.gp` file (Guitar Pro 7) all the way to a `Song`.
pub fn parse_gp7_data(data: &[u8]) -> Result<Song, RuxError> {
    let xml = read_gp7_gpif(data)?;
    build_from_gpif(&xml, GpifVersion::Gp7, GpVersion::GP7)
}

fn build_from_gpif(
    xml: &[u8],
    gpif_version: GpifVersion,
    song_version: GpVersion,
) -> Result<Song, RuxError> {
    let xml = std::str::from_utf8(xml)
        .map_err(|e| RuxError::ParsingError(format!("score.gpif is not UTF-8: {e}")))?;
    let document = read_document(xml, gpif_version)?;
    Ok(build_song(&document, song_version))
}

/// Map the intermediate document into a `Song`.
pub fn build_song(doc: &GpxDocument, version: GpVersion) -> Song {
    let mut song = Song {
        version,
        song_info: build_song_info(doc),
        ..Default::default()
    };

    let (mut tracks, channels) = build_tracks(doc);
    song.midi_channels = channels;

    build_measures(doc, &mut song, &mut tracks);
    song.tracks = tracks;

    if let Some(first) = song.measure_headers.first() {
        song.tempo = Tempo::new(first.tempo.value, first.tempo.name.clone());
    }
    song
}

fn build_song_info(doc: &GpxDocument) -> SongInfo {
    let s = &doc.score;
    SongInfo {
        name: s.title.clone().unwrap_or_default(),
        subtitle: s.sub_title.clone().unwrap_or_default(),
        artist: s.artist.clone().unwrap_or_default(),
        album: s.album.clone().unwrap_or_default(),
        author: s.words_and_music.clone().unwrap_or_default(),
        words: s.words.clone(),
        copyright: s.copyright.clone().unwrap_or_default(),
        writer: s.tabber.clone().unwrap_or_default(),
        instructions: s.instructions.clone().unwrap_or_default(),
        notices: s.notices.iter().cloned().collect(),
    }
}

/// Build the track shells (without measures) and their MIDI channels.
fn build_tracks(doc: &GpxDocument) -> (Vec<Track>, Vec<MidiChannel>) {
    let mut tracks = Vec::with_capacity(doc.tracks.len());
    let mut channels = Vec::with_capacity(doc.tracks.len());
    let mut next_channel: u8 = 0;

    for (index, gp_track) in doc.tracks.iter().enumerate() {
        let is_percussion = gp_track.gm_channel_1 == DEFAULT_PERCUSSION_CHANNEL;
        let channel_id = if is_percussion {
            9
        } else {
            // past 16 channels, each track keeps its own channel entry (and
            // so its own instrument): playback fits them in the synthesizer
            let c = next_channel;
            next_channel = next_channel.saturating_add(1);
            if next_channel == 9 {
                next_channel += 1; // reserve channel 9 for percussion
            }
            c
        };

        channels.push(MidiChannel {
            channel_id,
            effect_channel_id: channel_id,
            instrument: if is_percussion {
                0
            } else {
                gp_track.gm_program
            },
            // Raw GP channel scale (0-16), scaled to MIDI 0-127 at emit time.
            volume: 127, // full
            balance: 64, // center
            chorus: 0,
            reverb: 0,
            phaser: 0,
            tremolo: 0,
            bank: if is_percussion {
                DEFAULT_PERCUSSION_BANK
            } else {
                DEFAULT_BANK
            },
        });

        let strings = build_strings(gp_track.tuning_pitches.as_deref(), is_percussion);
        let color = match gp_track.color.as_deref() {
            Some([r, g, b]) => (r << 16) | (g << 8) | b,
            _ => 0,
        };

        tracks.push(Track {
            number: index as i32 + 1,
            offset: gp_track.capo,
            channel_id,
            name: gp_track.name.clone(),
            strings,
            color,
            ..Default::default()
        });
    }

    (tracks, channels)
}

/// Build the `(string_number, tuning)` list for a track.
fn build_strings(tuning_pitches: Option<&[i32]>, is_percussion: bool) -> Vec<(i32, i32)> {
    if let Some(pitches) = tuning_pitches
        && !pitches.is_empty()
    {
        // String 1 is the highest pitch; GPX stores them lowest-first.
        return (1..=pitches.len())
            .map(|s| (s as i32, pitches[pitches.len() - s]))
            .collect();
    }
    if is_percussion {
        return (1..=6).map(|s| (s, 0)).collect();
    }
    // Standard 6-string guitar tuning.
    [64, 59, 55, 50, 45, 40]
        .into_iter()
        .enumerate()
        .map(|(i, v)| (i as i32 + 1, v))
        .collect()
}

/// Walk the master bars, appending a measure header and one measure per track.
fn build_measures(doc: &GpxDocument, song: &mut Song, tracks: &mut [Track]) {
    let mut start = QUARTER_TIME;
    let mut tempo = song.tempo.value;
    let mut changes: Vec<_> = doc.tempos.iter().collect();
    changes.sort_by(|a, b| {
        a.bar_id
            .cmp(&b.bar_id)
            .then_with(|| a.position.total_cmp(&b.position))
    });
    let mut changes = changes.into_iter().peekable();

    for (index, mbar) in doc.master_bars.iter().enumerate() {
        let mut header = build_measure_header(mbar, start);
        header.tempo.value = tempo;
        let length = header.length();
        while let Some(change) = changes.next_if(|change| change.bar_id == index) {
            tempo = change.bpm;
            let offset = (change.position * f64::from(length)).round() as u32;
            if offset == 0 {
                header.tempo.value = tempo;
            } else if offset < length {
                if let Some(last) = header
                    .tempo_changes
                    .last_mut()
                    .filter(|last| last.offset == offset)
                {
                    last.bpm = tempo;
                } else {
                    header
                        .tempo_changes
                        .push(TempoChange { offset, bpm: tempo });
                }
            }
        }
        song.measure_headers.push(header);

        for (track_index, track) in tracks.iter_mut().enumerate() {
            // drum sounds are placed by kit position rather than by pitch
            let is_percussion = song
                .midi_channels
                .iter()
                .any(|c| c.channel_id == track.channel_id && c.is_percussion());
            let mut measure = Measure {
                voices: Vec::with_capacity(MAX_VOICES as usize),
            };

            let gp_bar = resolve_bar(doc, index, track_index);
            let context = TrackContext {
                strings: &track.strings,
                is_percussion,
                // chord ids are only unique within their track
                chords: doc
                    .tracks
                    .get(track_index)
                    .map_or(&[], |t| t.chords.as_slice()),
            };
            for voice_slot in 0..MAX_VOICES as usize {
                let voice = build_voice(doc, &context, gp_bar, voice_slot, start);
                measure.voices.push(voice);
            }

            if index == 0 {
                fix_first_measure_start_positions(&mut measure, start, length);
            }

            track.measures.push(measure);
        }

        start += length;
    }
}

fn build_measure_header(mbar: &GpxMasterBar, start: u32) -> MeasureHeader {
    let mut header = MeasureHeader {
        start,
        repeat_open: mbar.repeat_start,
        repeat_close: mbar.repeat_count,
        time_signature: mbar.time.clone(),
        triplet_feel: triplet_feel_of(mbar),
        key_signature: key_signature_of(mbar),
        ..Default::default()
    };

    if let Some(endings) = &mbar.alternate_endings {
        let mut mask = 0u8;
        for &ending in endings {
            if (1..=8).contains(&ending) {
                mask |= 1 << (ending - 1);
            }
        }
        header.repeat_alternative = mask;
    }

    if let Some(text) = &mbar.marker_text
        && !text.is_empty()
    {
        header.marker = Some(Marker {
            title: text.clone(),
            color: 0,
        });
    }

    header.targets = mbar
        .direction_targets
        .iter()
        .filter_map(|name| DirectionTarget::from_name(name))
        .collect();
    header.jumps = mbar
        .direction_jumps
        .iter()
        .filter_map(|name| DirectionJump::from_name(name))
        .collect();

    header
}

fn key_signature_of(mbar: &GpxMasterBar) -> KeySignature {
    let key = mbar.accidental_count.clamp(-7, 7) as i8;
    let is_minor = mbar
        .mode
        .as_deref()
        .is_some_and(|m| m.eq_ignore_ascii_case("minor"));
    KeySignature::new(key, is_minor)
}

fn triplet_feel_of(mbar: &GpxMasterBar) -> TripletFeel {
    match mbar.triplet_feel.as_deref() {
        Some("Triplet8th") => TripletFeel::Eighth,
        Some("Triplet16th") => TripletFeel::Sixteenth,
        _ => TripletFeel::None,
    }
}

/// Resolve the GPX bar for a track at a master-bar index, following simile marks
/// that point back at an earlier bar to be repeated.
fn resolve_bar(doc: &GpxDocument, master_index: usize, track_index: usize) -> Option<&GpxBar> {
    let bar_of = |mi: usize| -> Option<&GpxBar> {
        let mbar = doc.master_bars.get(mi)?;
        let bar_id = mbar.bar_ids.get(track_index)?;
        doc.bar(*bar_id)
    };

    let mut current_index = master_index as isize;
    let mut bar = bar_of(master_index);
    while let Some(b) = bar {
        match b.simile_mark.as_deref() {
            Some("Simple") => current_index -= 1,
            Some("FirstOfDouble" | "SecondOfDouble") => current_index -= 2,
            _ => break,
        }
        if current_index >= 0 {
            bar = bar_of(current_index as usize);
        } else {
            return None;
        }
    }
    bar
}

/// Track-level data needed to build the track's beats.
struct TrackContext<'a> {
    strings: &'a [(i32, i32)],
    is_percussion: bool,
    chords: &'a [GpxChord],
}

/// The beat before the one being built. GPX puts grace notes on a beat of
/// their own, before the beat they belong to.
#[derive(Default)]
struct PreviousBeat<'a> {
    beat: Option<&'a GpxBeat>,
    /// Its notes when it is a grace beat, empty otherwise.
    grace_notes: Vec<&'a GpxNote>,
    duration: Duration,
}

/// Build one voice (`voice_slot`) of a measure.
fn build_voice(
    doc: &GpxDocument,
    context: &TrackContext,
    gp_bar: Option<&GpxBar>,
    voice_slot: usize,
    measure_start: u32,
) -> Voice {
    let mut voice = Voice { beats: Vec::new() };

    let gp_voice = gp_bar
        .and_then(|bar| bar.voice_ids.get(voice_slot))
        .filter(|&&id| id >= 0)
        .and_then(|&id| doc.voice(id));
    let Some(gp_voice) = gp_voice else {
        return voice;
    };

    let mut start = measure_start;
    let mut previous = PreviousBeat::default();
    for &beat_id in &gp_voice.beat_ids {
        let Some(gp_beat) = doc.beat(beat_id) else {
            continue;
        };
        let duration = rhythm_to_duration(doc.rhythm(gp_beat.rhythm_id));

        // a grace beat is attached to the following beat's notes: hold its
        // notes without advancing time
        if gp_beat.grace_notes.is_some() {
            let grace_notes = gp_beat
                .note_ids
                .iter()
                .flatten()
                .filter_map(|&id| doc.note(id))
                .collect();
            previous = PreviousBeat {
                beat: Some(gp_beat),
                grace_notes,
                duration,
            };
            continue;
        }

        let beat = build_beat(doc, context, gp_beat, start, &duration, &previous);
        start += beat.duration.time();
        voice.beats.push(beat);
        previous = PreviousBeat {
            beat: Some(gp_beat),
            grace_notes: Vec::new(),
            duration,
        };
    }

    voice
}

fn build_beat(
    doc: &GpxDocument,
    context: &TrackContext,
    gp_beat: &GpxBeat,
    start: u32,
    duration: &Duration,
    previous: &PreviousBeat,
) -> Beat {
    let mut beat = Beat {
        start,
        duration: duration.clone(),
        empty: false,
        text: gp_beat.text.trim().to_string(),
        effect: BeatEffects {
            stroke: stroke_of(gp_beat),
            pick_stroke: stroke_direction(gp_beat.pick_stroke),
            chord: chord_of(context.chords, gp_beat),
        },
        notes: Vec::new(),
    };

    let Some(note_ids) = &gp_beat.note_ids else {
        return beat;
    };
    let velocity = dynamic_velocity(gp_beat.dynamic);
    // drums claim their kit position in order, so that when two
    // sounds want the same string the higher one on the staff wins
    // it, like TuxGuitar's allocatePercussionNotesToStrings
    let mut note_ids = note_ids.clone();
    if context.is_percussion {
        note_ids.sort_by_key(|&id| {
            doc.note(id)
                .and_then(midi_value_of)
                .map_or(i32::MAX, preferred_drum_string)
        });
    }
    for &id in &note_ids {
        if let Some(gp_note) = doc.note(id)
            && let Some(note) = build_note(
                gp_note,
                context.strings,
                context.is_percussion,
                &beat.notes,
                velocity,
                gp_beat,
                previous,
            )
        {
            beat.notes.push(note);
        }
    }
    beat
}

fn rhythm_to_duration(rhythm: Option<&GpxRhythm>) -> Duration {
    let mut duration = Duration::default();
    if let Some(rhythm) = rhythm {
        duration.dotted = rhythm.augmentation_dot_count == 1;
        duration.double_dotted = rhythm.augmentation_dot_count == 2;
        if let Some((enters, times)) = rhythm.primary_tuplet {
            duration.tuplet_enters = enters;
            duration.tuplet_times = times;
        }
        duration.value = match rhythm.note_value.as_deref() {
            Some("Whole") => 1,
            Some("Half") => 2,
            Some("Quarter") => QUARTER,
            Some("Eighth") => 8,
            Some("16th") => 16,
            Some("32nd") => 32,
            Some("64th") => 64,
            _ => QUARTER,
        };
    }
    duration
}

fn stroke_direction(direction: Option<GpxDirection>) -> BeatStrokeDirection {
    match direction {
        Some(GpxDirection::Up) => BeatStrokeDirection::Up,
        Some(GpxDirection::Down) => BeatStrokeDirection::Down,
        None => BeatStrokeDirection::None,
    }
}

fn stroke_of(gp_beat: &GpxBeat) -> BeatStroke {
    if gp_beat.brush.is_none() {
        return BeatStroke::default();
    }
    BeatStroke {
        direction: stroke_direction(gp_beat.brush),
        value: BRUSH_STROKE_VALUE,
    }
}

fn chord_of(chords: &[GpxChord], gp_beat: &GpxBeat) -> Option<Chord> {
    let chord_id = gp_beat.chord_id?;
    let gp_chord = chords.iter().find(|c| c.id == chord_id)?;
    let string_count = gp_chord.frets.len();
    let base_fret = gp_chord.base_fret.unwrap_or(0);
    let mut chord = Chord {
        length: string_count as u8,
        name: gp_chord.name.clone().unwrap_or_default(),
        first_fret: gp_chord.base_fret.map(|f| f as u32),
        strings: vec![-1; string_count],
    };
    for (i, fret) in gp_chord.frets.iter().enumerate() {
        if let Some(value) = fret {
            // gpx frets are relative to the base fret, except 0 which is an
            // open string, and stored in reverse string order compared to the
            // engine model, like TuxGuitar
            let absolute = if *value == 0 {
                0
            } else {
                value.saturating_add(base_fret)
            };
            chord.strings[string_count - i - 1] = absolute.clamp(-1, i32::from(i8::MAX)) as i8;
        }
    }
    Some(chord)
}

fn dynamic_velocity(dynamic: Option<GpxDynamic>) -> i16 {
    let level = match dynamic {
        Some(GpxDynamic::Pianississimo) => 1,
        Some(GpxDynamic::Pianissimo) => 2,
        Some(GpxDynamic::Piano) => 3,
        Some(GpxDynamic::MezzoPiano) => 4,
        Some(GpxDynamic::MezzoForte) => 5,
        Some(GpxDynamic::Forte) => 6,
        Some(GpxDynamic::Fortissimo) => 7,
        Some(GpxDynamic::Fortississimo) => 8,
        None => return DEFAULT_VELOCITY,
    };
    convert_velocity(level)
}

fn build_note(
    gp_note: &GpxNote,
    strings: &[(i32, i32)],
    is_percussion: bool,
    beat_notes: &[Note],
    velocity: i16,
    gp_beat: &GpxBeat,
    previous: &PreviousBeat,
) -> Option<Note> {
    let string_count = strings.len() as i32;
    let (value, string) = if gp_note.string >= 0 && gp_note.fret >= 0 {
        (gp_note.fret, string_count - gp_note.string)
    } else {
        let gm_value = midi_value_of(gp_note)?;
        let (string_number, string_tuning) = if is_percussion {
            drum_string_for(strings, beat_notes, gm_value)?
        } else {
            string_for(strings, beat_notes, gm_value)?
        };
        (gm_value.saturating_sub(string_tuning), string_number)
    };

    if value < 0 || string <= 0 || string > string_count {
        return None;
    }

    let mut note = Note::new(NoteEffect::default());
    note.value = value.min(i32::from(i16::MAX)) as i16;
    note.string = string as i8;
    note.velocity = velocity;
    note.kind = if gp_note.tie_destination {
        NoteType::Tie
    } else if gp_note.muted_enabled {
        NoteType::Dead
    } else {
        NoteType::Normal
    };

    let effect = &mut note.effect;
    effect.let_ring = gp_note.let_ring;
    effect.vibrato = gp_note.vibrato;
    effect.palm_mute = gp_note.palm_muted_enabled;
    effect.hammer = gp_note.hammer;
    effect.ghost_note = gp_note.ghost;
    effect.staccato = gp_note.accent == 1;
    effect.heavy_accentuated_note = gp_note.accent == 4;
    effect.accentuated_note = gp_note.accent == 8;
    effect.fade_in = gp_beat.fade_in;
    effect.slap = if gp_beat.slapped {
        SlapEffect::Slapping
    } else if gp_beat.popped {
        SlapEffect::Popping
    } else if gp_note.tapped {
        SlapEffect::Tapping
    } else {
        SlapEffect::None
    };
    if gp_note.slide {
        effect.slide = Some(SlideType::from_flags(gp_note.slide_flags));
    }
    effect.trill = trill_of(gp_note, value);
    effect.tremolo_picking = tremolo_picking_of(gp_beat);
    effect.harmonic = harmonic_of(gp_note);
    effect.bend = bend_of(gp_note);
    effect.tremolo_bar = tremolo_bar_of(gp_beat);
    effect.grace = grace_of(previous, gp_note);

    Some(note)
}

fn midi_value_of(gp_note: &GpxNote) -> Option<i32> {
    if gp_note.midi_number >= 0 {
        Some(gp_note.midi_number)
    } else if gp_note.tone >= 0 && gp_note.octave >= 0 {
        let octave_key = (gp_note.octave - 1).saturating_mul(12);
        Some(octave_key.saturating_add(gp_note.tone))
    } else if gp_note.element >= 0 {
        // the table has duplicate element/variation keys and TuxGuitar's
        // break-less loop keeps the last match
        DRUMKITS
            .iter()
            .rev()
            .find(|(_, element, variation)| {
                *element == gp_note.element && *variation == gp_note.variation
            })
            .map(|(midi, _, _)| *midi)
    } else {
        None
    }
}

/// `(midi key, string)` drum placement, from TuxGuitar's `TGDrumMap`: the
/// kit is laid across the staff low to high, kicks at the bottom and
/// cymbals at the top.
const DRUM_STRINGS: [(i32, i32); 21] = [
    (35, 6), // acoustic bass drum
    (36, 6), // bass drum
    (37, 4), // cross stick
    (38, 4), // acoustic snare
    (40, 4), // electric snare
    (41, 5), // low floor tom
    (42, 2), // closed hi-hat
    (43, 5), // high floor tom
    (44, 2), // pedal hi-hat
    (45, 5), // low tom
    (46, 2), // open hi-hat
    (47, 4), // low-mid tom
    (48, 3), // hi-mid tom
    (49, 1), // crash cymbal
    (50, 3), // high tom
    (51, 2), // ride cymbal
    (52, 1), // china cymbal
    (53, 2), // ride bell
    (55, 1), // splash cymbal
    (57, 1), // crash cymbal 2
    (59, 2), // ride cymbal 2
];

/// String a drum sound belongs on, defaulting to the top one like TuxGuitar.
fn preferred_drum_string(value: i32) -> i32 {
    DRUM_STRINGS
        .iter()
        .find(|(key, _)| *key == value)
        .map_or(1, |(_, string)| *string)
}

/// Pick the lowest string able to play `value` that is not already used in the beat.
fn string_for(strings: &[(i32, i32)], beat_notes: &[Note], value: i32) -> Option<(i32, i32)> {
    for &(number, tuning) in strings {
        if value >= tuning && !beat_notes.iter().any(|n| i32::from(n.string) == number) {
            return Some((number, tuning));
        }
    }
    None
}

/// Place a drum sound on the string it belongs to, like TuxGuitar's
/// `allocatePercussionNotesToStrings`. When that string is taken by another
/// sound in the beat, fall back to the closest free one.
fn drum_string_for(strings: &[(i32, i32)], beat_notes: &[Note], value: i32) -> Option<(i32, i32)> {
    let preferred = preferred_drum_string(value);
    let taken = |number: i32| beat_notes.iter().any(|n| i32::from(n.string) == number);
    strings
        .iter()
        .filter(|(number, _)| !taken(*number))
        .min_by_key(|(number, _)| (number - preferred).abs())
        .copied()
}

fn trill_of(gp_note: &GpxNote, initial_fret: i32) -> Option<TrillEffect> {
    if gp_note.trill <= 0 {
        return None;
    }
    let diff = gp_note.trill.saturating_sub(gp_note.midi_number);
    // GPX uses 480 ticks per quarter; ruxguitar uses QUARTER_TIME (960).
    let ticks = gp_note.trill_duration.saturating_mul(2).max(1) as u32;
    let value = (QUARTER_TIME * 4 / ticks).clamp(1, 64) as u16;
    Some(TrillEffect {
        fret: initial_fret
            .saturating_add(diff)
            .clamp(i32::from(i8::MIN), i32::from(i8::MAX)) as i8,
        duration: Duration {
            value,
            ..Default::default()
        },
    })
}

fn tremolo_picking_of(gp_beat: &GpxBeat) -> Option<TremoloPickingEffect> {
    let tremolo = gp_beat.tremolo.as_ref()?;
    if tremolo.len() != 2 {
        return None;
    }
    Some(TremoloPickingEffect {
        duration: Duration {
            value: i32::from(QUARTER).saturating_mul(tremolo[1]).clamp(1, 64) as u16,
            ..Default::default()
        },
    })
}

fn harmonic_of(gp_note: &GpxNote) -> Option<HarmonicEffect> {
    let interval = || {
        NATURAL_FREQUENCIES
            .iter()
            .position(|(fret, _)| *fret == gp_note.harmonic_fret)
            .unwrap_or(0)
    };
    Some(match gp_note.harmonic_type? {
        GpxHarmonicType::Natural => HarmonicEffect::Natural,
        GpxHarmonicType::Artificial => HarmonicEffect::Artificial {
            interval: interval(),
        },
        GpxHarmonicType::Pinch => HarmonicEffect::Pinch {
            interval: interval(),
        },
    })
}

fn bend_value(gp_value: i32) -> i8 {
    round_half_up(gp_value as f32 * SEMITONE_LENGTH / GP_BEND_SEMITONE) as i8
}

fn bend_position(gp_offset: i32) -> u8 {
    (gp_offset as f32 * BEND_EFFECT_MAX_POSITION_LENGTH / GP_POSITION_GPX).round() as u8
}

/// Points of a bend or whammy bar curve, like TuxGuitar: the origin, the
/// middle points `middle_offsets` keeps, then the destination, ordered by
/// position since the MIDI builder walks them in order.
fn curve_points(
    curve: &GpxBendCurve,
    value_of: fn(i32) -> i8,
    middle_offsets: impl FnOnce(&GpxBendCurve, i32) -> Vec<i32>,
) -> Option<Vec<BendPoint>> {
    if !curve.enabled {
        return None;
    }
    let origin = value_of(curve.origin_value?);
    let destination = value_of(curve.destination_value?);

    let mut points = vec![BendPoint {
        position: 0,
        value: origin,
    }];
    if let Some(offset) = curve.origin_offset {
        points.push(BendPoint {
            position: bend_position(offset),
            value: origin,
        });
    }
    if let Some(middle) = curve.middle_value {
        let default_offset = (GP_POSITION_GPX / 2.0).round() as i32;
        for offset in middle_offsets(curve, default_offset) {
            points.push(BendPoint {
                position: bend_position(offset),
                value: value_of(middle),
            });
        }
    }
    if let Some(offset) = curve.destination_offset
        && (offset as f32) < GP_POSITION_GPX
    {
        points.push(BendPoint {
            position: bend_position(offset),
            value: destination,
        });
    }
    points.push(BendPoint {
        position: BEND_EFFECT_MAX_POSITION_LENGTH as u8,
        value: destination,
    });
    points.sort_by_key(|p| p.position);
    Some(points)
}

fn bend_of(gp_note: &GpxNote) -> Option<BendEffect> {
    // a middle offset of 12 marks a point the bend skips
    let points = curve_points(&gp_note.bend, bend_value, |curve, default_offset| {
        [curve.middle_offset_1, curve.middle_offset_2]
            .into_iter()
            .filter(|offset| *offset != Some(12))
            .map(|offset| offset.unwrap_or(default_offset))
            .collect()
    })?;
    Some(BendEffect { points })
}

fn tremolo_bar_value(gp_value: i32) -> i8 {
    let value = round_half_up(gp_value as f32 / GP_WHAMMY_SEMITONE) as i32;
    value.clamp(
        -i32::from(TREMOLO_BAR_MAX_VALUE),
        i32::from(TREMOLO_BAR_MAX_VALUE),
    ) as i8
}

fn tremolo_bar_of(gp_beat: &GpxBeat) -> Option<TremoloBarEffect> {
    // the middle points are kept only while they follow the origin in order
    let points = curve_points(
        &gp_beat.whammy_bar,
        tremolo_bar_value,
        |curve, default_offset| {
            let origin_offset = curve.origin_offset;
            let offset1 = curve.middle_offset_1.unwrap_or(default_offset);
            let offset2 = curve.middle_offset_2.unwrap_or(default_offset);
            let mut offsets = Vec::with_capacity(2);
            if origin_offset.is_none_or(|o| offset1 >= o) {
                offsets.push(offset1);
            }
            if origin_offset.is_none_or(|o| offset1 >= o && offset2 > offset1) {
                offsets.push(offset2);
            }
            offsets
        },
    )?;
    Some(TremoloBarEffect { points })
}

/// The grace note the previous beat holds for this note's string, if any.
fn grace_of(previous: &PreviousBeat, current_note: &GpxNote) -> Option<GraceEffect> {
    let previous_beat = previous.beat?;
    let grace_type = previous_beat.grace_notes.as_deref()?;
    let grace_note = previous
        .grace_notes
        .iter()
        .find(|n| n.string == current_note.string)?;

    let duration = match previous.duration.value {
        v if v == u16::from(DURATION_SIXTEENTH) => 3,
        v if v == u16::from(DURATION_THIRTY_SECOND) => 2,
        v if v == u16::from(DURATION_SIXTY_FOURTH) => 1,
        _ => 1,
    };

    let transition = if grace_note.bend.enabled {
        GraceEffectTransition::Bend
    } else if grace_note.slide {
        GraceEffectTransition::Slide
    } else if grace_note.hammer {
        GraceEffectTransition::Hammer
    } else {
        GraceEffectTransition::None
    };

    Some(GraceEffect {
        duration,
        fret: grace_note.fret.clamp(0, i32::from(i8::MAX)) as i8,
        is_dead: grace_note.muted_enabled,
        is_on_beat: grace_type == "OnBeat",
        transition,
        velocity: dynamic_velocity(previous_beat.dynamic),
    })
}

/// Right-align an incomplete (anacrusis) first measure so its notes end on the
/// measure boundary, matching Tuxguitar's `fixFirstMeasureStartPositions`.
fn fix_first_measure_start_positions(measure: &mut Measure, measure_start: u32, length: u32) {
    let measure_end = measure_start + length;
    // Tuxguitar measures the extent of every real beat of a non-empty voice
    // (rests included), not just beats carrying notes.
    let mut max_note_end = 0;
    for voice in &measure.voices {
        for beat in &voice.beats {
            max_note_end = max_note_end.max(beat.start + beat.duration.time());
        }
    }
    if max_note_end == 0 || max_note_end >= measure_end {
        return;
    }
    let movement = measure_end - max_note_end;
    for voice in &mut measure.voices {
        for beat in &mut voice.beats {
            beat.start += movement;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tempo_automation_is_ordered_within_each_measure_and_carried_forward() {
        let xml = br"<GPIF><MasterTrack><Automations>
          <Automation><Type>Tempo</Type><Bar>0</Bar><Position>0.75</Position><Value>50 2</Value></Automation>
          <Automation><Type>Tempo</Type><Bar>0</Bar><Position>0</Position><Value>120   2</Value></Automation>
          <Automation><Type>Tempo</Type><Bar>0</Bar><Position>0.5</Position><Value>90 2</Value></Automation>
        </Automations></MasterTrack>
        <MasterBars><MasterBar><Time>4/4</Time></MasterBar><MasterBar/></MasterBars></GPIF>";
        let song = build_from_gpif(xml, GpifVersion::Gp7, GpVersion::GP7).unwrap();
        let first = &song.measure_headers[0];
        assert_eq!(song.tempo.value, 120);
        assert_eq!(first.tempo_at(first.start + 2 * QUARTER_TIME - 1), 120);
        assert_eq!(first.tempo_at(first.start + 2 * QUARTER_TIME), 90);
        assert_eq!(first.tempo_at(first.start + 3 * QUARTER_TIME), 50);
        assert_eq!(song.measure_headers[1].tempo.value, 50);
    }

    #[test]
    fn navigation_signs_land_on_their_measures() {
        let xml = br"<GPIF><MasterBars>
          <MasterBar><Directions><Target>Segno</Target></Directions></MasterBar>
          <MasterBar><Directions> <Jump> DaCoda </Jump> </Directions></MasterBar>
          <MasterBar><Directions><Jump>DaSegnoAlCoda</Jump><Jump>Unknown</Jump></Directions></MasterBar>
          <MasterBar><Directions><Target>Coda</Target><Target>Fine</Target></Directions></MasterBar>
        </MasterBars></GPIF>";
        let song = build_from_gpif(xml, GpifVersion::Gp7, GpVersion::GP7).unwrap();
        let headers = &song.measure_headers;
        assert_eq!(headers[0].targets, [DirectionTarget::Segno]);
        assert_eq!(headers[1].jumps, [DirectionJump::DaCoda]);
        assert_eq!(headers[2].jumps, [DirectionJump::DaSegnoAlCoda]);
        assert_eq!(
            headers[3].targets,
            [DirectionTarget::Coda, DirectionTarget::Fine]
        );
        assert!(headers[0].jumps.is_empty() && headers[1].targets.is_empty());
    }

    use crate::parser::gp67::document::GpxTrack;

    fn drum_strings() -> Vec<(i32, i32)> {
        (1..=6).map(|s| (s, 0)).collect()
    }

    fn note_on_string(string: i8) -> Note {
        let mut note = Note::new(NoteEffect::default());
        note.string = string;
        note
    }

    #[test]
    fn drums_land_on_their_kit_position() {
        let strings = drum_strings();
        // kicks at the bottom of the staff, cymbals at the top
        for (key, expected) in [(36, 6), (38, 4), (42, 2), (49, 1), (48, 3), (41, 5)] {
            let (string, _) = drum_string_for(&strings, &[], key).unwrap();
            assert_eq!(string, expected, "midi key {key}");
        }
    }

    #[test]
    fn an_unknown_drum_takes_the_top_string() {
        let strings = drum_strings();
        assert_eq!(drum_string_for(&strings, &[], 60).unwrap().0, 1);
    }

    #[test]
    fn a_taken_string_falls_back_to_the_closest_free_one() {
        let strings = drum_strings();
        // the snare wants string 4; with it taken the nearest free one wins
        let taken = vec![note_on_string(4)];
        assert_eq!(drum_string_for(&strings, &taken, 38).unwrap().0, 3);
        // with both neighbours taken it keeps stepping outwards
        let taken = vec![note_on_string(3), note_on_string(4), note_on_string(5)];
        assert_eq!(drum_string_for(&strings, &taken, 38).unwrap().0, 2);
    }

    #[test]
    fn a_full_beat_leaves_no_room() {
        let strings = drum_strings();
        let taken: Vec<Note> = (1..=6).map(note_on_string).collect();
        assert!(drum_string_for(&strings, &taken, 38).is_none());
    }

    fn points(points: &[BendPoint]) -> Vec<(u8, i8)> {
        points.iter().map(|p| (p.position, p.value)).collect()
    }

    fn curve(origin: i32, middle: Option<i32>, destination: i32) -> GpxBendCurve {
        GpxBendCurve {
            enabled: true,
            origin_value: Some(origin),
            middle_value: middle,
            destination_value: Some(destination),
            ..Default::default()
        }
    }

    fn bent(bend: GpxBendCurve) -> GpxNote {
        GpxNote {
            bend,
            ..Default::default()
        }
    }

    fn whammy(whammy_bar: GpxBendCurve) -> GpxBeat {
        GpxBeat {
            whammy_bar,
            ..Default::default()
        }
    }

    #[test]
    fn a_bend_needs_to_be_enabled_and_complete() {
        let mut disabled = curve(0, None, 100);
        disabled.enabled = false;
        assert!(bend_of(&bent(disabled)).is_none());
        let mut open = curve(0, None, 100);
        open.destination_value = None;
        assert!(bend_of(&bent(open)).is_none());
    }

    #[test]
    fn a_bend_runs_from_origin_to_destination() {
        let bend = bend_of(&bent(curve(0, None, 100))).unwrap();
        assert_eq!(points(&bend.points), [(0, 0), (12, 4)]);
    }

    #[test]
    fn a_bend_middle_defaults_to_the_halfway_point() {
        let bend = bend_of(&bent(curve(0, Some(50), 100))).unwrap();
        assert_eq!(points(&bend.points), [(0, 0), (6, 2), (6, 2), (12, 4)]);
    }

    #[test]
    fn a_bend_middle_offset_of_twelve_is_skipped() {
        let mut held = curve(0, Some(50), 0);
        held.middle_offset_1 = Some(12);
        held.middle_offset_2 = Some(75);
        let bend = bend_of(&bent(held)).unwrap();
        assert_eq!(points(&bend.points), [(0, 0), (9, 2), (12, 0)]);
    }

    #[test]
    fn bend_points_are_ordered_by_position() {
        let mut late = curve(100, None, 0);
        late.origin_offset = Some(80);
        late.destination_offset = Some(20);
        let bend = bend_of(&bent(late)).unwrap();
        assert_eq!(points(&bend.points), [(0, 4), (2, 0), (10, 4), (12, 0)]);
    }

    #[test]
    fn a_whammy_dive_keeps_middle_points_in_order() {
        let mut dive = curve(0, Some(-50), -100);
        dive.origin_offset = Some(30);
        dive.middle_offset_1 = Some(40);
        dive.middle_offset_2 = Some(80);
        let tremolo = tremolo_bar_of(&whammy(dive)).unwrap();
        assert_eq!(
            points(&tremolo.points),
            [(0, 0), (4, 0), (5, -1), (10, -1), (12, -2)]
        );
    }

    #[test]
    fn a_whammy_middle_before_its_origin_is_dropped() {
        let mut dive = curve(0, Some(-50), -100);
        dive.origin_offset = Some(30);
        dive.middle_offset_1 = Some(20);
        dive.middle_offset_2 = Some(60);
        let tremolo = tremolo_bar_of(&whammy(dive)).unwrap();
        assert_eq!(points(&tremolo.points), [(0, 0), (4, 0), (12, -2)]);
    }

    #[test]
    fn a_whammy_value_is_clamped() {
        let tremolo = tremolo_bar_of(&whammy(curve(0, None, 10_000))).unwrap();
        let last = tremolo.points.last().unwrap();
        assert_eq!(last.value, TREMOLO_BAR_MAX_VALUE);
    }

    #[test]
    fn an_unknown_harmonic_is_natural() {
        assert_eq!(GpxHarmonicType::parse(""), None);
        assert_eq!(
            GpxHarmonicType::parse("Pinch"),
            Some(GpxHarmonicType::Pinch)
        );
        assert_eq!(
            GpxHarmonicType::parse("Feedback"),
            Some(GpxHarmonicType::Natural)
        );
        let note = GpxNote {
            harmonic_type: Some(GpxHarmonicType::Artificial),
            ..Default::default()
        };
        assert_eq!(
            harmonic_of(&note),
            Some(HarmonicEffect::Artificial { interval: 0 })
        );
        assert!(harmonic_of(&GpxNote::default()).is_none());
    }

    #[test]
    fn louder_dynamics_play_harder() {
        let dynamics = ["PPP", "PP", "P", "MP", "MF", "F", "FF", "FFF"]
            .map(|text| dynamic_velocity(GpxDynamic::parse(text)));
        assert!(dynamics.is_sorted_by(|a, b| a < b), "{dynamics:?}");
        assert_eq!(
            dynamic_velocity(GpxDynamic::parse("loud")),
            DEFAULT_VELOCITY
        );
    }

    #[test]
    fn a_brush_strokes_in_its_direction() {
        assert_eq!(stroke_of(&GpxBeat::default()), BeatStroke::default());
        let brushed = GpxBeat {
            brush: GpxDirection::parse("Down"),
            ..Default::default()
        };
        let stroke = stroke_of(&brushed);
        assert_eq!(stroke.direction, BeatStrokeDirection::Down);
        assert_eq!(stroke.value, BRUSH_STROKE_VALUE);
        assert_eq!(GpxDirection::parse("Sideways"), None);
    }

    #[test]
    fn each_track_keeps_its_own_channel_past_sixteen_tracks() {
        let doc = GpxDocument {
            tracks: (0..20).map(|_| GpxTrack::default()).collect(),
            ..Default::default()
        };
        let (tracks, channels) = build_tracks(&doc);
        let ids: std::collections::HashSet<u8> = tracks.iter().map(|t| t.channel_id).collect();
        assert_eq!(ids.len(), 20);
        assert!(!ids.contains(&9), "channel 9 is kept for percussion");
        // and each one finds its own entry
        assert_eq!(channels.len(), 20);
    }

    /// Two tracks whose diagram collections both define chord id 0: a guitar
    /// chord read from `<Fret>` and a bass chord read from `<Fingering>`.
    /// Both have an open string above their base fret. The guitar one is the
    /// Asus4 from a real GP7 file, played as x-0-7-7-5-x.
    const TWO_TRACK_CHORDS: &str = include_str!("../../../test-files/two_track_chords.gpif");

    fn first_chord(song: &Song, track: usize) -> &Chord {
        song.tracks[track].measures[0].voices[0].beats[0]
            .effect
            .chord
            .as_ref()
            .expect("chord")
    }

    #[test]
    fn chords_are_looked_up_in_their_own_track() {
        let doc = read_document(TWO_TRACK_CHORDS, GpifVersion::Gp6).unwrap();
        let song = build_song(&doc, GpVersion::GP6);

        let guitar = first_chord(&song, 0);
        assert_eq!(guitar.name, "Asus4");
        assert_eq!(guitar.length, 6);

        let bass = first_chord(&song, 1);
        assert_eq!(bass.name, "A5");
        assert_eq!(bass.length, 4);
    }

    #[test]
    fn corrupt_values_do_not_overflow() {
        let chords = [GpxChord {
            base_fret: Some(i32::MAX),
            frets: vec![Some(i32::MAX), Some(0)],
            ..Default::default()
        }];
        let beat = GpxBeat {
            chord_id: Some(chords[0].id),
            tremolo: Some(vec![1, i32::MAX]),
            ..Default::default()
        };
        let chord = chord_of(&chords, &beat).unwrap();
        assert_eq!(chord.strings, [0, i8::MAX]);
        let picking = tremolo_picking_of(&beat).unwrap();
        assert_eq!(picking.duration.value, 64);

        let mut note = GpxNote {
            tone: i32::MAX,
            octave: i32::MAX,
            trill: i32::MAX,
            trill_duration: i32::MAX,
            ..Default::default()
        };
        assert_eq!(midi_value_of(&note), Some(i32::MAX));
        note.midi_number = i32::MIN;
        let trill = trill_of(&note, i32::MAX).unwrap();
        assert_eq!(trill.duration.value, 1);
        assert_eq!(trill.fret, i8::MAX);

        let fretted = GpxNote {
            string: 0,
            fret: i32::MAX,
            ..Default::default()
        };
        let strings = [(1, 40)];
        let previous = PreviousBeat::default();
        let note = build_note(&fretted, &strings, false, &[], 95, &beat, &previous).unwrap();
        assert_eq!(note.value, i16::MAX);
    }

    // gpx strings are stored in reverse order compared to the engine model

    #[test]
    fn an_open_fret_stays_open_above_the_base_fret() {
        let doc = read_document(TWO_TRACK_CHORDS, GpifVersion::Gp6).unwrap();
        let song = build_song(&doc, GpVersion::GP6);

        let guitar = first_chord(&song, 0);
        assert_eq!(guitar.first_fret, Some(4));
        assert_eq!(guitar.strings, vec![-1, 5, 7, 7, 0, -1]);
    }

    #[test]
    fn fingering_is_preferred_over_frets() {
        let doc = read_document(TWO_TRACK_CHORDS, GpifVersion::Gp6).unwrap();
        let song = build_song(&doc, GpVersion::GP6);

        let bass = first_chord(&song, 1);
        assert_eq!(bass.strings, vec![-1, 7, 0, -1]);
    }
}
