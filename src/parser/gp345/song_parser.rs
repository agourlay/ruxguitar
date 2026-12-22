use crate::RuxError;
use crate::parser::gp345::music_parser::MusicParser;
use crate::parser::gp345::primitive_parser::{
    parse_bool, parse_byte_size_string, parse_i8, parse_int, parse_int_byte_sized_string,
    parse_int_sized_string, parse_short, parse_u8,
};
use nom::IResult;
use nom::Parser;
use nom::bytes::complete::take;
use nom::combinator::{cond, flat_map, map};
use nom::multi::count;

// GP4 docs at <https://dguitar.sourceforge.net/GP4format.html>
// GP5 docs thanks to Tuxguitar and <https://github.com/slundi/guitarpro> for the help

use crate::parser::model::*;

pub fn parse_midi_channels(i: &[u8]) -> IResult<&[u8], Vec<MidiChannel>> {
    log::debug!("Parsing midi channels");
    let mut channels = Vec::with_capacity(64);
    let mut i = i;
    for channel_index in 0..64 {
        let (inner, channel) = parse_midi_channel(channel_index)(i)?;
        i = inner;
        channels.push(channel);
    }
    Ok((i, channels))
}

/// Scale a channel byte (0-16) to a MIDI value (0-127), as TuxGuitar's
/// `toChannelShort`: 16 gives 127, 8 gives 63 and 0 gives 0.
fn to_channel_short(value: i8) -> i8 {
    (i32::from(value) * 8 - 1).clamp(0, 127) as i8
}

pub fn parse_midi_channel(channel_id: i32) -> impl FnMut(&[u8]) -> IResult<&[u8], MidiChannel> {
    move |i: &[u8]| {
        map(
            (
                parse_int, parse_i8, parse_i8, parse_i8, parse_i8, parse_i8, parse_i8, parse_u8,
                parse_u8,
            ),
            |(
                mut instrument,
                volume,
                balance,
                chorus,
                reverb,
                phaser,
                tremolo,
                _blank,
                _blank2,
            )| {
                let bank = if channel_id == 9 {
                    DEFAULT_PERCUSSION_BANK
                } else {
                    DEFAULT_BANK
                };
                if instrument < 0 {
                    instrument = 0;
                }
                MidiChannel {
                    channel_id: channel_id as u8,
                    effect_channel_id: 0, // filled at the track level
                    instrument,
                    volume: to_channel_short(volume),
                    balance: to_channel_short(balance),
                    chorus: to_channel_short(chorus),
                    reverb: to_channel_short(reverb),
                    phaser: to_channel_short(phaser),
                    tremolo: to_channel_short(tremolo),
                    bank,
                }
            },
        )
        .parse(i)
    }
}

pub fn parse_page_setup(i: &[u8]) -> IResult<&[u8], PageSetup> {
    log::debug!("Parsing page setup");
    map(
        (
            parse_point,
            parse_padding,
            parse_int,
            parse_short,
            parse_int_byte_sized_string,
            parse_int_byte_sized_string,
            parse_int_byte_sized_string,
            parse_int_byte_sized_string,
            parse_int_byte_sized_string,
            parse_int_byte_sized_string,
            parse_int_byte_sized_string,
            parse_int_byte_sized_string,
            parse_int_byte_sized_string,
            parse_int_byte_sized_string,
        ),
        |(
            page_size,
            page_margin,
            score_size_proportion,
            header_and_footer,
            title,
            subtitle,
            artist,
            album,
            words,
            music,
            word_and_music,
            copyright_1,
            copyright_2,
            page_number,
        )| PageSetup {
            page_size,
            page_margin,
            score_size_proportion: score_size_proportion as f32 / 100.0,
            header_and_footer,
            title,
            subtitle,
            artist,
            album,
            words,
            music,
            word_and_music,
            copyright: format!("{copyright_1}\n{copyright_2}"),
            page_number,
        },
    )
    .parse(i)
}

pub fn parse_point(i: &[u8]) -> IResult<&[u8], Point> {
    log::debug!("Parsing point");
    map((parse_int, parse_int), |(x, y)| Point { x, y }).parse(i)
}

pub fn parse_padding(i: &[u8]) -> IResult<&[u8], Padding> {
    log::debug!("Parsing padding");
    map(
        (parse_int, parse_int, parse_int, parse_int),
        |(right, top, left, bottom)| Padding {
            right,
            top,
            left,
            bottom,
        },
    )
    .parse(i)
}

pub fn parse_lyrics(i: &[u8]) -> IResult<&[u8], Lyrics> {
    log::debug!("Parsing lyrics");
    map(
        (parse_int, count((parse_int, parse_int_sized_string), 5)),
        |(track_choice, lines)| Lyrics {
            track_choice,
            lines,
        },
    )
    .parse(i)
}

/// Parse the version string from the file header.
///
/// 30 character string (not counting the byte announcing the real length of the string)
///
/// <https://dguitar.sourceforge.net/GP4format.html#VERSIONS>
pub fn parse_gp_version(i: &[u8]) -> IResult<&[u8], GpVersion> {
    log::debug!("Parsing GP version");
    let (rest, version_string) = parse_byte_size_string(30)(i)?;
    let version = match version_string.as_str() {
        "FICHIER GUITAR PRO v3.00" => GpVersion::GP3,
        "FICHIER GUITAR PRO v4.00" => GpVersion::GP4,
        // "L4.06" is written by a common GP4 clone
        "FICHIER GUITAR PRO v4.06" | "FICHIER GUITAR PRO L4.06" => GpVersion::GP4_06,
        "FICHIER GUITAR PRO v5.00" => GpVersion::GP5,
        "FICHIER GUITAR PRO v5.10" => GpVersion::GP5_10,
        _ => {
            log::warn!("Unsupported GP version: {version_string}");
            return Err(nom::Err::Error(nom::error::Error::new(
                i,
                nom::error::ErrorKind::Tag,
            )));
        }
    };
    Ok((rest, version))
}

