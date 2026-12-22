//! GPX XML (`score.gpif`) reader.
//!
//! Parses the GPIF XML into the intermediate [`GpxDocument`] model. Port of the
//! GP6 path of Tuxguitar's `GPXDocumentReader`. The result is consumed by the
//! mapping into the engine `Song` model (Layer 3).

use crate::RuxError;
use crate::parser::gp67::document::{
    DEFAULT_PERCUSSION_CHANNEL, GpxBar, GpxBeat, GpxBendCurve, GpxChord, GpxDirection, GpxDocument,
    GpxDynamic, GpxHarmonicType, GpxMasterBar, GpxNote, GpxRhythm, GpxTempo, GpxTrack, GpxVoice,
};
use crate::parser::model::TimeSignature;
use roxmltree::{Document, Node};

/// GPIF schema flavour. GP6 (`.gpx`) and GP7 (`.gp`) share most of the document
/// but differ in how a track's MIDI assignment and properties are laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpifVersion {
    Gp6,
    Gp7,
}

/// roxmltree parses nested elements recursively (two stack frames per level);
/// corrupt files with deep nesting would overflow the stack. Real GPIF
/// documents nest ~15 levels.
const MAX_XML_NESTING: i64 = 128;

/// More strings than any instrument of Guitar Pro. A chord diagram claiming
/// more is corrupt, and allocating what it claims could exhaust the memory.
const MAX_CHORD_STRINGS: usize = 16;

/// Whether a byte can start an XML element name (conservative superset).
const fn is_name_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte == b':' || byte >= 0x80
}

/// Iterative element-nesting depth check (over-counting is fine: the limit is
/// far above anything a real GPIF document produces). Close tags only count
/// with a valid name: a corrupt `</>` never closes anything in roxmltree.
fn xml_nesting_too_deep(xml: &str) -> bool {
    let bytes = xml.as_bytes();
    let mut depth: i64 = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            match bytes.get(i + 1) {
                Some(b'/') => {
                    if bytes.get(i + 2).copied().is_some_and(is_name_start) {
                        depth -= 1;
                    }
                }
                Some(&c) if is_name_start(c) => {
                    // find the end of the tag to detect self-closing elements
                    let mut j = i + 1;
                    while j < bytes.len() && bytes[j] != b'>' {
                        j += 1;
                    }
                    if bytes[j - 1] != b'/' {
                        depth += 1;
                        if depth > MAX_XML_NESTING {
                            return true;
                        }
                    }
                    i = j;
                }
                _ => {}
            }
        }
        i += 1;
    }
    false
}

/// Parse a `score.gpif` XML document into the intermediate model.
pub fn read_document(xml: &str, version: GpifVersion) -> Result<GpxDocument, RuxError> {
    if xml_nesting_too_deep(xml) {
        return Err(RuxError::ParsingError(
            "invalid GPIF XML: nesting too deep".to_string(),
        ));
    }
    let doc = Document::parse(xml)
        .map_err(|e| RuxError::ParsingError(format!("invalid GPIF XML: {e}")))?;
    let root = doc.root_element();

    let mut gpx = GpxDocument::default();
    read_score(root, &mut gpx);
    read_automations(root, &mut gpx);
    read_tracks(root, &mut gpx, version);
    read_master_bars(root, &mut gpx)?;
    read_bars(root, &mut gpx)?;
    read_voices(root, &mut gpx)?;
    read_beats(root, &mut gpx)?;
    read_notes(root, &mut gpx);
    read_rhythms(root, &mut gpx)?;
    Ok(gpx)
}

fn read_score(root: Node, gpx: &mut GpxDocument) {
    let Some(score_node) = child(root, "Score") else {
        return;
    };
    let s = &mut gpx.score;
    s.title = child_text(score_node, "Title");
    s.sub_title = child_text(score_node, "SubTitle");
    s.artist = child_text(score_node, "Artist");
    s.album = child_text(score_node, "Album");
    s.words = child_text(score_node, "Words");
    s.music = child_text(score_node, "Music");
    s.words_and_music = child_text(score_node, "WordsAndMusic");
    s.copyright = child_text(score_node, "Copyright");
    s.tabber = child_text(score_node, "Tabber");
    s.instructions = child_text(score_node, "Instructions");
    s.notices = child_text(score_node, "Notices");
}

