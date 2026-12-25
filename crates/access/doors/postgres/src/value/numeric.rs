//! An exact number as `PostgreSQL` has it in binary: digits to the base
//! 10,000, `count i16, weight i16, sign u16, scale i16, digits [u16]`, where
//! the first digit counts `10000^weight`.

use std::fmt::Write as _;

/// The signs, of which the last three are of no number.
const POSITIVE: u16 = 0;
const NEGATIVE: u16 = 0x4000;

/// How many decimal digits one digit to the base 10,000 stands for.
const WIDTH: usize = 4;

/// Appends the number that `spelt` says, in digits with a point or none.
pub(super) fn write(spelt: &str, out: &mut Vec<u8>) -> Option<()> {
    let below = spelt.strip_prefix('-').map(|rest| (NEGATIVE, rest));
    let (sign, spelt) = below.unwrap_or((POSITIVE, spelt));
    let (whole, fraction) = spelt.split_once('.').unwrap_or((spelt, ""));
    let whole = whole.trim_start_matches('0');
    // Zeros that make each side whole groups of digits.
    let before = whole.len().next_multiple_of(WIDTH);
    let after = fraction.len().next_multiple_of(WIDTH);
    let all = format!("{whole:0>before$}{fraction:0<after$}");
    let mut digits = Vec::new();
    for group in all.as_bytes().chunks(WIDTH) {
        digits.push(str::from_utf8(group).ok()?.parse::<u16>().ok()?);
    }
    let mut weight = i16::try_from(before.div_euclid(WIDTH))
        .ok()?
        .checked_sub(1)?;
    let zeros = digits.iter().take_while(|digit| **digit == 0).count();
    drop(digits.drain(..zeros));
    weight = weight.checked_sub(i16::try_from(zeros).ok()?)?;
    let last = digits.iter().rposition(|digit| *digit != 0);
    digits.truncate(last.map_or(0, |last| last.saturating_add(1)));
    if digits.is_empty() {
        weight = 0;
    }
    let sign = if digits.is_empty() { POSITIVE } else { sign };
    out.extend_from_slice(&i16::try_from(digits.len()).ok()?.to_be_bytes());
    out.extend_from_slice(&weight.to_be_bytes());
    out.extend_from_slice(&sign.to_be_bytes());
    out.extend_from_slice(&i16::try_from(fraction.len()).ok()?.to_be_bytes());
    out.extend(digits.iter().flat_map(|digit| digit.to_be_bytes()));
    Some(())
}

/// What the number in `bytes` is, in digits with a point or none.
pub(super) fn read(bytes: &[u8]) -> Option<String> {
    let (head, digits) = bytes.split_first_chunk::<8>()?;
    let [c0, c1, w0, w1, s0, s1, d0, d1] = *head;
    let count = usize::from(u16::from_be_bytes([c0, c1]));
    let weight = i64::from(i16::from_be_bytes([w0, w1]));
    let scale = usize::try_from(i16::from_be_bytes([d0, d1])).ok()?;
    let (digits, rest) = digits.as_chunks::<2>();
    let is_digit = |digit: &[u8; 2]| u16::from_be_bytes(*digit) < 10_000;
    if digits.len() != count || !rest.is_empty() || !digits.iter().all(is_digit) {
        return None;
    }
    let mut spelt = match u16::from_be_bytes([s0, s1]) {
        POSITIVE => String::new(),
        NEGATIVE => String::from("-"),
        _ => return None,
    };
    let digit = |place: i64| {
        let place = usize::try_from(weight.checked_sub(place)?).ok()?;
        digits.get(place).map(|digit| u16::from_be_bytes(*digit))
    };
    let mut whole = String::new();
    for place in (0..=weight).rev() {
        write!(whole, "{:04}", digit(place).unwrap_or(0)).ok()?;
    }
    let whole = whole.trim_start_matches('0');
    spelt.push_str(if whole.is_empty() { "0" } else { whole });
    if scale > 0 {
        let mut fraction = String::new();
        for place in (1..).take(scale.div_ceil(WIDTH)).map(i64::wrapping_neg) {
            write!(fraction, "{:04}", digit(place).unwrap_or(0)).ok()?;
        }
        spelt.push('.');
        spelt.push_str(fraction.get(..scale)?);
    }
    Some(spelt)
}

#[cfg(test)]
mod tests {
    use super::{read, write};

    #[test]
    fn a_number_is_laid_out_as_postgresql_does() {
        // `SELECT numeric_send(…)` of PostgreSQL.
        let cases: [(&str, &[u16]); 6] = [
            ("0", &[0, 0, 0, 0]),
            ("1", &[1, 0, 0, 0, 1]),
            ("-12345.678", &[3, 1, 0x4000, 3, 1, 2345, 6780]),
            ("0.0001", &[1, 0xFFFF, 0, 4, 1]),
            ("10000", &[1, 1, 0, 0, 1]),
            ("1.50", &[2, 0, 0, 2, 1, 5000]),
        ];
        for (spelt, of) in cases {
            let mut bytes = Vec::new();
            write(spelt, &mut bytes).unwrap();
            let digits = bytes
                .chunks(2)
                .map(|two| u16::from_be_bytes([two[0], two[1]]));
            assert!(digits.eq(of.iter().copied()), "{spelt}: {bytes:?}");
            assert_eq!(read(&bytes).as_deref(), Some(spelt), "{spelt}");
        }
    }

    #[test]
    fn what_is_no_number_is_not_read() {
        let nan = [0, 0, 0, 0, 0xC0, 0, 0, 0];
        assert_eq!(read(&nan), None);
        assert_eq!(read(&[0; 7]), None);
        assert_eq!(read(&[0, 1, 0, 0, 0, 0, 0, 0]), None, "a digit is missing");
        assert_eq!(read(&[0, 1, 0, 0, 0, 0, 0, 0, 0x27, 0x10]), None);
        assert_eq!(write("1e5", &mut Vec::new()), None);
    }
}
