//! The columns that a plan's rows come out as.

use std::io;

use leaph_gql::types::Decimal;
use oleaph_codec::{DecodeError, Reader, put_bytes};

/// A column of an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultColumn {
    name: String,
    /// At most [`Decimal::DIGITS`].
    scale: u8,
}

impl ResultColumn {
    /// The one that is called `name`.
    #[must_use]
    pub const fn new(name: String) -> Self {
        Self { name, scale: 0 }
    }

    /// It, whose decimals are shown with at least `scale` digits after the
    /// point.
    #[must_use]
    pub(crate) fn scaled(self, scale: u32) -> Self {
        let scale = u8::try_from(scale.min(Decimal::DIGITS)).unwrap_or(0);
        Self { scale, ..self }
    }

    /// It by another `name`.
    pub(crate) fn called(self, name: String) -> Self {
        Self { name, ..self }
    }

    /// What it is called.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// How many digits after the point its decimals are shown with at least:
    /// 2.5 is 2.50 in a column that is declared `DECIMAL(10, 2)`. The value
    /// has none of these zeros; [`Decimal::shown`] puts them there.
    #[must_use]
    pub const fn scale(&self) -> u8 {
        self.scale
    }

    /// Appends it to `out`.
    ///
    /// # Errors
    ///
    /// When its name is too long to encode.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_bytes(out, self.name.as_bytes())?;
        out.push(self.scale);
        Ok(())
    }

    /// Reads what [`Self::encode`] wrote.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let name = str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
        let name = name.to_owned();
        let scale = reader.read()?;
        if u32::from(scale) > Decimal::DIGITS {
            return Err(DecodeError::Invalid);
        }
        Ok(Self { name, scale })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};

    use super::ResultColumn;

    #[test]
    fn a_column_shows_no_more_digits_than_a_decimal_has() {
        let column = ResultColumn::new("a".to_owned());
        assert_eq!(column.clone().scaled(39).scale(), 38);
        let mut bytes = Vec::new();
        column.encode(&mut bytes).unwrap();
        *bytes.last_mut().unwrap() = 39;
        let read = ResultColumn::decode(&mut Reader::new(&bytes));
        assert_eq!(read, Err(DecodeError::Invalid));
    }
}