fn read_automations(root: Node, gpx: &mut GpxDocument) {
    let Some(master_track) = child(root, "MasterTrack") else {
        return;
    };
    let Some(automations) = child(master_track, "Automations") else {
        return;
    };
    for node in element_children(automations, "Automation") {
        if child_text(node, "Type").as_deref() != Some("Tempo") {
            continue;
        }
        let Some(value) = child_int_array(node, "Value", ' ') else {
            continue;
        };
        let [tempo, unit] = value[..] else { continue };
        let Some(bar_id) = usize::try_from(child_int(node, "Bar", 0)).ok() else {
            continue;
        };
        let position = child_text(node, "Position")
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|f| f.is_finite())
            .unwrap_or(0.0)
            .clamp(0.0, 1.0);
        let tempo = i64::from(tempo);
        let bpm = match unit {
            1 => tempo / 2,
            3 => tempo + tempo / 2,
            4 => tempo * 2,
            5 => tempo * 3,
            _ => tempo,
        }
        .clamp(1, i64::from(u32::MAX)) as u32;
        gpx.tempos.push(GpxTempo {
            bar_id,
            position,
            bpm,
        });
    }
}

fn read_tracks(root: Node, gpx: &mut GpxDocument, version: GpifVersion) {
    let Some(tracks) = child(root, "Tracks") else {
        return;
    };
    for node in element_children(tracks, "Track") {
        let mut track = GpxTrack {
            name: child_text(node, "Name")
                .unwrap_or_default()
                .replace('\n', "")
                .trim()
                .to_string(),
            color: child_int_array(node, "Color", ' '),
            ..Default::default()
        };

        match version {
            GpifVersion::Gp6 => read_track_midi_gp6(node, &mut track, gpx),
            GpifVersion::Gp7 => read_track_midi_gp7(node, &mut track, gpx),
        }

        // GP6 keeps track properties directly under <Properties>; GP7 nests them
        // under <Staves><Staff><Properties>.
        let properties = match version {
            GpifVersion::Gp6 => child(node, "Properties"),
            GpifVersion::Gp7 => child(node, "Staves")
                .and_then(|staves| child(staves, "Staff"))
                .and_then(|staff| child(staff, "Properties")),
        };

        if let Some(properties) = properties {
            for property in element_children(properties, "Property") {
                match attr(property, "name") {
                    Some("Tuning") => {
                        track.tuning_pitches = child_int_array(property, "Pitches", ' ');
                    }
                    Some("CapoFret") => {
                        track.capo = child_int(property, "Fret", 0);
                    }
                    _ => {}
                }
            }
            read_chords(properties, &mut track);
        }

        gpx.tracks.push(track);
    }
}

/// GP6 stores the MIDI assignment under `<GeneralMidi>`.
fn read_track_midi_gp6(node: Node, track: &mut GpxTrack, gpx: &GpxDocument) {
    if let Some(gm) = child(node, "GeneralMidi") {
        track.gm_program = child_int(gm, "Program", 0);
        track.gm_channel_1 = child_int_opt(gm, "PrimaryChannel")
            .unwrap_or_else(|| free_gm_channel(&gpx.tracks, None));
        track.gm_channel_2 = child_int_opt(gm, "SecondaryChannel")
            .unwrap_or_else(|| free_gm_channel(&gpx.tracks, Some(track)));
    }
}

