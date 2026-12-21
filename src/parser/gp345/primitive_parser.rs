use encoding_rs::{WINDOWS_1251, WINDOWS_1252};
use nom::combinator::{flat_map, map};
use nom::{IResult, Parser, bytes, number};

pub fn parse_i8(i: &[u8]) -> IResult<&[u8], i8> {
    number::complete::le_i8(i)
}

pub fn parse_u8(i: &[u8]) -> IResult<&[u8], u8> {
    number::complete::le_u8(i)
}

pub fn parse_int(i: &[u8]) -> IResult<&[u8], i32> {
    number::complete::le_i32(i)
}

pub fn parse_bool(i: &[u8]) -> IResult<&[u8], bool> {
    map(number::complete::le_u8, |b| b == 1).parse(i)
}

pub fn parse_short(i: &[u8]) -> IResult<&[u8], i16> {
    number::complete::le_i16(i)
}

/// Skip `n` bytes, stopping at the end of input.
///
/// Lenient on truncated input: skipping past the end yields an empty input
/// instead of a panic, so the next actual read reports a proper parse error.
pub fn skip(i: &[u8], n: usize) -> &[u8] {
    log::debug!("skip: {n}");
    i.get(n..).unwrap_or(&[])
}

/// Decode a file's text: UTF-8 as TuxGuitar reads it, otherwise the ANSI code
/// page of the machine that saved the file, which the file does not record:
/// Windows-1251 when the bytes read as Cyrillic, else Windows-1252, the
/// encoding of Guitar Pro itself.
pub fn make_string(i: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(i) {
        return text.to_string();
    }
    let cyrillic = WINDOWS_1251.decode_without_bom_handling(i).0;
    if reads_as_cyrillic(&cyrillic) {
        cyrillic.into_owned()
    } else {
        WINDOWS_1252.decode_without_bom_handling(i).0.into_owned()
    }
}

/// Whether text decoded as Windows-1251 is Cyrillic rather than the accented
/// Latin of Windows-1252.
///
/// Both code pages keep ASCII and put their letters in the high bytes, but a
/// Cyrillic word is made of high bytes only, while Latin accents sit among
/// ASCII letters. Each pair of neighbouring letters with a non-ASCII one votes:
/// for Cyrillic when both are non-ASCII, for Latin when one is ASCII. A tie,
/// such as a lone non-ASCII letter, stays Windows-1252.
fn reads_as_cyrillic(text: &str) -> bool {
    let votes: i32 = text
        .chars()
        .zip(text.chars().skip(1))
        .filter(|(a, b)| a.is_alphabetic() && b.is_alphabetic())
        .map(|(a, b)| match (a.is_ascii(), b.is_ascii()) {
            (true, true) => 0,
            (false, false) => 1,
            _ => -1,
        })
        .sum();
    votes > 0
}

/// Parse string of length `len`; a negative length reads nothing.
fn parse_string(len: i32) -> impl FnMut(&[u8]) -> IResult<&[u8], String> {
    let len = usize::try_from(len).unwrap_or(0);
    parse_string_field(len, len)
}

/// Parse string field of length `string_len` with total size to consume `field_size`
fn parse_string_field(
    field_size: usize,
    string_len: usize,
) -> impl FnMut(&[u8]) -> IResult<&[u8], String> {
    move |i: &[u8]| {
        log::debug!("Parsing string field: field_size={field_size}, string_len={string_len}");

        // Read exactly the field size
        let (rest, field) = bytes::complete::take(field_size)(i)?;

        log::debug!("Raw field raw={field:02X?}");

        // Decode only the meaningful string bytes
        let string = make_string(&field[..std::cmp::min(string_len, field_size)]);

        Ok((rest, string))
    }
}

/// Size of string encoded as Int.
/// [i32 string_len][size bytes field]
pub fn parse_int_sized_string(i: &[u8]) -> IResult<&[u8], String> {
    flat_map(parse_int, parse_string).parse(i)
}

/// Size of Strings provided
/// `size`:   real string length
/// `length`: optional provided length (in case of blank chars after the string)
pub fn parse_byte_size_string(size: usize) -> impl FnMut(&[u8]) -> IResult<&[u8], String> {
    move |i: &[u8]| {
        let (i, length) = parse_u8(i)?;
        log::debug!("Parsing byte sized string of length {length} for String size {size}");
        parse_string_field(size, length as usize)(i)
    }
}

/// String whose field size is encoded as an Int (plus one), followed by its
/// length as a byte: [i32 field_size + 1][u8 string_len][field_size bytes].
///
/// Like TuxGuitar's `readStringByteSizeOfInteger`, when the Int gives no field
/// size (0 or 1) the field is as long as the string.
pub fn parse_int_byte_sized_string(i: &[u8]) -> IResult<&[u8], String> {
    flat_map(parse_int, |len| {
        flat_map(parse_u8, move |str_len| {
            log::debug!("Parsing int byte sized string int_len={len} u8_len={str_len}");
            let field_size = usize::try_from(len.saturating_sub(1))
                .ok()
                .filter(|&size| size > 0)
                .unwrap_or(usize::from(str_len));
            parse_string_field(field_size, usize::from(str_len))
        })
    })
    .parse(i)
}

