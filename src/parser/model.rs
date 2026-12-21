//! Data model for parsed Guitar Pro songs (version-agnostic).

pub const MAX_VOICES: u32 = 2;

pub const QUARTER_TIME: u32 = 960;
pub const QUARTER: u16 = 4;

pub const DURATION_EIGHTH: u8 = 8;
pub const DURATION_SIXTEENTH: u8 = 16;
pub const DURATION_THIRTY_SECOND: u8 = 32;
pub const DURATION_SIXTY_FOURTH: u8 = 64;

pub const BEND_EFFECT_MAX_POSITION_LENGTH: f32 = 12.0;

pub const SEMITONE_LENGTH: f32 = 1.0;
pub const GP_BEND_SEMITONE: f32 = 25.0;
pub const GP_BEND_POSITION: f32 = 60.0;

pub const SHARP_NOTES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

pub const DEFAULT_PERCUSSION_BANK: u8 = 128;

pub const DEFAULT_BANK: u8 = 0;

pub const MIN_VELOCITY: i16 = 15;
pub const VELOCITY_INCREMENT: i16 = 16;
pub const DEFAULT_VELOCITY: i16 = MIN_VELOCITY + VELOCITY_INCREMENT * 5; // FORTE

/// Convert Guitar Pro dynamic value to raw MIDI velocity
pub const fn convert_velocity(v: i16) -> i16 {
    MIN_VELOCITY + (VELOCITY_INCREMENT * v) - VELOCITY_INCREMENT
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Default)]
pub enum GpVersion {
    GP1,
    GP2,
    #[default]
    GP3,
    GP4,
    GP4_06,
    GP5,
    GP5_10,
    GP6,
    GP7,
}

#[derive(Debug, PartialEq, Default)]
pub struct Song {
    pub version: GpVersion,
    pub song_info: SongInfo,
    pub triplet_feel: Option<bool>, // only < GP5
    pub lyrics: Option<Lyrics>,
    pub page_setup: Option<PageSetup>,
    pub tempo: Tempo,
    pub hide_tempo: Option<bool>,
    pub key_signature: i8,
    pub octave: Option<i8>,
    pub midi_channels: Vec<MidiChannel>,
    pub measure_headers: Vec<MeasureHeader>,
    pub tracks: Vec<Track>,
}

/// Round to the nearest integer with halves going up, as Java's `Math.round`
/// that TuxGuitar converts values with: -2.5 gives -2, where `f32::round`
/// gives -3.
pub fn round_half_up(value: f32) -> f32 {
    (value + 0.5).floor()
}

/// A channel's settings, as MIDI values (0-127).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MidiChannel {
    pub channel_id: u8,
    pub effect_channel_id: u8,
    pub instrument: i32,
    pub volume: i8,
    pub balance: i8,
    pub chorus: i8,
    pub reverb: i8,
    pub phaser: i8,
    pub tremolo: i8,
    pub bank: u8,
}