/// GP7 stores the program under `<Sounds><Sound><MIDI>` and the channels under
/// `<MidiConnection>`; when channels are missing it guesses a percussion track.
fn read_track_midi_gp7(node: Node, track: &mut GpxTrack, gpx: &GpxDocument) {
    let (mut primary, mut secondary) = (-1, -1);
    if let Some(connection) = child(node, "MidiConnection") {
        primary = child_int(connection, "PrimaryChannel", -1);
        secondary = child_int(connection, "SecondaryChannel", -1);
    }
    if let Some(sounds) = child(node, "Sounds") {
        for sound in element_children(sounds, "Sound") {
            if let Some(midi) = child(sound, "MIDI") {
                track.gm_program = child_int(midi, "Program", 0);
            }
        }
    }

    if primary >= 0 && secondary >= 0 {
        track.gm_channel_1 = primary;
        track.gm_channel_2 = secondary;
        return;
    }

    // Unusual .gp file: channels are not defined, so guess percussion.
    let mut is_percussion = false;
    if let Some(instrument_set) = child(node, "InstrumentSet") {
        is_percussion |=
            child_text(instrument_set, "Name").is_some_and(|s| s.to_lowercase().contains("drum"));
        is_percussion |=
            child_text(instrument_set, "Type").is_some_and(|s| s.to_lowercase().contains("drum"));
    }
    is_percussion &= track.gm_program == 0;

    if is_percussion {
        track.gm_channel_1 = DEFAULT_PERCUSSION_CHANNEL;
        track.gm_channel_2 = DEFAULT_PERCUSSION_CHANNEL;
    } else {
        track.gm_channel_1 = free_gm_channel(&gpx.tracks, None);
        track.gm_channel_2 = free_gm_channel(&gpx.tracks, Some(track));
    }
}

/// Chord diagrams belong to the track whose properties define them.
fn read_chords(properties: Node, track: &mut GpxTrack) {
    for property in element_children(properties, "Property") {
        if attr(property, "name") != Some("DiagramCollection") {
            continue;
        }
        let Some(items) = child(property, "Items") else {
            continue;
        };
        for item in element_children(items, "Item") {
            let Some(diagram) = child(item, "Diagram") else {
                continue;
            };
            let Some(string_count) = attr_int_opt(diagram, "stringCount") else {
                continue;
            };
            // with a corrupt count, the chord keeps its name without frets
            let string_count = usize::try_from(string_count)
                .ok()
                .filter(|&count| count <= MAX_CHORD_STRINGS)
                .unwrap_or(0);
            let base_fret = attr_int_opt(diagram, "baseFret");
            // one entry per string, like TuxGuitar
            let mut chord = GpxChord {
                id: attr_int(item, "id"),
                name: attr(item, "name").map(str::to_string),
                base_fret,
                frets: vec![None; string_count],
            };
            // prefer the fingering positions and fall back to the frets, like TuxGuitar
            if !read_chord_fingering(diagram, &mut chord.frets) {
                for fret in element_children(diagram, "Fret") {
                    // the string attribute is zero-based
                    if let Some(string) = attr_int_opt(fret, "string")
                        && let Ok(string) = usize::try_from(string)
                        && let Some(slot) = chord.frets.get_mut(string)
                    {
                        *slot = attr_int_opt(fret, "fret");
                    }
                }
            }
            track.chords.push(chord);
        }
    }
}

/// Reads `<Fingering><Position>` into `frets`, which like `<Fret>` are relative
/// to the base fret. Returns whether any position was found.
fn read_chord_fingering(diagram: Node, frets: &mut [Option<i32>]) -> bool {
    let Some(fingering) = child(diagram, "Fingering") else {
        return false;
    };
    let mut found = false;
    for position in element_children(fingering, "Position") {
        let (Some(fret), Some(string)) = (
            attr_int_opt(position, "fret"),
            attr_int_opt(position, "string"),
        ) else {
            continue;
        };
        let Some(slot) = usize::try_from(string).ok().and_then(|s| frets.get_mut(s)) else {
            continue;
        };
        if fret >= 0 {
            *slot = Some(fret);
            found = true;
        }
    }
    found
}

