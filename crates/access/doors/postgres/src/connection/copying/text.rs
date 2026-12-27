//! Rows as lines of values between delimiters, each with a `\` before what
//! would be read otherwise.

use leaph_sql::CopyMarks;

use super::Row;
use crate::refusal::{Refusal, State};

/// The bytes that are written as a `\` and a letter.
const LETTERS: [(u8, u8); 6] = [
    (0x08, b'b'),
    (0x0C, b'f'),
    (b'\n', b'n'),
    (b'\r', b'r'),
    (b'\t', b't'),
    (0x0B, b'v'),
];

/// The row that `line` is.
///
/// # Errors
///
/// When what ends all rows is within it.
pub(super) fn read(line: &[u8], marks: &CopyMarks) -> Result<Row, Refusal> {
    let mut row = Row::new();
    let mut rest = Some(line);
    while let Some(left) = rest {
        let field = split(left, marks.delimiter);
        rest = field.rest;
        // It is NULL as it is written, not as what that means.
        row.push(if field.written == marks.null.as_bytes() {
            None
        } else {
            Some(meant(field.written)?)
        });
    }
    Ok(row)
}

/// One value of a line, as it is written.
struct Field<'a> {
    written: &'a [u8],
    /// What comes after the delimiter that ends it, if one does.
    rest: Option<&'a [u8]>,
}

/// The value at the start of `line`, which the `delimiter` ends.
fn split(line: &[u8], delimiter: u8) -> Field<'_> {
    let mut is_escaped = false;
    let end = line.iter().position(|&byte| {
        let is_end = !is_escaped && byte == delimiter;
        is_escaped = !is_escaped && byte == b'\\';
        is_end
    });
    let parts = end.and_then(|end| line.split_at_checked(end));
    let (written, rest) = parts.map_or((line, None), |(written, rest)| (written, rest.get(1..)));
    Field { written, rest }
}

/// What `written` means.
fn meant(written: &[u8]) -> Result<Vec<u8>, Refusal> {
    let mut meant = Vec::with_capacity(written.len());
    let mut rest = written;
    while let Some((&byte, after)) = rest.split_first() {
        rest = after;
        if byte != b'\\' {
            meant.push(byte);
            continue;
        }
        let Some((&letter, then)) = rest.split_first() else {
            break;
        };
        let known = LETTERS.iter().find(|(_, one)| *one == letter);
        rest = match letter {
            b'0'..=b'7' => number(rest, (8, 3), &mut meant),
            b'x' if then.first().is_some_and(u8::is_ascii_hexdigit) => {
                number(then, (16, 2), &mut meant)
            }
            b'.' => {
                let said = "end-of-copy marker is not alone on its line";
                return Err(Refusal::new(State::Miscopied, said));
            }
            letter => {
                meant.push(known.map_or(letter, |(meaning, _)| *meaning));
                then
            }
        };
    }
    Ok(meant)
}

/// Appends the byte that at most `most` digits of `base` at the start of
/// `written` are, and returns what comes after them.
fn number<'a>(written: &'a [u8], (base, most): (u32, usize), out: &mut Vec<u8>) -> &'a [u8] {
    let digit = |byte: &u8| char::from(*byte).to_digit(base);
    let digits: Vec<_> = written.iter().take(most).map_while(digit).collect();
    let number = digits.iter().fold(0_u32, |number, next| {
        number.wrapping_mul(base).wrapping_add(*next)
    });
    // One of more than eight bits loses the highest.
    out.push(number.to_le_bytes()[0]);
    written.get(digits.len()..).unwrap_or_default()
}

/// Appends `value`, or that it is NULL.
pub(super) fn write(value: Option<&[u8]>, marks: &CopyMarks, out: &mut Vec<u8>) {
    let Some(value) = value else {
        out.extend_from_slice(marks.null.as_bytes());
        return;
    };
    for &byte in value {
        let letter = LETTERS.iter().find(|(one, _)| *one == byte);
        if let Some((_, letter)) = letter {
            out.extend_from_slice(&[b'\\', *letter]);
        } else if byte == b'\\' || byte == marks.delimiter {
            out.extend_from_slice(&[b'\\', byte]);
        } else {
            out.push(byte);
        }
    }
}