impl MidiChannel {
    pub const fn is_percussion(&self) -> bool {
        self.bank == DEFAULT_PERCUSSION_BANK
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Padding {
    pub right: i32,
    pub top: i32,
    pub left: i32,
    pub bottom: i32,
}
#[derive(Debug, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, PartialEq)]
pub struct PageSetup {
    pub page_size: Point,
    pub page_margin: Padding,
    pub score_size_proportion: f32,
    pub header_and_footer: i16,
    pub title: String,
    pub subtitle: String,
    pub artist: String,
    pub album: String,
    pub words: String,
    pub music: String,
    pub word_and_music: String,
    pub copyright: String,
    pub page_number: String,
}
#[derive(Debug, PartialEq, Eq)]
pub struct Lyrics {
    pub track_choice: i32,
    pub lines: Vec<(i32, String)>,
}

#[derive(Debug, PartialEq, Eq, Default)]
pub struct SongInfo {
    pub name: String,
    pub subtitle: String,
    pub artist: String,
    pub album: String,
    pub author: String,
    pub words: Option<String>,
    pub copyright: String,
    pub writer: String,
    pub instructions: String,
    pub notices: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Marker {
    pub title: String,
    pub color: i32,
}

pub const KEY_SIGNATURES: [&str; 34] = [
    "F♭ major",
    "C♭ major",
    "G♭ major",
    "D♭ major",
    "A♭ major",
    "E♭ major",
    "B♭ major",
    "F major",
    "C major",
    "G major",
    "D major",
    "A major",
    "E major",
    "B major",
    "F# major",
    "C# major",
    "G# major",
    "D♭ minor",
    "A♭ minor",
    "E♭ minor",
    "B♭ minor",
    "F minor",
    "C minor",
    "G minor",
    "D minor",
    "A minor",
    "E minor",
    "B minor",
    "F# minor",
    "C# minor",
    "G# minor",
    "D# minor",
    "A# minor",
    "E# minor",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeySignature {
    pub key: i8,
    pub is_minor: bool,
}

impl KeySignature {
    pub const fn new(key: i8, is_minor: bool) -> Self {
        KeySignature { key, is_minor }
    }
}

impl std::fmt::Display for KeySignature {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let index: usize = if self.is_minor {
            (25i8 + self.key) as usize
        } else {
            (8i8 + self.key) as usize
        };
        write!(f, "{}", KEY_SIGNATURES[index])
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum TripletFeel {
    None,
    Eighth,
    Sixteenth,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Tempo {
    pub value: u32,
    pub name: Option<String>,
}

impl Tempo {
    pub const fn new(value: u32, name: Option<String>) -> Self {
        Tempo { value, name }
    }
}

impl Default for Tempo {
    fn default() -> Self {
        Tempo {
            value: 120,
            name: None,
        }
    }
}

/// A tempo change inside a measure, relative to its start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TempoChange {
    pub offset: u32,
    pub bpm: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub struct MeasureHeader {
    pub start: u32,
    pub time_signature: TimeSignature,
    pub tempo: Tempo,
    pub tempo_changes: Vec<TempoChange>,
    pub marker: Option<Marker>,
    pub repeat_open: bool,
    /// Alternative ending bitmask: bit i set = ending i+1 plays on repetition i.
    /// Always a bitmask after parsing — GP3/GP4 store a count on disk, which
    /// the parser converts (see gp345 `convert_repeat_alternative`).
    pub repeat_alternative: u8,
    pub repeat_close: i8,
    pub triplet_feel: TripletFeel,
    pub key_signature: KeySignature,
    /// Navigation signs a jump can land on or stop at: segno, coda, fine.
    pub targets: Vec<DirectionTarget>,
    /// Jumps taken once the measure and its repeats are played: D.C., D.S.,
    /// To Coda.
    pub jumps: Vec<DirectionJump>,
}

impl Default for MeasureHeader {
    fn default() -> Self {
        MeasureHeader {
            start: QUARTER_TIME,
            time_signature: TimeSignature::default(),
            tempo: Tempo::default(),
            tempo_changes: Vec::new(),
            marker: None,
            repeat_open: false,
            repeat_alternative: 0,
            repeat_close: 0,
            triplet_feel: TripletFeel::None,
            key_signature: KeySignature::new(0, false),
            targets: Vec::new(),
            jumps: Vec::new(),
        }
    }
}

/// A navigation sign of the score that a jump lands on, or that ends the
/// way back after one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectionTarget {
    Segno,
    SegnoSegno,
    Coda,
    DoubleCoda,
    Fine,
}

impl DirectionTarget {
    /// From its GPIF name.
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "Segno" => Self::Segno,
            "SegnoSegno" => Self::SegnoSegno,
            "Coda" => Self::Coda,
            "DoubleCoda" => Self::DoubleCoda,
            "Fine" => Self::Fine,
            _ => return None,
        })
    }
}

/// A jump through the score, named as Guitar Pro names it.
///
/// D.C. (da capo) goes back to the start and D.S. (dal segno) to the segno;
/// "al Coda" then plays until the To Coda sign and skips to the coda, and
/// "al Fine" stops at the fine. To Coda is only followed on such a way back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum DirectionJump {
    DaCapo,
    DaCapoAlCoda,
    DaCapoAlDoubleCoda,
    DaCapoAlFine,
    DaSegno,
    DaSegnoAlCoda,
    DaSegnoAlDoubleCoda,
    DaSegnoAlFine,
    DaSegnoSegno,
    DaSegnoSegnoAlCoda,
    DaSegnoSegnoAlDoubleCoda,
    DaSegnoSegnoAlFine,
    /// To Coda.
    DaCoda,
    /// To Double Coda.
    DaDoubleCoda,
}

impl DirectionJump {
    /// From its GPIF name.
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "DaCapo" => Self::DaCapo,
            "DaCapoAlCoda" => Self::DaCapoAlCoda,
            "DaCapoAlDoubleCoda" => Self::DaCapoAlDoubleCoda,
            "DaCapoAlFine" => Self::DaCapoAlFine,
            "DaSegno" => Self::DaSegno,
            "DaSegnoAlCoda" => Self::DaSegnoAlCoda,
            "DaSegnoAlDoubleCoda" => Self::DaSegnoAlDoubleCoda,
            "DaSegnoAlFine" => Self::DaSegnoAlFine,
            "DaSegnoSegno" => Self::DaSegnoSegno,
            "DaSegnoSegnoAlCoda" => Self::DaSegnoSegnoAlCoda,
            "DaSegnoSegnoAlDoubleCoda" => Self::DaSegnoSegnoAlDoubleCoda,
            "DaSegnoSegnoAlFine" => Self::DaSegnoSegnoAlFine,
            "DaCoda" => Self::DaCoda,
            "DaDoubleCoda" => Self::DaDoubleCoda,
            _ => return None,
        })
    }

    /// The sign the jump lands on; `None` for the start of the song.
    pub const fn destination(self) -> Option<DirectionTarget> {
        match self {
            Self::DaCapo | Self::DaCapoAlCoda | Self::DaCapoAlDoubleCoda | Self::DaCapoAlFine => {
                None
            }
            Self::DaSegno
            | Self::DaSegnoAlCoda
            | Self::DaSegnoAlDoubleCoda
            | Self::DaSegnoAlFine => Some(DirectionTarget::Segno),
            Self::DaSegnoSegno
            | Self::DaSegnoSegnoAlCoda
            | Self::DaSegnoSegnoAlDoubleCoda
            | Self::DaSegnoSegnoAlFine => Some(DirectionTarget::SegnoSegno),
            Self::DaCoda => Some(DirectionTarget::Coda),
            Self::DaDoubleCoda => Some(DirectionTarget::DoubleCoda),
        }
    }

    /// What ends the way back after the jump: the coda its To Coda sign
    /// skips to, or the fine; `None` plays on to the end.
    pub const fn until(self) -> Option<DirectionTarget> {
        match self {
            Self::DaCapoAlCoda | Self::DaSegnoAlCoda | Self::DaSegnoSegnoAlCoda => {
                Some(DirectionTarget::Coda)
            }
            Self::DaCapoAlDoubleCoda
            | Self::DaSegnoAlDoubleCoda
            | Self::DaSegnoSegnoAlDoubleCoda => Some(DirectionTarget::DoubleCoda),
            Self::DaCapoAlFine | Self::DaSegnoAlFine | Self::DaSegnoSegnoAlFine => {
                Some(DirectionTarget::Fine)
            }
            _ => None,
        }
    }

    /// To Coda and To Double Coda, followed only on the way back.
    pub const fn is_to_coda(self) -> bool {
        matches!(self, Self::DaCoda | Self::DaDoubleCoda)
    }
}