fn read_master_bars(root: Node, gpx: &mut GpxDocument) -> Result<(), RuxError> {
    let Some(master_bars) = child(root, "MasterBars") else {
        return Ok(());
    };
    for node in element_children(master_bars, "MasterBar") {
        let mut mbar = GpxMasterBar {
            bar_ids: child_ids(node, "Bars")?.unwrap_or_default(),
            time: match child_text(node, "Time") {
                Some(time) => time
                    .split_once('/')
                    .and_then(|(num, den)| {
                        TimeSignature::new(num.trim().parse().ok()?, den.trim().parse().ok()?)
                    })
                    .ok_or_else(|| {
                        RuxError::ParsingError(format!("Invalid time signature: {time}"))
                    })?,
                None => TimeSignature::default(),
            },
            triplet_feel: child_text(node, "TripletFeel"),
            alternate_endings: child_int_array(node, "AlternateEndings", ' '),
            ..Default::default()
        };

        if let Some(repeat) = child(node, "Repeat") {
            mbar.repeat_start = attr_bool(repeat, "start");
            if attr_bool(repeat, "end") {
                mbar.repeat_count = attr_int(repeat, "count")
                    .saturating_sub(1)
                    .clamp(0, i32::from(i8::MAX)) as i8;
            }
        }
        if let Some(key) = child(node, "Key") {
            mbar.accidental_count = child_int(key, "AccidentalCount", 0);
            mbar.mode = child_text(key, "Mode");
        }
        if let Some(section) = child(node, "Section") {
            mbar.marker_text =
                child_text(section, "Text").map(|t| t.replace('\n', "").trim().to_string());
        }
        if let Some(directions) = child(node, "Directions") {
            let names = |name| {
                element_children(directions, name)
                    .map(|n| element_text(n).trim().to_string())
                    .collect()
            };
            mbar.direction_targets = names("Target");
            mbar.direction_jumps = names("Jump");
        }

        gpx.master_bars.push(mbar);
    }
    Ok(())
}

fn read_bars(root: Node, gpx: &mut GpxDocument) -> Result<(), RuxError> {
    let Some(bars) = child(root, "Bars") else {
        return Ok(());
    };
    for node in element_children(bars, "Bar") {
        gpx.bars.push(GpxBar {
            id: attr_int(node, "id"),
            voice_ids: child_ids(node, "Voices")?.unwrap_or_default(),
            simile_mark: child_text(node, "SimileMark"),
        });
    }
    Ok(())
}

fn read_voices(root: Node, gpx: &mut GpxDocument) -> Result<(), RuxError> {
    let Some(voices) = child(root, "Voices") else {
        return Ok(());
    };
    for node in element_children(voices, "Voice") {
        gpx.voices.push(GpxVoice {
            id: attr_int(node, "id"),
            beat_ids: child_ids(node, "Beats")?.unwrap_or_default(),
        });
    }
    Ok(())
}

fn read_beats(root: Node, gpx: &mut GpxDocument) -> Result<(), RuxError> {
    let Some(beats) = child(root, "Beats") else {
        return Ok(());
    };
    for node in element_children(beats, "Beat") {
        let mut beat = GpxBeat {
            id: attr_int(node, "id"),
            dynamic: child_text(node, "Dynamic").and_then(|d| GpxDynamic::parse(&d)),
            text: child_text(node, "FreeText").unwrap_or_default(),
            rhythm_id: child(node, "Rhythm")
                .and_then(|r| attr_int_opt(r, "ref"))
                .unwrap_or(0),
            tremolo: child_int_array(node, "Tremolo", '/'),
            note_ids: child_ids(node, "Notes")?,
            chord_id: child_int_opt(node, "Chord"),
            fade_in: child_text(node, "Fadding").as_deref() == Some("FadeIn"),
            grace_notes: child_text(node, "GraceNotes"),
            ..Default::default()
        };

        // GP7 writes the whammy bar as an element, GPX as properties
        if let Some(whammy) = child(node, "Whammy") {
            read_whammy(&mut beat.whammy_bar, whammy);
        }

        if let Some(properties) = child(node, "Properties") {
            for property in element_children(properties, "Property") {
                match attr(property, "name") {
                    Some("PickStroke") => {
                        beat.pick_stroke = direction_of(property);
                    }
                    Some("Brush") => {
                        beat.brush = direction_of(property);
                    }
                    Some("Slapped") => beat.slapped = child(property, "Enable").is_some(),
                    Some("Popped") => beat.popped = child(property, "Enable").is_some(),
                    Some("WhammyBar") => {
                        beat.whammy_bar.enabled = child(property, "Enable").is_some();
                    }
                    Some(name) if let Some(point) = name.strip_prefix("WhammyBar") => {
                        read_curve_point(&mut beat.whammy_bar, point, property);
                    }
                    _ => {}
                }
            }
        }
        // an arpeggio, its own element, rolls the chord like a brush in its
        // direction, as alphaTab plays it; a brush takes precedence
        if beat.brush.is_none() {
            beat.brush = child_text(node, "Arpeggio").and_then(|d| GpxDirection::parse(&d));
        }

        gpx.beats.push(beat);
    }
    Ok(())
}