fn parse_notices(i: &[u8]) -> IResult<&[u8], Vec<String>> {
    flat_map(parse_int, |notice_count| {
        log::debug!("Notice count: {notice_count}");
        count(parse_int_byte_sized_string, notice_count as usize)
    })
    .parse(i)
}

/// Par information about the piece of music.
/// <https://dguitar.sourceforge.net/GP4format.html#Information_About_the_Piece>
fn parse_info(version: GpVersion) -> impl FnMut(&[u8]) -> IResult<&[u8], SongInfo> {
    move |i: &[u8]| {
        log::debug!("Parsing song info");
        map(
            (
                parse_int_byte_sized_string,
                parse_int_byte_sized_string,
                parse_int_byte_sized_string,
                parse_int_byte_sized_string,
                parse_int_byte_sized_string,
                cond(version >= GpVersion::GP5, parse_int_byte_sized_string),
                parse_int_byte_sized_string,
                parse_int_byte_sized_string,
                parse_int_byte_sized_string,
                parse_notices,
            ),
            |(
                name,
                subtitle,
                artist,
                album,
                author,
                words,
                copyright,
                writer,
                instructions,
                notices,
            )| {
                SongInfo {
                    name,
                    subtitle,
                    artist,
                    album,
                    author,
                    words,
                    copyright,
                    writer,
                    instructions,
                    notices,
                }
            },
        )
        .parse(i)
    }
}

/// Parse a GP3/GP4/GP5 flat-binary file. Container formats (GP6 `.gpx`, GP7
/// `.gp`) are dispatched separately; see [`crate::parser::parse_gp_data`].
pub fn parse_gp345_data(file_data: &[u8]) -> Result<Song, RuxError> {
    let (rest, base_song) = flat_map(parse_gp_version, |version| {
        map(
            (
                parse_info(version),                                          // Song info
                cond(version < GpVersion::GP5, parse_bool),                   // Triplet feel
                cond(version >= GpVersion::GP4, parse_lyrics),                // Lyrics
                cond(version >= GpVersion::GP5_10, take(19usize)), // Skip RSE master effect
                cond(version >= GpVersion::GP5, parse_page_setup), // Page setup
                cond(version >= GpVersion::GP5, parse_int_byte_sized_string), // Tempo name
                parse_int,                                         // Tempo value
                cond(version > GpVersion::GP5, parse_bool),        // Tempo hide
                parse_i8,                                          // Key signature
                take(3usize),                                      // unknown
                cond(version > GpVersion::GP3, parse_i8),          // Octave
                parse_midi_channels,                               // Midi channels
            ),
            move |(
                song_info,
                triplet_feel,
                lyrics,
                _master_effect,
                page_setup,
                tempo_name,
                tempo,
                hide_tempo,
                key_signature,
                _unknown,
                octave,
                midi_channels,
            )| {
                // init base song
                let tempo = Tempo::new(tempo as u32, tempo_name);
                Song {
                    version,
                    song_info,
                    triplet_feel,
                    lyrics,
                    page_setup,
                    tempo,
                    hide_tempo,
                    key_signature,
                    octave,
                    midi_channels,
                    measure_headers: vec![],
                    tracks: vec![],
                }
            },
        )
    })
    .parse(file_data)
    .map_err(|_err| {
        log::error!("Failed to parse GP data");
        RuxError::ParsingError("Failed to parse GP data".to_string())
    })?;

    // make parser and parse music data
    let mut parser = MusicParser::new(base_song);
    let (_rest, ()) = parser.parse_music_data(rest).map_err(|e| {
        // the error holds all the data left to parse: log only its size
        let e = e.map(|e| format!("{:?} with {} bytes left", e.code, e.input.len()));
        log::error!("Failed to parse music data: {e:?}");
        RuxError::ParsingError("Failed to parse music data".to_string())
    })?;
    let mut song = parser.take_song();

    // For GP4 and earlier, triplet feel is defined at the song level.
    // Propagate it to all measure headers so the MIDI builder can apply it.
    if song.version < GpVersion::GP5
        && let Some(true) = song.triplet_feel
    {
        for header in &mut song.measure_headers {
            header.triplet_feel = TripletFeel::Eighth;
        }
    }

    Ok(song)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_gp_ordering() {
        assert!(GpVersion::GP4 < GpVersion::GP5);
        assert!(GpVersion::GP5 >= GpVersion::GP5);
        assert!(GpVersion::GP3 < GpVersion::GP4);
        assert!(GpVersion::GP3 < GpVersion::GP5);
    }

    #[test]
    fn channel_bytes_scale_to_midi_values() {
        assert_eq!(to_channel_short(0), 0); // silent / hard left
        assert_eq!(to_channel_short(8), 63); // half / center
        assert_eq!(to_channel_short(16), 127); // full / hard right
        // out-of-range values are clamped
        assert_eq!(to_channel_short(-1), 0);
        assert_eq!(to_channel_short(127), 127);
    }
}
