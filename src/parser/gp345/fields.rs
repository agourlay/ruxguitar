//! Binary duration, color and measure header readers.
use super::primitive_parser::{parse_i8, parse_int, parse_int_byte_sized_string, parse_u8, skip};
use crate::parser::model::*;
use nom::{
    IResult, Parser,
    combinator::{cond, map},
    sequence::preceded,
};

/// Read beat duration.
/// Duration is composed of byte signifying duration and an integer that maps to `Tuplet`. The byte maps to following values:
///
/// * *-2*: whole note
/// * *-1*: half note
/// * *0*: quarter note
/// * *1*: eighth note
/// * *2*: sixteenth note
/// * *3*: thirty-second note
///
/// If flag at *0x20* is true, the tuplet is read
pub fn parse_duration(flags: u8) -> impl FnMut(&[u8]) -> IResult<&[u8], Duration> {
    move |i: &[u8]| {
        log::debug!("Parsing duration");
        let mut i = i;
        let mut d = Duration::default();
        let (inner, value) = parse_i8(i)?;
        i = inner;
        // clamp the exponent so corrupt values can neither overflow nor
        // produce a zero duration value
        let exponent = (i32::from(value) + 4).clamp(2, 16) as u32;
        d.value = (2_u32.pow(exponent) / 4) as u16;
        log::debug!("Duration value: {}", d.value);
        d.dotted = flags & 0x01 != 0;

        if (flags & 0x20) != 0 {
            let (inner, i_tuplet) = parse_int(i)?;
            i = inner;

            match i_tuplet {
                3 => {
                    d.tuplet_enters = i_tuplet as u8;
                    d.tuplet_times = 2;
                }
                5..=7 => {
                    d.tuplet_enters = i_tuplet as u8;
                    d.tuplet_times = 4;
                }
                9..=13 => {
                    d.tuplet_enters = i_tuplet as u8;
                    d.tuplet_times = 8;
                }
                x => log::debug!("Unknown tuplet: {x}"),
            }
        }

        Ok((i, d))
    }
}

pub fn parse_color(i: &[u8]) -> IResult<&[u8], i32> {
    log::debug!("Parsing RGB color");
    map(
        (parse_u8, parse_u8, parse_u8, parse_u8),
        |(r, g, b, _alpha)| (i32::from(r) << 16) | (i32::from(g) << 8) | i32::from(b),
    )
    .parse(i)
}

pub fn parse_marker(i: &[u8]) -> IResult<&[u8], Marker> {
    log::debug!("Parsing marker");
    map(
        (parse_int_byte_sized_string, parse_color),
        |(title, color)| Marker { title, color },
    )
    .parse(i)
}

pub fn parse_triplet_feel(i: &[u8]) -> IResult<&[u8], TripletFeel> {
    log::debug!("Parsing triplet feel");
    map(parse_i8, |triplet_feel| match triplet_feel {
        1 => TripletFeel::Eighth,
        2 => TripletFeel::Sixteenth,
        // like TuxGuitar, unknown values fall back to no triplet feel
        _ => TripletFeel::None,
    })
    .parse(i)
}

/// Parse measure header.
/// the time and key signatures are propagated to the next measure
pub fn parse_measure_header(
    previous_time_signature: TimeSignature,
    previous_key_signature: KeySignature,
    song_tempo: u32,
    song_version: GpVersion,
) -> impl FnMut(&[u8]) -> IResult<&[u8], MeasureHeader> {
    move |i: &[u8]| {
        log::debug!("Parsing measure header");
        let (mut i, flags) = parse_u8(i)?;
        log::debug!("Flags: {flags:08b}");
        let mut mh = MeasureHeader::default();
        mh.tempo.value = song_tempo; // value updated later when parsing beats
        mh.repeat_open = (flags & 0x04) != 0;
        // propagate key signature, overridden by a 0x40 tonality change below
        mh.key_signature = previous_key_signature;
        let (rest, numerator) = cond(flags & 0x01 != 0, parse_u8).parse(i)?;
        let (rest, denominator) = cond(flags & 0x02 != 0, parse_u8).parse(rest)?;
        i = rest;
        mh.time_signature = TimeSignature::new(
            numerator.unwrap_or(previous_time_signature.numerator),
            denominator.unwrap_or(previous_time_signature.denominator.value as u8),
        )
        .ok_or_else(|| {
            nom::Err::Failure(nom::error::Error::new(i, nom::error::ErrorKind::Verify))
        })?;

        if song_version >= GpVersion::GP5 {
            i = parse_gp5_measure_fields(i, flags, &mut mh)?.0;
        } else {
            i = parse_gp4_measure_fields(i, flags, &mut mh)?.0;
        }

        log::debug!("{mh:?}");

        Ok((i, mh))
    }
}