impl MeasureHeader {
    pub fn tempo_at(&self, score_tick: u32) -> u32 {
        let offset = score_tick.saturating_sub(self.start);
        self.tempo_changes
            .iter()
            .rev()
            .find(|change| change.offset <= offset)
            .map_or(self.tempo.value, |change| change.bpm)
    }

    pub fn length(&self) -> u32 {
        let numerator = u32::from(self.time_signature.numerator);
        let denominator = self.time_signature.denominator.time();
        numerator * denominator
    }
}

#[derive(Debug, PartialEq, Eq, Clone)]
pub struct TimeSignature {
    pub numerator: u8,
    pub denominator: Duration,
}

impl TimeSignature {
    pub fn new(numerator: u8, denominator: u8) -> Option<Self> {
        (numerator != 0 && denominator.is_power_of_two() && denominator <= 64).then(|| Self {
            numerator,
            denominator: Duration {
                value: u16::from(denominator),
                ..Default::default()
            },
        })
    }
}

impl Default for TimeSignature {
    fn default() -> Self {
        TimeSignature {
            numerator: 4,
            denominator: Duration::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Duration {
    pub value: u16,
    pub dotted: bool,
    pub double_dotted: bool,
    pub tuplet_enters: u8,
    pub tuplet_times: u8,
}

impl Default for Duration {
    fn default() -> Self {
        Duration {
            value: QUARTER,
            dotted: false,
            double_dotted: false,
            tuplet_enters: 1,
            tuplet_times: 1,
        }
    }
}

impl Duration {
    /// Whether this duration belongs to a tuplet (a non-normal division).
    pub const fn is_tuplet(&self) -> bool {
        self.tuplet_enters != 1 || self.tuplet_times != 1
    }

    /// Whether two durations share the same tuplet division.
    pub const fn same_tuplet_division(&self, other: &Self) -> bool {
        self.tuplet_enters == other.tuplet_enters && self.tuplet_times == other.tuplet_times
    }

    pub fn convert_time(&self, time: u32) -> u32 {
        log::debug!(
            "time:{} tuplet_times:{} tuplet_enters:{}",
            time,
            self.tuplet_times,
            self.tuplet_enters
        );
        time * u32::from(self.tuplet_times) / u32::from(self.tuplet_enters)
    }

    pub fn time(&self) -> u32 {
        let mut time = QUARTER_TIME as f32 * (4.0 / f32::from(self.value));
        if self.dotted {
            time += time / 2.0;
        } else if self.double_dotted {
            time += (time / 4.0) * 3.0;
        }
        self.convert_time(time as u32)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BendPoint {
    pub position: u8,
    pub value: i8,
}

impl BendPoint {
    pub fn get_time(&self, duration: u32) -> u32 {
        let time = duration as f32 * f32::from(self.position) / BEND_EFFECT_MAX_POSITION_LENGTH;
        time as u32
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct BendEffect {
    pub points: Vec<BendPoint>,
}

impl BendEffect {
    /// Bend movements for graphical display, one entry per direction change:
    /// positive = bend up to that value, negative = release down from that value.
    /// An empty result means a held (flat) bend.
    /// Port of TuxGuitar's `TGEffectBend.updateMovements`.
    pub fn movements(&self) -> Vec<i32> {
        let mut movements = Vec::new();
        if self.points.len() < 2 {
            return movements;
        }
        // i32 arithmetic like the Java reference: i8 would overflow on
        // extreme point values from corrupt files
        let mut start = i32::from(self.points[0].value);
        let mut current = i32::from(self.points[1].value);
        for point in &self.points[2..] {
            let next = i32::from(point.value);
            if (next - current) * (current - start) < 0 {
                // direction changed
                if current > start {
                    movements.push(current);
                } else {
                    movements.push(-start);
                }
                start = current;
            }
            current = next;
        }
        // last movement
        if current > start {
            movements.push(current);
        } else if current < start {
            movements.push(-start);
        }
        movements
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TremoloBarEffect {
    pub points: Vec<BendPoint>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraceEffect {
    pub duration: u8,
    pub fret: i8,
    pub is_dead: bool,
    pub is_on_beat: bool,
    pub transition: GraceEffectTransition,
    pub velocity: i16,
}

impl GraceEffect {
    pub fn duration_time(&self) -> f32 {
        // like TuxGuitar: 3 = sixteenth, 2 = thirty-second, default = sixty-fourth
        match self.duration {
            3 => QUARTER_TIME as f32 / 4.0,
            2 => QUARTER_TIME as f32 / 8.0,
            _ => QUARTER_TIME as f32 / 16.0,
        }
    }
}

impl Default for GraceEffect {
    fn default() -> Self {
        GraceEffect {
            duration: 0,
            fret: 0,
            is_dead: false,
            is_on_beat: false,
            transition: GraceEffectTransition::None,
            velocity: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraceEffectTransition {
    /// No transition
    None = 0,
    /// Slide from the grace note to the real one.
    Slide,
    /// Perform a bend from the grace note to the real one.
    Bend,
    /// Perform a hammer on.
    Hammer,
}

impl GraceEffectTransition {
    pub const fn get_grace_effect_transition(value: i8) -> Self {
        match value {
            1 => Self::Slide,
            2 => Self::Bend,
            3 => Self::Hammer,
            // like TuxGuitar, unknown values fall back to no transition
            _ => Self::None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PitchClass {
    pub note: String,
    pub just: i8,
    /// flat (-1), none (0) or sharp (1).
    pub accidental: i8,
    pub value: i8,
}

impl PitchClass {
    /// GP5 supplies an accidental for artificial harmonics. Otherwise use
    /// the same sharp spelling as the tuning labels.
    pub fn new(just: i8, accidental: Option<i8>) -> Self {
        let just = just.rem_euclid(12);
        let value = (i16::from(just) + i16::from(accidental.unwrap_or(0))).rem_euclid(12) as i8;
        let accidental =
            accidental.unwrap_or_else(|| i8::from(SHARP_NOTES[value as usize].ends_with('#')));
        let just = (i16::from(value) - i16::from(accidental)).rem_euclid(12) as i8;
        let suffix = match accidental {
            -1 => "b",
            1 => "#",
            _ => "",
        };
        let note = format!("{}{suffix}", SHARP_NOTES[just as usize]);
        Self {
            note,
            just,
            accidental,
            value,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Octave {
    None,
    Ottava,
    Quindicesima,
    OttavaBassa,
    QuindicesimaBassa,
}

impl Octave {
    pub const fn get_octave(value: u8) -> Self {
        match value {
            1 => Self::Ottava,
            2 => Self::Quindicesima,
            3 => Self::OttavaBassa,
            4 => Self::QuindicesimaBassa,
            // like TuxGuitar, unknown values fall back to no octave
            _ => Self::None,
        }
    }
}

/// `(harmonic fret, key offset)` pairs, from TuxGuitar's
/// `TGEffectHarmonic.NATURAL_FREQUENCIES`.
pub const NATURAL_FREQUENCIES: [(i32, i32); 6] = [
    (12, 12), //AH12 (+12 frets)
    (9, 28),  //AH9 (+28 frets)
    (5, 24),  //AH5 (+24 frets)
    (7, 19),  //AH7 (+19 frets)
    (4, 28),  //AH4 (+28 frets)
    (3, 31),  //AH3 (+31 frets)
];

/// Older formats encode artificial harmonics as a frequency table index.
/// GP5 instead gives the written pitch and octave together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HarmonicEffect {
    Natural,
    Artificial { interval: usize },
    ArtificialPitch { pitch: PitchClass, octave: Octave },
    Tapped { right_hand_fret: Option<u8> },
    Pinch { interval: usize },
    Semi,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlideType {
    IntoFromAbove,
    IntoFromBelow,
    ShiftSlideTo,
    LegatoSlideTo,
    OutDownwards,
    OutUpWards,
}

impl SlideType {
    /// The bit of each slide in the GP5 and GPX slide masks, in the order
    /// they are checked.
    const FLAGS: [(i32, Self); 6] = [
        (0x01, Self::ShiftSlideTo),
        (0x02, Self::LegatoSlideTo),
        (0x04, Self::OutDownwards),
        (0x08, Self::OutUpWards),
        (0x10, Self::IntoFromBelow),
        (0x20, Self::IntoFromAbove),
    ];

    /// The slide named by a GP5 or GPX bit mask. A note flagged as sliding
    /// always slides, like TuxGuitar: without a known bit it shifts.
    pub fn from_flags(flags: i32) -> Self {
        Self::FLAGS
            .iter()
            .find(|(bit, _)| flags & bit != 0)
            .map_or(Self::ShiftSlideTo, |(_, slide)| slide.clone())
    }

    /// Whether the slide glides to the next note on the string, rather than
    /// into or out of the note on its own.
    pub const fn reaches_next(&self) -> bool {
        matches!(self, Self::ShiftSlideTo | Self::LegatoSlideTo)
    }

    /// Whether the slide leads into the note from below or above.
    pub const fn is_into(&self) -> bool {
        matches!(self, Self::IntoFromBelow | Self::IntoFromAbove)
    }

    /// The slide named by a GP4 ordinal, shifting when it is unknown.
    pub const fn from_ordinal(ordinal: i8) -> Self {
        match ordinal {
            -2 => Self::IntoFromAbove,
            -1 => Self::IntoFromBelow,
            2 => Self::LegatoSlideTo,
            3 => Self::OutDownwards,
            4 => Self::OutUpWards,
            _ => Self::ShiftSlideTo,
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TrillEffect {
    pub fret: i8,
    pub duration: Duration,
}

impl TrillEffect {
    /// `None` for unknown periods: TuxGuitar drops the trill entirely.
    pub fn from_trill_period(period: i8) -> Option<u16> {
        match period {
            1 => Some(u16::from(DURATION_SIXTEENTH)),
            2 => Some(u16::from(DURATION_THIRTY_SECOND)),
            3 => Some(u16::from(DURATION_SIXTY_FOURTH)),
            _ => None,
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TremoloPickingEffect {
    pub duration: Duration,
}

impl TremoloPickingEffect {
    /// `None` for unknown values: TuxGuitar drops the tremolo entirely.
    pub fn from_tremolo_value(value: i8) -> Option<u16> {
        match value {
            1 => Some(u16::from(DURATION_EIGHTH)),
            2 => Some(u16::from(DURATION_SIXTEENTH)),
            3 => Some(u16::from(DURATION_THIRTY_SECOND)),
            _ => None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum NoteType {
    Rest,
    Normal,
    Tie,
    Dead,
    Unknown(u8),
}

impl NoteType {
    pub const fn get_note_type(value: u8) -> Self {
        match value {
            0 => Self::Rest,
            1 => Self::Normal,
            2 => Self::Tie,
            3 => Self::Dead,
            _ => Self::Unknown(value),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteEffect {
    pub accentuated_note: bool,
    pub bend: Option<BendEffect>,
    pub ghost_note: bool,
    pub grace: Option<GraceEffect>,
    pub hammer: bool,
    pub harmonic: Option<HarmonicEffect>,
    pub heavy_accentuated_note: bool,
    pub let_ring: bool,
    pub palm_mute: bool,
    pub slide: Option<SlideType>,
    pub staccato: bool,
    pub tremolo_picking: Option<TremoloPickingEffect>,
    pub trill: Option<TrillEffect>,
    pub fade_in: bool,
    pub vibrato: bool,
    pub slap: SlapEffect,
    pub tremolo_bar: Option<TremoloBarEffect>,
}

impl Default for NoteEffect {
    fn default() -> Self {
        NoteEffect {
            accentuated_note: false,
            bend: None,
            ghost_note: false,
            grace: None,
            hammer: false,
            harmonic: None,
            heavy_accentuated_note: false,
            let_ring: false,
            palm_mute: false,
            slide: None,
            staccato: false,
            tremolo_picking: None,
            trill: None,
            fade_in: false,
            vibrato: false,
            slap: SlapEffect::None,
            tremolo_bar: None,
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Chord {
    pub length: u8,
    pub name: String,
    pub first_fret: Option<u32>,
    pub strings: Vec<i8>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub enum BeatStrokeDirection {
    #[default]
    None,
    Up,
    Down,
}

#[derive(Debug, PartialEq, Eq)]
pub struct BeatStroke {
    pub direction: BeatStrokeDirection,
    pub value: u16,
}

impl BeatStroke {
    pub fn is_empty(&self) -> bool {
        self.direction == BeatStrokeDirection::None || self.value == 0
    }

    // A small time increment that depends on note duration and stroke intensity.
    pub fn increment_for_duration(&self, beat_duration: u32) -> u32 {
        if self.value == 0 {
            return 0;
        }
        // stroke speed is based on the smallest rhythmic value
        let duration = beat_duration.min(QUARTER_TIME);
        ((duration as f32 / 8.0) * (4.0 / f32::from(self.value))).round() as u32
    }
}

impl Default for BeatStroke {
    fn default() -> Self {
        BeatStroke {
            direction: BeatStrokeDirection::None,
            value: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlapEffect {
    None,
    Tapping,
    Slapping,
    Popping,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct BeatEffects {
    pub stroke: BeatStroke,
    /// Picking direction indication (up/down), unrelated to the brush stroke.
    pub pick_stroke: BeatStrokeDirection,
    pub chord: Option<Chord>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Note {
    pub value: i16,
    pub velocity: i16,
    pub string: i8,
    pub effect: NoteEffect,
    pub swap_accidentals: bool,
    pub kind: NoteType,
}

impl Note {
    pub const fn new(note_effect: NoteEffect) -> Self {
        Note {
            value: 0,
            velocity: DEFAULT_VELOCITY,
            string: 1,
            effect: note_effect,
            swap_accidentals: false,
            kind: NoteType::Rest,
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Beat {
    pub notes: Vec<Note>,
    pub duration: Duration,
    pub empty: bool,
    pub text: String,
    pub start: u32,
    pub effect: BeatEffects,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Voice {
    pub beats: Vec<Beat>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Measure {
    pub voices: Vec<Voice>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Track {
    pub number: i32,
    pub offset: i32,
    pub channel_id: u8,
    pub name: String,
    pub strings: Vec<(i32, i32)>,
    pub color: i32,
    pub midi_port: u8,
    pub fret_count: u8,
    pub measures: Vec<Measure>,
}

impl Default for Track {
    fn default() -> Self {
        Track {
            number: 1,
            offset: 0,
            channel_id: 0,
            name: String::new(),
            strings: vec![],
            color: 0,
            midi_port: 0,
            fret_count: 24,
            measures: vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_named_after_its_sharps_or_flats() {
        let name = |key, is_minor| KeySignature::new(key, is_minor).to_string();
        assert_eq!(name(0, false), "C major");
        assert_eq!(name(1, false), "G major");
        assert_eq!(name(-1, false), "F major");
        assert_eq!(name(0, true), "A minor");
        assert_eq!(name(1, true), "E minor");
        assert_eq!(name(-1, true), "D minor");
        assert_eq!(name(-8, true), "D♭ minor");
        assert_eq!(name(8, true), "E# minor");
    }

    #[test]
    fn halves_round_up_below_zero_too() {
        assert_eq!(round_half_up(2.5), 3.0);
        assert_eq!(round_half_up(-2.5), -2.0);
        assert_eq!(round_half_up(-2.6), -3.0);
        assert_eq!(round_half_up(-0.4), 0.0);
        assert_eq!(round_half_up(1.4), 1.0);
    }

    #[test]
    fn a_pitch_without_accidental_is_spelled_with_sharps() {
        let c_sharp = PitchClass::new(1, None);
        assert_eq!(c_sharp.note, "C#");
        assert_eq!((c_sharp.just, c_sharp.accidental, c_sharp.value), (0, 1, 1));

        let e = PitchClass::new(4, None);
        assert_eq!(e.note, "E");
        assert_eq!((e.just, e.accidental, e.value), (4, 0, 4));
    }

    #[test]
    fn a_pitch_wraps_around_the_octave() {
        assert_eq!(PitchClass::new(13, None).note, "C#");
        assert_eq!(PitchClass::new(-1, None).note, "B");
    }

    #[test]
    fn an_explicit_flat_spells_the_pitch_flat() {
        // B flat: B lowered by one
        let b_flat = PitchClass::new(11, Some(-1));
        assert_eq!((b_flat.just, b_flat.accidental, b_flat.value), (11, -1, 10));
        assert_eq!(b_flat.note, "Bb");
    }

    #[test]
    fn slide_flags_pick_the_slide_kind() {
        assert_eq!(SlideType::from_flags(0x01), SlideType::ShiftSlideTo);
        assert_eq!(SlideType::from_flags(0x02), SlideType::LegatoSlideTo);
        assert_eq!(SlideType::from_flags(0x04), SlideType::OutDownwards);
        assert_eq!(SlideType::from_flags(0x08), SlideType::OutUpWards);
        assert_eq!(SlideType::from_flags(0x10), SlideType::IntoFromBelow);
        assert_eq!(SlideType::from_flags(0x20), SlideType::IntoFromAbove);
        // the lowest bit set wins
        assert_eq!(SlideType::from_flags(0x22), SlideType::LegatoSlideTo);
    }

    #[test]
    fn a_flagged_slide_without_a_known_kind_still_slides() {
        assert_eq!(SlideType::from_flags(0), SlideType::ShiftSlideTo);
        assert_eq!(SlideType::from_flags(0x40), SlideType::ShiftSlideTo);
        assert_eq!(SlideType::from_ordinal(0), SlideType::ShiftSlideTo);
        assert_eq!(SlideType::from_ordinal(9), SlideType::ShiftSlideTo);
    }

    #[test]
    fn gp4_slide_ordinals_pick_the_slide_kind() {
        assert_eq!(SlideType::from_ordinal(-2), SlideType::IntoFromAbove);
        assert_eq!(SlideType::from_ordinal(-1), SlideType::IntoFromBelow);
        assert_eq!(SlideType::from_ordinal(1), SlideType::ShiftSlideTo);
        assert_eq!(SlideType::from_ordinal(2), SlideType::LegatoSlideTo);
        assert_eq!(SlideType::from_ordinal(3), SlideType::OutDownwards);
        assert_eq!(SlideType::from_ordinal(4), SlideType::OutUpWards);
    }
}
