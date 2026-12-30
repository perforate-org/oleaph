//! What was asked within one hour, in memory and on disk.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

use oleaph_codec::{Format, put_count};

use crate::{Statement, Summary};

const FORMAT: Format = Format::new(*b"OLST", 1);
/// How hard it is compressed: it is written again each minute.
const LEVEL: i32 = 1;
/// The most bytes that a file unpacks to: more than any that is written.
const MOST: usize = 64 << 20;

/// What was asked within an hour, or within more of them.
#[derive(Debug, Default)]
pub(crate) struct Hour(BTreeMap<Statement, Summary>);

impl Hour {
    /// Counts what `summary` tells of `statement` too.
    pub(crate) fn add(&mut self, statement: &Statement, summary: &Summary) {
        if let Some(known) = self.0.get_mut(statement) {
            known.add(summary);
        } else {
            let _new = self.0.insert(statement.clone(), summary.clone());
        }
    }

    /// Counts what `other` tells of the space with the id `space` too.
    pub(crate) fn add_of(&mut self, space: u64, other: &Self) {
        let of_space = other.0.iter().filter(|(told, _)| told.space() == space);
        for (statement, summary) in of_space {
            self.add(statement, summary);
        }
    }

    /// All of it, those that took the longest all in all first. When there
    /// are more than `most`, those that took the least are one for each
    /// language of a space, with those that had no room when they were asked.
    pub(crate) fn into_most(self, most: usize) -> Vec<(Statement, Summary)> {
        let told = self.0.into_iter();
        let (others, mut all): (Vec<_>, Vec<_>) =
            told.partition(|(statement, _)| statement.is_others());
        let mut others = Self(others.into_iter().collect());
        all.sort_by_key(|(_, summary)| Reverse(summary.total()));
        for (statement, summary) in all.split_off(all.len().min(most)) {
            others.add(&statement.others(), &summary);
        }
        all.extend(others.0);
        all.sort_by_key(|(_, summary)| Reverse(summary.total()));
        all
    }

    /// Writes it to `path`, whose folder is there: `"OLST", version, count
    /// u32, (statement, summary)*`, the part behind the version compressed.
    pub(crate) fn write(&self, path: &Path) -> io::Result<()> {
        let mut body = Vec::new();
        put_count(&mut body, self.0.len())?;
        for (statement, summary) in &self.0 {
            statement.encode(&mut body)?;
            summary.encode(&mut body)?;
        }
        let packed = zstd::bulk::compress(&body, LEVEL)?;
        let framed = FORMAT.write(Vec::new(), |out| out.write_all(&packed))?;
        // Whoever reads it meanwhile reads the one before. A crash may lose
        // both: nothing depends on it.
        let new = path.with_extension("new");
        fs::write(&new, framed)?;
        fs::rename(new, path)
    }

    /// What the file at `path` tells: nothing when there is none, or when it
    /// was not written whole.
    pub(crate) fn read(path: &Path) -> io::Result<Self> {
        match fs::read(path) {
            Ok(framed) => Ok(Self::decode(&framed).unwrap_or_default()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    fn decode(framed: &[u8]) -> Option<Self> {
        let mut packed = FORMAT.read(framed).ok()?;
        let len = framed
            .len()
            .checked_sub(Format::HEADER_LEN)?
            .checked_sub(size_of::<u32>())?;
        let body = zstd::bulk::decompress(packed.take(len).ok()?, MOST).ok()?;
        let mut reader = oleaph_codec::Reader::new(&body);
        let mut hour = Self::default();
        for _ in 0..reader.read::<u32>().ok()? {
            let statement = Statement::decode(&mut reader).ok()?;
            hour.add(&statement, &Summary::decode(&mut reader).ok()?);
        }
        Some(hour)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::Hour;
    use crate::summary::tests::told;
    use crate::{Language, Statement};

    #[test]
    fn an_hour_reads_back_as_it_was_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("5");
        assert!(
            Hour::read(&path).unwrap().into_most(9).is_empty(),
            "no file"
        );
        let mut hour = Hour::default();
        let get = Statement::of(1, Language::Redis, "GET");
        let set = Statement::of(2, Language::Redis, "SET");
        hour.add(&get, &told(&[5, 6]));
        hour.add(&set, &told(&[7]));
        hour.add(&get, &told(&[8]));
        hour.write(&path).unwrap();
        let read = Hour::read(&path).unwrap();
        let mut second = Hour::default();
        second.add_of(2, &read);
        assert_eq!(second.into_most(9), [(set.clone(), told(&[7]))]);
        let all = [(get, told(&[5, 6, 8])), (set, told(&[7]))];
        assert_eq!(read.into_most(9), all);
        let mut torn = fs::read(&path).unwrap();
        torn.truncate(torn.len() - 1);
        fs::write(&path, torn).unwrap();
        assert!(Hour::read(&path).unwrap().into_most(9).is_empty(), "torn");
        assert!(Hour::read(dir.path()).is_err(), "no file at all");
    }

    #[test]
    fn those_that_took_the_least_are_counted_together() {
        let of = |text: &str| Statement::of(1, Language::Redis, text);
        let mut hour = Hour::default();
        hour.add(&of("GET"), &told(&[5]));
        hour.add(&of("SET"), &told(&[9]));
        hour.add(&of("DEL"), &told(&[2]));
        hour.add(&of("DEL").others(), &told(&[7]));
        hour.add(&Statement::of(1, Language::Sql, "SELECT a"), &told(&[1]));
        let most = [
            (of("SET"), told(&[9])),
            (of("GET").others(), told(&[7, 2])),
            (of("GET"), told(&[5])),
            (Statement::of(1, Language::Sql, "").others(), told(&[1])),
        ];
        assert_eq!(hour.into_most(2), most);
    }
}
