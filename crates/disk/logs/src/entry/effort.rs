//! What a statement did until it was answered.

use std::fmt;
use std::io;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};

use crate::lines;

/// What a statement did until it was answered.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Effort {
    /// How long it ran in vain, in microseconds.
    waited: u64,
    read: u64,
    indexes: Vec<String>,
}

impl Effort {
    /// That of one which read so many vertices and edges, or rows.
    #[must_use]
    pub const fn reading(read: u64) -> Self {
        Self {
            waited: 0,
            read,
            indexes: Vec::new(),
        }
    }

    /// The same, of one which ran again after `waited`, since others were
    /// changing what it was to change.
    #[must_use]
    pub fn waiting(self, waited: Duration) -> Self {
        Self {
            waited: u64::try_from(waited.as_micros()).unwrap_or(u64::MAX),
            ..self
        }
    }

    /// The same, of one which looked into the indexes called `names`.
    #[must_use]
    pub fn by<'n>(self, names: impl IntoIterator<Item = &'n str>) -> Self {
        let names = names.into_iter();
        Self {
            indexes: names.map(str::to_owned).collect(),
            ..self
        }
    }

    /// How long it took before it ran for the last time.
    #[must_use]
    pub const fn waited(&self) -> Duration {
        Duration::from_micros(self.waited)
    }

    /// How many vertices and edges, or rows, it read.
    #[must_use]
    pub const fn read(&self) -> u64 {
        self.read
    }

    /// The names of the indexes that it looked into.
    #[must_use]
    pub fn indexes(&self) -> &[String] {
        &self.indexes
    }

    /// About how many bytes it takes beside itself.
    pub(super) fn size(&self) -> usize {
        let names = self.indexes.iter().map(String::len);
        names.fold(0, usize::saturating_add)
    }

    /// Appends it: `u64(waited) u64(read) count u32 bytes(name)*`.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.waited.to_le_bytes());
        out.extend_from_slice(&self.read.to_le_bytes());
        put_count(out, self.indexes.len())?;
        let mut names = self.indexes.iter();
        names.try_for_each(|name| put_bytes(out, name.as_bytes()))
    }

    /// Reads what [`Self::encode`] appended.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            waited: reader.read()?,
            read: reader.read()?,
            indexes: (0..reader.read::<u32>()?)
                .map(|_| lines::text(reader))
                .collect::<Result<_, _>>()?,
        })
    }
}

/// Such as `3 rows by post_title, waited 20ms`.
impl fmt::Display for Effort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let rows = if self.read == 1 { "row" } else { "rows" };
        write!(f, "{} {rows} ", self.read)?;
        if self.indexes.is_empty() {
            f.write_str("without an index")?;
        } else {
            write!(f, "by {}", self.indexes.join(", "))?;
        }
        if self.waited > 0 {
            write!(f, ", waited {}ms", self.waited().as_millis())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_codec::Reader;

    use super::Effort;

    #[test]
    fn it_says_what_was_done() {
        let millis = Duration::from_millis;
        for (effort, said) in [
            (Effort::reading(1), "1 row without an index"),
            (Effort::reading(0).by(["a"]), "0 rows by a"),
            (
                Effort::reading(9).by(["a", "b"]).waiting(millis(20)),
                "9 rows by a, b, waited 20ms",
            ),
        ] {
            assert_eq!(effort.to_string(), said);
        }
    }

    #[test]
    fn it_reads_back_as_it_was_written() {
        let effort = Effort::reading(7)
            .by(["a", "bc"])
            .waiting(Duration::from_micros(3));
        assert_eq!(effort.indexes(), ["a", "bc"]);
        assert_eq!(effort.size(), 3);
        assert_eq!((effort.read(), effort.waited().as_micros()), (7, 3));
        let mut bytes = Vec::new();
        effort.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        assert_eq!(Effort::decode(&mut reader), Ok(effort));
        assert_eq!(reader.finish(), Ok(()));
    }
}