#[cfg(test)]
mod tests {
    use crate::parser::gp345::primitive_parser::{
        make_string, parse_byte_size_string, parse_int_byte_sized_string, parse_int_sized_string,
        skip,
    };
    use encoding_rs::{WINDOWS_1251, WINDOWS_1252};

    #[test]
    fn text_is_utf8_or_else_windows_1252() {
        assert_eq!(make_string("Für Élise".as_bytes()), "Für Élise");
        // the same title as Guitar Pro writes it
        assert_eq!(make_string(b"F\xFCr \xC9lise"), "Für Élise");
        assert_eq!(make_string(b"plain"), "plain");
    }

    #[test]
    fn cyrillic_text_is_windows_1251() {
        for text in [
            "Ария",
            "Кино - Группа крови",
            "Соло (Guitar)",
            "Ты",
            "Ёлка",
            "Їжак",
        ] {
            let bytes = WINDOWS_1251.encode(text).0;
            assert_eq!(make_string(&bytes), text);
        }
        // UTF-8 Cyrillic stays UTF-8
        assert_eq!(make_string("Ария".as_bytes()), "Ария");
    }

    #[test]
    fn accented_latin_text_stays_windows_1252() {
        for text in [
            "Été",
            "Ça",
            "créée",
            "Größe",
            "ação",
            "Mötley Crüe",
            "Señor Ñandú",
            "ÉTÉ",
            "ß",
        ] {
            let bytes = WINDOWS_1252.encode(text).0;
            assert_eq!(make_string(&bytes), text);
        }
    }

    /// An int byte sized string: the Int, the length byte, then the field.
    fn int_byte_sized(int: i32, str_len: u8, field: &[u8]) -> Vec<u8> {
        let mut data = int.to_le_bytes().to_vec();
        data.push(str_len);
        data.extend_from_slice(field);
        data
    }

    #[test]
    fn an_int_byte_sized_string_reads_its_whole_field() {
        // a field of 4 bytes holding a 3 char string, then the next value
        let data = int_byte_sized(5, 3, b"abc\0\x7F");
        let (rest, string) = parse_int_byte_sized_string(&data).unwrap();
        assert_eq!(string, "abc");
        assert_eq!(rest, [0x7F]);
    }

    #[test]
    fn an_int_byte_sized_string_without_field_size_reads_its_length() {
        // like TuxGuitar, an Int of 1 or 0 leaves the size to the length byte
        for int in [1, 0, -3] {
            let data = int_byte_sized(int, 3, b"abc\x7F");
            let (rest, string) = parse_int_byte_sized_string(&data).unwrap();
            assert_eq!(string, "abc", "int {int}");
            assert_eq!(rest, [0x7F], "int {int}");
        }
    }

    #[test]
    fn an_int_byte_sized_string_longer_than_its_field_is_cut() {
        let data = int_byte_sized(3, 5, b"ab\x7F");
        let (rest, string) = parse_int_byte_sized_string(&data).unwrap();
        assert_eq!(string, "ab");
        assert_eq!(rest, [0x7F]);
    }

    #[test]
    fn a_negative_int_sized_string_is_empty() {
        let mut data = (-1_i32).to_le_bytes().to_vec();
        data.push(0x7F);
        let (rest, string) = parse_int_sized_string(&data).unwrap();
        assert_eq!(string, "");
        assert_eq!(rest, [0x7F]);
    }

    #[test]
    fn skip_is_lenient_on_truncated_input() {
        let data = [1_u8, 2, 3];
        assert_eq!(skip(&data, 2), &[3]);
        assert_eq!(skip(&data, 3), &[] as &[u8]); // exact boundary
        assert_eq!(skip(&data, 4), &[] as &[u8]); // truncated input: no panic
        assert_eq!(skip(&[], 4), &[] as &[u8]);
    }

    #[test]
    fn test_read_byte_size_string() {
        let data: Vec<u8> = vec![
            0x18, 0x46, 0x49, 0x43, 0x48, 0x49, 0x45, 0x52, 0x20, 0x47, 0x55, 0x49, 0x54, 0x41,
            0x52, 0x20, 0x50, 0x52, 0x4f, 0x20, 0x76, 0x33, 0x2e, 0x30, 0x30, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00,
        ];
        let (_rest, res) = parse_byte_size_string(30)(&data).unwrap();
        assert_eq!(res, "FICHIER GUITAR PRO v3.00");
    }
}