fn read_notes(root: Node, gpx: &mut GpxDocument) {
    let Some(notes) = child(root, "Notes") else {
        return;
    };
    for node in element_children(notes, "Note") {
        let mut note = GpxNote {
            id: attr_int(node, "id"),
            tie_destination: child(node, "Tie")
                .is_some_and(|t| attr(t, "destination") == Some("true")),
            accent: child_int(node, "Accent", 0),
            trill: child_int(node, "Trill", 0),
            let_ring: child(node, "LetRing").is_some(),
            vibrato: child(node, "Vibrato").is_some(),
            ..Default::default()
        };

        if let Some(anti_accent) = child_text(node, "AntiAccent") {
            note.ghost = anti_accent == "Normal";
        }

        if let Some(properties) = child(node, "Properties") {
            for property in element_children(properties, "Property") {
                match attr(property, "name") {
                    Some("String") => note.string = child_int(property, "String", 0),
                    Some("Fret") => note.fret = child_int(property, "Fret", 0),
                    Some("Midi") => note.midi_number = child_int(property, "Number", 0),
                    Some("Tone") => note.tone = child_int(property, "Step", 0),
                    Some("Octave") => note.octave = child_int(property, "Number", 0),
                    Some("Element") => note.element = child_int(property, "Element", 0),
                    Some("Variation") => note.variation = child_int(property, "Variation", 0),
                    Some("Muted") => note.muted_enabled = child(property, "Enable").is_some(),
                    Some("PalmMuted") => {
                        note.palm_muted_enabled = child(property, "Enable").is_some();
                    }
                    Some("Slide") => {
                        note.slide = true;
                        note.slide_flags = child_int(property, "Flags", 0);
                    }
                    Some("Tapped") => note.tapped = child(property, "Enable").is_some(),
                    Some("Bended") => note.bend.enabled = child(property, "Enable").is_some(),
                    Some(name) if let Some(point) = name.strip_prefix("Bend") => {
                        read_curve_point(&mut note.bend, point, property);
                    }
                    Some("HopoOrigin") => note.hammer = true,
                    Some("HarmonicFret") => note.harmonic_fret = child_int(property, "HFret", 0),
                    Some("HarmonicType") => {
                        note.harmonic_type = child_text(property, "HType")
                            .and_then(|kind| GpxHarmonicType::parse(&kind));
                    }
                    _ => {}
                }
            }
        }

        // XProperty id 688062467 carries the trill duration (in divisions).
        if let Some(x_properties) = child(node, "XProperties") {
            for x_property in element_children(x_properties, "XProperty") {
                if attr(x_property, "id") == Some("688062467") {
                    note.trill_duration = child_int(x_property, "Int", 0);
                }
            }
        }

        gpx.notes.push(note);
    }
}

/// Direction of a `PickStroke` or `Brush` property.
fn direction_of(property: Node) -> Option<GpxDirection> {
    child_text(property, "Direction").and_then(|d| GpxDirection::parse(&d))
}

/// One point of a bend or whammy bar curve, from the property name without
/// its `Bend` or `WhammyBar` prefix.
fn read_curve_point(curve: &mut GpxBendCurve, point: &str, property: Node) {
    if let Some(slot) = curve_point(curve, point) {
        *slot = child_int_opt(property, "Float");
    }
}

/// The whammy bar of a GP7 beat: its `Whammy` element holds the curve points
/// as attributes, named like the GPX properties but in lower camel case.
fn read_whammy(curve: &mut GpxBendCurve, whammy: Node) {
    curve.enabled = true;
    for attribute in whammy.attributes() {
        if let Some(slot) = curve_point(curve, attribute.name()) {
            *slot = to_int(attribute.value());
        }
    }
}

/// The point of a curve a GPX property or a GP7 attribute names.
fn curve_point<'a>(curve: &'a mut GpxBendCurve, name: &str) -> Option<&'a mut Option<i32>> {
    Some(match name {
        "OriginValue" | "originValue" => &mut curve.origin_value,
        "MiddleValue" | "middleValue" => &mut curve.middle_value,
        "DestinationValue" | "destinationValue" => &mut curve.destination_value,
        "OriginOffset" | "originOffset" => &mut curve.origin_offset,
        "MiddleOffset1" | "middleOffset1" => &mut curve.middle_offset_1,
        "MiddleOffset2" | "middleOffset2" => &mut curve.middle_offset_2,
        "DestinationOffset" | "destinationOffset" => &mut curve.destination_offset,
        _ => return None,
    })
}