/// The rest of a GP5 measure header, after its time signature.
fn parse_gp5_measure_fields<'a>(
    mut i: &'a [u8],
    flags: u8,
    mh: &mut MeasureHeader,
) -> IResult<&'a [u8], ()> {
    // End of repeat, stored as the number of plays
    if (flags & 0x08) != 0 {
        log::debug!("Parsing repeat close");
        let (inner, repeat_close) = parse_i8(i)?;
        i = inner;
        mh.repeat_close = repeat_close.saturating_sub(1);
    }

    i = parse_marker_and_key(i, flags, mh)?.0;

    // a time signature change is followed by its beaming
    if (flags & 0x01) != 0 || (flags & 0x02) != 0 {
        i = skip(i, 4);
    }

    // Number of alternate ending, or a blank byte in its place
    if (flags & 0x10) != 0 {
        log::debug!("Parsing repeat alternative");
        let (inner, alternative) = parse_u8(i)?;
        i = inner;
        mh.repeat_alternative = alternative;
    } else {
        i = skip(i, 1);
    }

    let (i, triplet_feel) = parse_triplet_feel(i)?;
    mh.triplet_feel = triplet_feel;
    Ok((i, ()))
}

/// The rest of a GP3 or GP4 measure header, after its time signature.
fn parse_gp4_measure_fields<'a>(
    mut i: &'a [u8],
    flags: u8,
    mh: &mut MeasureHeader,
) -> IResult<&'a [u8], ()> {
    // End of repeat, stored as the number of repeats
    if (flags & 0x08) != 0 {
        log::debug!("Parsing repeat close");
        let (inner, repeat_close) = parse_i8(i)?;
        i = inner;
        mh.repeat_close = repeat_close;
    }

    // Number of alternate ending
    if (flags & 0x10) != 0 {
        log::debug!("Parsing repeat alternative");
        let (inner, alternative) = parse_u8(i)?;
        i = inner;
        mh.repeat_alternative = alternative;
    }

    i = parse_marker_and_key(i, flags, mh)?.0;
    Ok((i, ()))
}

fn parse_marker_and_key<'a>(
    mut i: &'a [u8],
    flags: u8,
    mh: &mut MeasureHeader,
) -> IResult<&'a [u8], ()> {
    // Presence of a marker
    if (flags & 0x20) != 0 {
        let (inner, marker) = parse_marker(i)?;
        i = inner;
        mh.marker = Some(marker);
    }

    // Tonality of the measure
    if (flags & 0x40) != 0 {
        let (inner, key_signature) = parse_tonality(i)?;
        i = inner;
        mh.key_signature = key_signature;
    }

    Ok((i, ()))
}

/// A tonality change: the key, then whether it is minor.
fn parse_tonality(i: &[u8]) -> IResult<&[u8], KeySignature> {
    log::debug!("Parsing key signature");
    map((parse_i8, parse_i8), |(key, is_minor)| {
        KeySignature::new(key, is_minor != 0)
    })
    .parse(i)
}

/// Convert a GP3/GP4 alternate-ending number into an ending bitmask.
///
/// GP3/GP4 store the volta as a count ("covers endings up to N") while GP5
/// stores a bitmask. Port of TuxGuitar's `parseRepeatAlternative`: set the
/// bits below the count not in `existing_alternatives` (the endings already
/// used by earlier brackets in the same repeat section).
pub(crate) fn convert_repeat_alternative(existing_alternatives: u8, value: u8) -> u8 {
    let mut repeat_alternative = 0_u8;
    for ending in 0..8_u8 {
        if value > ending && existing_alternatives & (1 << ending) == 0 {
            repeat_alternative |= 1 << ending;
        }
    }
    repeat_alternative
}