fn read_rhythms(root: Node, gpx: &mut GpxDocument) -> Result<(), RuxError> {
    let Some(rhythms) = child(root, "Rhythms") else {
        return Ok(());
    };
    for node in element_children(rhythms, "Rhythm") {
        let primary_tuplet = child(node, "PrimaryTuplet")
            .map(|tuplet| {
                let component = |name| {
                    u8::try_from(attr_int(tuplet, name))
                        .ok()
                        .filter(|&value| value != 0)
                        .ok_or_else(|| RuxError::ParsingError(format!("Invalid tuplet {name}")))
                };
                Ok::<_, RuxError>((component("num")?, component("den")?))
            })
            .transpose()?;
        let augmentation_dot = child(node, "AugmentationDot");
        gpx.rhythms.push(GpxRhythm {
            id: attr_int(node, "id"),
            note_value: child_text(node, "NoteValue"),
            primary_tuplet,
            augmentation_dot_count: augmentation_dot.map_or(0, |n| attr_int(n, "count")),
        });
    }
    Ok(())
}

/// Find the lowest non-percussion MIDI channel not yet used by any track.
fn free_gm_channel(tracks: &[GpxTrack], track_to_check: Option<&GpxTrack>) -> i32 {
    let mut channel = 0;
    loop {
        channel += 1;
        let used_by_check =
            track_to_check.is_some_and(|t| t.gm_channel_1 == channel || t.gm_channel_2 == channel);
        let used_by_any = tracks
            .iter()
            .any(|t| t.gm_channel_1 == channel || t.gm_channel_2 == channel);
        if !used_by_check && !used_by_any && channel != DEFAULT_PERCUSSION_CHANNEL {
            return channel;
        }
    }
}

// --- XML navigation helpers (mirroring GPXDocumentReader's getters) ---

/// First direct element child of `node` with the given tag name.
fn child<'a>(node: Node<'a, 'a>, name: &str) -> Option<Node<'a, 'a>> {
    node.children().find(|n| n.has_tag_name(name))
}

/// All direct element children of `node` with the given tag name.
fn element_children<'a>(node: Node<'a, 'a>, name: &'a str) -> impl Iterator<Item = Node<'a, 'a>> {
    node.children().filter(move |n| n.has_tag_name(name))
}

/// Concatenated text content of an element (including CDATA).
fn element_text(node: Node) -> String {
    node.descendants()
        .filter(Node::is_text)
        .filter_map(|n| n.text())
        .collect()
}

/// Text content of the first child element named `name`.
fn child_text(node: Node, name: &str) -> Option<String> {
    child(node, name).map(element_text)
}

/// Integer content of the first child element named `name`, or `default`.
fn child_int(node: Node, name: &str, default: i32) -> i32 {
    child_int_opt(node, name).unwrap_or(default)
}

fn child_int_opt(node: Node, name: &str) -> Option<i32> {
    child_text(node, name).as_deref().and_then(to_int)
}

/// Keep each reference in its original slot. An invalid ID must never
/// silently refer to the first bar, voice, beat or note.
fn child_ids(node: Node, name: &str) -> Result<Option<Vec<i32>>, RuxError> {
    child_text(node, name)
        .map(|ids| {
            ids.split_whitespace()
                .map(|id| {
                    id.parse()
                        .map_err(|_| RuxError::ParsingError(format!("Invalid {name} ID: {id}")))
                })
                .collect()
        })
        .transpose()
}

/// Split the child element's text on `sep` and parse each piece as an integer
/// (unparseable pieces become 0). Returns `None` when the child is absent.
fn child_int_array(node: Node, name: &str, sep: char) -> Option<Vec<i32>> {
    let text = child_text(node, name)?;
    if sep == ' ' {
        return Some(
            text.split_whitespace()
                .map(|p| to_int(p).unwrap_or(0))
                .collect(),
        );
    }
    Some(
        text.trim()
            .split(sep)
            .map(|p| to_int(p.trim()).unwrap_or(0))
            .collect(),
    )
}