pub fn parse_measure_headers(
    measure_count: i32,
    song_tempo: u32,
    version: GpVersion,
    song_key: i8,
) -> impl FnMut(&[u8]) -> IResult<&[u8], Vec<MeasureHeader>> {
    move |i: &[u8]| {
        log::debug!("Parsing {measure_count} measure headers");
        // GP3/GP4 store the alternate ending as a count to convert into a bitmask
        let needs_alternative_conversion = version <= GpVersion::GP4_06;
        // endings already used since the last repeat_open
        let mut existing_alternatives = 0_u8;
        let mut convert_alternative = |header: &mut MeasureHeader| {
            if !needs_alternative_conversion {
                return;
            }
            // a measure's own repeat_open does not affect its own conversion
            header.repeat_alternative =
                convert_repeat_alternative(existing_alternatives, header.repeat_alternative);
            if header.repeat_open {
                existing_alternatives = 0;
            }
            existing_alternatives |= header.repeat_alternative;
        };
        // the first measure inherits the song-level key signature
        let song_key_signature = KeySignature::new(song_key, false);
        // parse first header to account for the byte in between each header in GP5
        let (mut i, mut first_header) = parse_measure_header(
            TimeSignature::default(),
            song_key_signature,
            song_tempo,
            version,
        )(i)?;
        convert_alternative(&mut first_header);
        let mut previous_time_signature = first_header.time_signature.clone();
        let mut previous_key_signature = first_header.key_signature;
        let mut headers = vec![first_header];
        for _ in 1..measure_count {
            let (rest, mut header) = preceded(
                cond(version >= GpVersion::GP5, parse_u8),
                parse_measure_header(
                    previous_time_signature,
                    previous_key_signature,
                    song_tempo,
                    version,
                ),
            )
            .parse(i)?;
            convert_alternative(&mut header);
            // propagate time and key signatures
            previous_time_signature = header.time_signature.clone();
            previous_key_signature = header.key_signature;
            i = rest;
            headers.push(header);
        }
        debug_assert_eq!(headers.len(), measure_count as usize);
        Ok((i, headers))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn header(version: GpVersion, bytes: &[u8]) -> MeasureHeader {
        let previous_key = KeySignature::new(0, false);
        let (rest, header) =
            parse_measure_header(TimeSignature::default(), previous_key, 120, version)(bytes)
                .unwrap();
        assert!(rest.is_empty(), "{} bytes left", rest.len());
        header
    }

    #[test]
    fn invalid_time_signatures_are_rejected() {
        for bytes in [[3, 0, 4], [3, 4, 0], [3, 4, 3]] {
            let result = parse_measure_header(
                TimeSignature::default(),
                KeySignature::new(0, false),
                120,
                GpVersion::GP4,
            )(&bytes);
            assert!(result.is_err());
        }
    }

    #[test]
    fn a_gp5_measure_header_reads_its_signature_repeat_and_key() {
        // time signature, repeat close and tonality, then the beaming of the
        // new signature, a blank alternative byte and the triplet feel
        let flags = 0x01 | 0x02 | 0x08 | 0x40;
        let mh = header(GpVersion::GP5, &[flags, 3, 4, 3, 2, 1, 0, 0, 0, 0, 0, 0]);
        assert_eq!(mh.time_signature.numerator, 3);
        assert_eq!(mh.time_signature.denominator.value, 4);
        // GP5 stores the number of plays
        assert_eq!(mh.repeat_close, 2);
        assert_eq!(mh.key_signature, KeySignature::new(2, true));
        assert_eq!(mh.tempo.value, 120);
    }

    #[test]
    fn a_gp4_measure_header_reads_its_repeat_and_ending() {
        let mh = header(GpVersion::GP4, &[0x04 | 0x08 | 0x10, 2, 1]);
        assert!(mh.repeat_open);
        assert_eq!(mh.repeat_close, 2);
        assert_eq!(mh.repeat_alternative, 1);
        // nothing changed: the signature carries over
        assert_eq!(mh.time_signature, TimeSignature::default());
    }

    #[test]
    fn test_convert_repeat_alternative() {
        // successive voltas 1, 2, 3 become bits 0, 1, 2
        assert_eq!(convert_repeat_alternative(0b000, 1), 0b001);
        assert_eq!(convert_repeat_alternative(0b001, 2), 0b010);
        assert_eq!(convert_repeat_alternative(0b011, 3), 0b100);
    }

    #[test]
    fn test_convert_repeat_alternative_combined_volta() {
        // a combined "1.2." first volta is stored as 2 and covers both endings
        assert_eq!(convert_repeat_alternative(0b000, 2), 0b011);
    }

    #[test]
    fn test_convert_repeat_alternative_count_beyond_eight() {
        // counts above 8 endings saturate at the 8-bit mask
        assert_eq!(convert_repeat_alternative(0b000, 255), 0b1111_1111);
        assert_eq!(convert_repeat_alternative(0b1111_1111, 255), 0);
    }
}