fn attr<'a>(node: Node<'a, 'a>, name: &str) -> Option<&'a str> {
    node.attribute(name)
}

fn attr_int(node: Node, name: &str) -> i32 {
    attr_int_opt(node, name).unwrap_or(0)
}

fn attr_int_opt(node: Node, name: &str) -> Option<i32> {
    node.attribute(name).and_then(to_int)
}

fn attr_bool(node: Node, name: &str) -> bool {
    node.attribute(name) == Some("true")
}

/// Parse an integer the way Tuxguitar's `BigDecimal(..).intValue()` does:
/// accept plain integers and truncate decimal values (e.g. "100.0" -> 100).
fn to_int(s: &str) -> Option<i32> {
    let s = s.trim();
    if let Ok(v) = s.parse::<i32>() {
        return Some(v);
    }
    s.parse::<f64>().ok().map(|f| f as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::gp67::file_system::GpxFileSystem;

    #[test]
    fn references_ignore_whitespace_but_reject_invalid_ids() {
        let read = |ids| {
            read_document(
                &format!(
                    "<GPIF><MasterBars><MasterBar><Bars>{ids}</Bars></MasterBar></MasterBars></GPIF>"
                ),
                GpifVersion::Gp7,
            )
        };
        assert_eq!(
            read(" 0  1\n2\t-1 ").unwrap().master_bars[0].bar_ids,
            [0, 1, 2, -1]
        );
        assert!(read("  ").unwrap().master_bars[0].bar_ids.is_empty());
        assert!(read("0 x 1").is_err());
    }

    #[test]
    fn invalid_timing_is_rejected_before_conversion() {
        for xml in [
            "<GPIF><MasterBars><MasterBar><Time>4/0</Time></MasterBar></MasterBars></GPIF>",
            r#"<GPIF><Rhythms><Rhythm><PrimaryTuplet num="256" den="2"/></Rhythm></Rhythms></GPIF>"#,
        ] {
            assert!(read_document(xml, GpifVersion::Gp7).is_err());
        }
    }

    #[test]
    fn a_gp7_whammy_element_is_read_like_the_gpx_properties() {
        let gp7 = r#"<GPIF><Beats><Beat id="0"><Whammy originValue="0.000000" middleValue="-100.000000" destinationValue="0.000000" originOffset="0.000000" middleOffset1="50.000000" middleOffset2="50.000000" destinationOffset="100.000000" /></Beat></Beats></GPIF>"#;
        let gpx = r#"<GPIF><Beats><Beat id="0"><Properties>
            <Property name="WhammyBar"><Enable /></Property>
            <Property name="WhammyBarOriginValue"><Float>0.000000</Float></Property>
            <Property name="WhammyBarMiddleValue"><Float>-100.000000</Float></Property>
            <Property name="WhammyBarDestinationValue"><Float>0.000000</Float></Property>
            <Property name="WhammyBarOriginOffset"><Float>0.000000</Float></Property>
            <Property name="WhammyBarMiddleOffset1"><Float>50.000000</Float></Property>
            <Property name="WhammyBarMiddleOffset2"><Float>50.000000</Float></Property>
            <Property name="WhammyBarDestinationOffset"><Float>100.000000</Float></Property>
        </Properties></Beat></Beats></GPIF>"#;
        let whammy = |xml| {
            let mut doc = read_document(xml, GpifVersion::Gp7).unwrap();
            doc.beats.remove(0).whammy_bar
        };
        let curve = whammy(gp7);
        assert_eq!(curve, whammy(gpx));
        assert!(curve.enabled);
        assert_eq!(curve.middle_value, Some(-100));
        assert_eq!(curve.destination_offset, Some(100));
    }

    #[test]
    fn an_arpeggio_rolls_like_a_brush() {
        let brush = |inner: &str| {
            let xml = format!(r#"<GPIF><Beats><Beat id="0">{inner}</Beat></Beats></GPIF>"#);
            read_document(&xml, GpifVersion::Gp7).unwrap().beats[0].brush
        };
        assert_eq!(brush("<Arpeggio>Up</Arpeggio>"), Some(GpxDirection::Up));
        assert_eq!(brush("<Arpeggio>Down</Arpeggio>"), Some(GpxDirection::Down));
        assert_eq!(brush(""), None);
        // the brush property wins over the arpeggio
        let both = r#"<Arpeggio>Up</Arpeggio><Properties>
            <Property name="Brush"><Direction>Down</Direction></Property>
        </Properties>"#;
        assert_eq!(brush(both), Some(GpxDirection::Down));
    }

    #[test]
    fn a_chord_with_a_corrupt_string_count_keeps_only_its_name() {
        let frets = |string_count: &str| {
            let xml = format!(
                r#"<GPIF><Tracks><Track id="0"><Properties>
                <Property name="DiagramCollection"><Items><Item id="1" name="Am">
                <Diagram stringCount="{string_count}" baseFret="0"><Fret string="1" fret="2"/></Diagram>
                </Item></Items></Property></Properties></Track></Tracks></GPIF>"#
            );
            let mut doc = read_document(&xml, GpifVersion::Gp6).unwrap();
            let chord = doc.tracks.remove(0).chords.remove(0);
            assert_eq!(chord.name.as_deref(), Some("Am"));
            chord.frets
        };
        assert_eq!(frets("3"), vec![None, Some(2), None]);
        assert!(frets("2147483647").is_empty());
        assert!(frets("-1").is_empty());
    }

    // Only fixtures committed to the repo (test-files/ is otherwise gitignored).
    const FIXTURES: &[&str] = &["test-files/Tyr - Evening Star.gpx"];

    fn read_fixture(path: &str) -> GpxDocument {
        let data = std::fs::read(path).unwrap_or_else(|e| panic!("read {path}: {e}"));
        let fs = GpxFileSystem::load(&data).unwrap_or_else(|e| panic!("load {path}: {e}"));
        let xml = fs.file_contents("score.gpif").expect("score.gpif");
        let xml = std::str::from_utf8(xml).expect("utf8 gpif");
        read_document(xml, GpifVersion::Gp6).unwrap_or_else(|e| panic!("read_document {path}: {e}"))
    }

    #[test]
    fn reads_all_fixtures_with_consistent_references() {
        for path in FIXTURES {
            let doc = read_fixture(path);

            assert!(!doc.tracks.is_empty(), "{path}: no tracks");
            assert!(!doc.master_bars.is_empty(), "{path}: no master bars");
            assert!(!doc.bars.is_empty(), "{path}: no bars");
            assert!(!doc.voices.is_empty(), "{path}: no voices");
            assert!(!doc.beats.is_empty(), "{path}: no beats");
            assert!(!doc.rhythms.is_empty(), "{path}: no rhythms");

            // Every id reference in the tree must resolve in the flat lists.
            for mbar in &doc.master_bars {
                for &bar_id in &mbar.bar_ids {
                    assert!(doc.bar(bar_id).is_some(), "{path}: dangling bar {bar_id}");
                }
            }
            for bar in &doc.bars {
                for &voice_id in &bar.voice_ids {
                    if voice_id >= 0 {
                        assert!(
                            doc.voice(voice_id).is_some(),
                            "{path}: dangling voice {voice_id}"
                        );
                    }
                }
            }
            for voice in &doc.voices {
                for &beat_id in &voice.beat_ids {
                    assert!(
                        doc.beat(beat_id).is_some(),
                        "{path}: dangling beat {beat_id}"
                    );
                }
            }
            for beat in &doc.beats {
                assert!(
                    doc.rhythm(beat.rhythm_id).is_some(),
                    "{path}: dangling rhythm"
                );
                if let Some(note_ids) = &beat.note_ids {
                    for &note_id in note_ids {
                        assert!(
                            doc.note(note_id).is_some(),
                            "{path}: dangling note {note_id}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn reads_tyr_evening_star_metadata() {
        let doc = read_fixture("test-files/Tyr - Evening Star.gpx");
        assert_eq!(doc.score.title.as_deref(), Some("Evening Star"));
        assert_eq!(doc.score.artist.as_deref(), Some("TYR"));
        assert_eq!(doc.score.album.as_deref(), Some("The Lay Of Thrym"));
        assert_eq!(doc.notes.len(), 298);

        // Tracks carry tuning + MIDI assignment.
        let track = &doc.tracks[0];
        assert!(!track.name.is_empty());
        assert!(track.tuning_pitches.as_ref().is_some_and(|t| !t.is_empty()));
    }
}
