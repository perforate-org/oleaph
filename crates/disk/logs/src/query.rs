//! Finding entries again.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufReader, ErrorKind};
use std::path::Path;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};
use serde_json::Value;

use crate::block::{Placed, Summary, blocks};
use crate::files::{Name, files};
use crate::lines::text;
use crate::{Entry, Level, Line, Moment, Owner, RequestId};

/// How long before the moment that a request's number tells a call for it may
/// have begun, by another node's clock, in milliseconds.
const EARLY: u64 = 10 * 60 * 1000;
/// How long after it the last call for it may begin, in milliseconds.
const LATE: u64 = 60 * 60 * 1000;

/// How a query encodes that it asks for the calls of any request, and for
/// those of one.
const OF_ANY: u8 = 0;
const OF_ONE: u8 = 1;

/// That a field of a line of JSON has a value, written `field=value`. A dot
/// leads into an object: `user.id=5`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Condition {
    field: String,
    value: String,
}

/// What is no [`Condition`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a condition is written field=value")]
#[non_exhaustive]
pub struct BadCondition;

impl FromStr for Condition {
    type Err = BadCondition;

    fn from_str(text: &str) -> Result<Self, BadCondition> {
        let (field, value) = text.split_once('=').ok_or(BadCondition)?;
        if field.is_empty() {
            return Err(BadCondition);
        }
        Ok(Self {
            field: field.to_owned(),
            value: value.to_owned(),
        })
    }
}

impl Condition {
    /// Whether `said`, a line of JSON, has the value in the field.
    fn holds(&self, said: &Value) -> bool {
        // A field may have a dot in its own name.
        let whole = said.get(&self.field);
        let mut path = self.field.split('.');
        let found = whole.or_else(|| path.try_fold(said, |within, name| within.get(name)));
        found.is_some_and(|found| match found {
            Value::String(text) => *text == self.value,
            plain @ (Value::Null | Value::Bool(_) | Value::Number(_)) => {
                format!("{plain}") == self.value
            }
            Value::Array(_) | Value::Object(_) => false,
        })
    }
}

/// What to find.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    since: Moment,
    until: Moment,
    level: Level,
    request: Option<RequestId>,
    text: String,
    conditions: Vec<Condition>,
    most: usize,
    /// The most bytes that the entries may take.
    bytes: u64,
}

impl Query {
    /// The last `most` entries.
    #[must_use]
    pub const fn last(most: usize) -> Self {
        Self {
            since: Moment::from_millis(0),
            until: Moment::from_millis(u64::MAX),
            level: Level::Debug,
            request: None,
            text: String::new(),
            conditions: Vec::new(),
            most,
            bytes: u64::MAX,
        }
    }

    /// The same, of calls that began from `since` to `until`.
    #[must_use]
    pub fn between(self, since: Moment, until: Moment) -> Self {
        Self {
            since,
            until,
            ..self
        }
    }

    /// The same, of calls for `request`.
    #[must_use]
    pub fn of(self, request: RequestId) -> Self {
        Self {
            request: Some(request),
            ..self
        }
    }

    /// The same, with only the lines of `level` or above.
    #[must_use]
    pub fn from_level(self, level: Level) -> Self {
        Self { level, ..self }
    }

    /// The same, with only the lines that contain `text`.
    #[must_use]
    pub fn saying(self, text: String) -> Self {
        Self { text, ..self }
    }

    /// The same, with only the lines for which `condition` holds too.
    #[must_use]
    pub fn whose(mut self, condition: Condition) -> Self {
        self.conditions.push(condition);
        self
    }

    /// The same, of the last `most` entries.
    #[must_use]
    pub fn up_to(self, most: usize) -> Self {
        Self { most, ..self }
    }

    /// How many entries it asks for, at the most.
    #[must_use]
    pub const fn most(&self) -> usize {
        self.most
    }

    /// The same, of no more than `most` entries, however many it asks for.
    #[must_use]
    pub fn at_most(self, most: usize) -> Self {
        Self {
            most: self.most.min(most),
            ..self
        }
    }

    /// The same, of the last entries that take no more than about `bytes` in
    /// all, which is for whoever looks to say: it is not encoded.
    #[must_use]
    pub fn within(self, bytes: u64) -> Self {
        Self { bytes, ..self }
    }

    /// Appends it to `out`, for [`Query::decode`]:
    /// `since u64 | until u64 | level u8 | most u32 | 0`, or
    /// `1 | request` in place of that 0, then `text | count u32 |
    /// (field | value)*`, each length prefixed.
    ///
    /// # Errors
    ///
    /// When a text in it is too long to encode.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        for moment in [self.since, self.until] {
            out.extend_from_slice(&moment.millis().to_le_bytes());
        }
        out.push(self.level.tag());
        let most = u32::try_from(self.most).unwrap_or(u32::MAX);
        out.extend_from_slice(&most.to_le_bytes());
        match self.request {
            None => out.push(OF_ANY),
            Some(request) => {
                out.push(OF_ONE);
                out.extend_from_slice(&request.bytes());
            }
        }
        put_bytes(out, self.text.as_bytes())?;
        put_count(out, self.conditions.len())?;
        self.conditions.iter().try_for_each(|condition| {
            put_bytes(out, condition.field.as_bytes())?;
            put_bytes(out, condition.value.as_bytes())
        })
    }

    /// Reads what [`Query::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it wrote something else.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let [since, until] = [reader.read()?, reader.read()?].map(Moment::from_millis);
        let level = Level::tagged(reader.read()?)?;
        let most = usize::try_from(reader.read::<u32>()?).unwrap_or(usize::MAX);
        let request = match reader.read::<u8>()? {
            OF_ANY => None,
            OF_ONE => Some(RequestId::from_bytes(reader.read()?)),
            other => return Err(DecodeError::Tag(other)),
        };
        let said = text(reader)?;
        let mut conditions = Vec::new();
        for _ in 0..reader.read::<u32>()? {
            conditions.push(Condition {
                field: text(reader)?,
                value: text(reader)?,
            });
        }
        Ok(Self {
            since,
            until,
            level,
            request,
            text: said,
            conditions,
            most,
            bytes: u64::MAX,
        })
    }

    /// When the calls that are asked for may have begun.
    fn window(&self) -> (Moment, Moment) {
        self.request
            .and_then(RequestId::at)
            .map_or((self.since, self.until), |issued| {
                let since = self.since.max(issued.before(EARLY));
                (since, self.until.min(issued.after(LATE)))
            })
    }

    /// Whether a block that `summary` tells of may hold what is asked for.
    fn may_be_in(&self, summary: &Summary) -> bool {
        let (since, until) = self.window();
        summary.last() >= since && summary.first() <= until && summary.highest() >= self.level
    }

    fn wants_line(&self, line: &Line) -> bool {
        if line.level() < self.level || !line.text().contains(&self.text) {
            return false;
        }
        self.conditions.is_empty()
            || serde_json::from_str(line.text()).is_ok_and(|said| {
                self.conditions
                    .iter()
                    .all(|condition| condition.holds(&said))
            })
    }

    /// Whether what `entry` was asked and came to is itself asked for.
    fn wants_outcome(&self, entry: &Entry) -> bool {
        self.conditions.is_empty() && entry.concerns(self.level, &self.text)
    }

    /// What is asked for of `entry`, if anything.
    fn picked(&self, entry: Entry) -> Option<Entry> {
        let (since, until) = self.window();
        if entry.at() < since || entry.at() > until {
            return None;
        }
        if self
            .request
            .is_some_and(|request| request != entry.request())
        {
            return None;
        }
        let wanted = |line: &Line| self.wants_line(line);
        let is_picked = self.wants_outcome(&entry) || entry.printed(wanted);
        is_picked.then(|| entry.only(wanted))
    }
}

/// What was found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    entries: Vec<Entry>,
    dropped: u64,
}

/// Those of the entries given, none of which was lost.
impl From<Vec<Entry>> for Found {
    fn from(entries: Vec<Entry>) -> Self {
        Self {
            entries,
            dropped: 0,
        }
    }
}

impl Found {
    /// The entries, the call that began first first, each with only the lines
    /// that were asked for.
    #[must_use]
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Takes in `entry`, which began or was written after those there.
    pub(crate) fn push(&mut self, entry: Entry) {
        self.entries.push(entry);
    }

    /// Notes that `count` more calls were not kept.
    pub(crate) const fn lose(&mut self, count: u64) {
        self.dropped = self.dropped.saturating_add(count);
    }

    /// The entries themselves.
    #[must_use]
    pub fn into_entries(self) -> Vec<Entry> {
        self.entries
    }

    /// How many calls were not kept in the time that was searched, whatever
    /// they were.
    #[must_use]
    pub const fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Appends `dropped u64 | count u32 | entries` to `out`, for
    /// [`Found::decode`].
    ///
    /// # Errors
    ///
    /// When there are too many to encode.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.dropped.to_le_bytes());
        put_count(out, self.entries.len())?;
        self.entries.iter().try_for_each(|entry| entry.encode(out))
    }

    /// Reads what [`Found::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it wrote something else.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let dropped = reader.read()?;
        let mut entries = Vec::new();
        for _ in 0..reader.read::<u32>()? {
            entries.push(Entry::decode(reader)?);
        }
        Ok(Self { entries, dropped })
    }
}

/// Where an entry lies: they are in order by it.
type Place = (Moment, Name, u64, usize);

/// The last entries that a query asks for, of those seen.
struct Finding<'query> {
    query: &'query Query,
    last: BTreeMap<Place, Entry>,
    /// The bytes that they take.
    size: u64,
    /// The last one for which there was no room.
    over: Option<Place>,
    dropped: u64,
}

impl Finding<'_> {
    /// Whether there are as many as were asked for, or as there is room for,
    /// and all began at a moment that is `later`.
    fn is_done(&self, later: impl Fn(Moment) -> bool) -> bool {
        let mut first = self.last.keys().next().into_iter();
        let is_full = self.last.len() >= self.query.most;
        (is_full && first.all(|(oldest, ..)| later(*oldest)))
            || self.over.is_some_and(|(newest, ..)| later(newest))
    }

    /// Takes in `entry`, which lies at `place`, and lets go of the first for
    /// which there is no room.
    fn add(&mut self, place: Place, entry: Entry) {
        // What came before one that had no room has none either.
        if self.over.cmp(&Some(place)).is_gt() {
            return;
        }
        self.size = self.size.saturating_add(entry.size());
        let _new = self.last.insert(place, entry);
        while self.last.len() > self.query.most || self.size > self.query.bytes {
            let Some((first, gone)) = self.last.pop_first() else {
                return;
            };
            self.size = self.size.saturating_sub(gone.size());
            self.over = Some(first);
        }
    }

    /// Takes in what is asked for of `block` of the file `name`.
    fn take(&mut self, name: Name, block: &Placed, file: &mut BufReader<File>) -> io::Result<()> {
        for (nth, entry) in block.entries(file)?.into_iter().enumerate() {
            if let Some(entry) = self.query.picked(entry) {
                self.add((entry.at(), name, block.at(), nth), entry);
            }
        }
        Ok(())
    }
}

/// What `query` asks for of the logs of `owner` in `dir`: the last files are
/// read first, and no more than it takes. It ends with what `asked` fails with,
/// which it calls before it reads a block.
pub(crate) fn find(
    dir: &Path,
    owner: &Owner,
    query: &Query,
    asked: impl Fn() -> io::Result<()>,
) -> io::Result<Found> {
    let mut finding = Finding {
        query,
        last: BTreeMap::new(),
        size: 0,
        over: None,
        dropped: 0,
    };
    let (since, until) = query.window();
    for (name, path) in files(&owner.folder(dir))?.into_iter().rev() {
        let is_past = finding.is_done(|oldest| oldest.hour() > name.hour());
        if is_past || name.hour() < since.hour() {
            break;
        }
        if name.hour() > until.hour() {
            continue;
        }
        let mut file = match File::open(path) {
            // It was removed since, as too old.
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            file => BufReader::new(file?),
        };
        for block in blocks(&mut file)?.into_iter().rev() {
            let summary = block.summary();
            if finding.is_done(|oldest| oldest > summary.last()) {
                continue;
            }
            if summary.last() >= since && summary.first() <= until {
                finding.dropped = finding.dropped.saturating_add(summary.dropped());
            }
            if query.may_be_in(summary) {
                asked()?;
                finding.take(name, &block, &mut file)?;
            }
        }
    }
    Ok(Found {
        entries: finding.last.into_values().collect(),
        dropped: finding.dropped,
    })
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::fs;
    use std::io::{self, Cursor, ErrorKind};
    use std::path::Path;

    use oleaph_codec::Reader;

    use super::{BadCondition, Condition, Found, Query, find};
    use crate::block::{Filling, blocks};
    use crate::entry::tests::said;
    use crate::files::Shelves;
    use crate::{
        Entry, Level, Limits, Lines, Moment, Outcome, Owner, Place, RequestId, Trigger, Work,
    };

    const HOUR: u64 = 3_600_000;

    fn owner() -> Owner {
        Owner::new(Place::Space(1), "shop").unwrap()
    }

    /// Writes a block of `entries` each, `dropped` calls lost with each.
    fn write(dir: &Path, blocks: &[&[Entry]], dropped: u64) {
        let mut shelves = Shelves::open(dir.to_owned(), Limits::default()).unwrap();
        for entries in blocks {
            let mut filling = Filling::default();
            for entry in *entries {
                filling.push(entry).unwrap();
            }
            let block = filling.sealed(dropped, entries[0].at()).unwrap();
            let at = entries[0].at();
            shelves.append(&owner(), (at, at), &block).unwrap();
        }
    }

    fn sought(dir: &Path, query: &Query) -> io::Result<Found> {
        find(dir, &owner(), query, || Ok(()))
    }

    fn millis(dir: &Path, query: &Query) -> Vec<u64> {
        let found = sought(dir, query).unwrap();
        found
            .entries()
            .iter()
            .map(|entry| entry.at().millis())
            .collect()
    }

    fn texts(dir: &Path, query: &Query) -> Vec<String> {
        let found = find(dir, &owner(), query, || Ok(()))
            .unwrap()
            .into_entries();
        let lines = found.iter().flat_map(|entry| entry.lines().iter());
        lines.map(|line| line.text().to_owned()).collect()
    }

    fn between(since: u64, until: u64) -> Query {
        Query::last(100).between(Moment::from_millis(since), Moment::from_millis(until))
    }

    #[test]
    fn only_blocks_that_may_hold_what_is_asked_for_are_read() {
        let mut filling = Filling::default();
        filling.push(&said(20, &[(Level::Warn, "a")])).unwrap();
        filling.push(&said(30, &[])).unwrap();
        let sealed = filling.sealed(0, Moment::from_millis(0)).unwrap();
        let found = blocks(&mut Cursor::new(sealed)).unwrap();
        let summary = found.first().unwrap().summary();
        let may = |query: Query| query.may_be_in(summary);
        for (since, until) in [(0, 20), (30, 99), (21, 29), (0, 99)] {
            assert!(may(between(since, until)));
        }
        for (since, until) in [(0, 19), (31, 99)] {
            assert!(!may(between(since, until)));
        }
        assert!(may(Query::last(1).from_level(Level::Warn)));
        assert!(!may(Query::last(1).from_level(Level::Error)));
    }

    #[test]
    fn the_last_are_found_in_the_order_they_began() {
        let dir = tempfile::tempdir().unwrap();
        let at = |millis| said(millis, &[]);
        write(
            dir.path(),
            &[
                &[at(1), at(5)],
                &[at(3), at(4)],
                &[at(HOUR + 2), at(HOUR)],
                &[at(HOUR + 1)],
            ],
            1,
        );
        // Another process, in the same hour.
        write(dir.path(), &[&[at(HOUR + 3)]], 1);
        let all = [1, 3, 4, 5, HOUR, HOUR + 1, HOUR + 2, HOUR + 3];
        for most in 0..=all.len() + 1 {
            let last = &all[all.len().saturating_sub(most)..];
            assert_eq!(millis(dir.path(), &Query::last(most)), last, "{most}");
        }
        let dropped = |query: &Query| {
            find(dir.path(), &owner(), query, || Ok(()))
                .unwrap()
                .dropped()
        };
        assert_eq!(dropped(&Query::last(100)), 5);
        assert_eq!(dropped(&between(0, 2)), 1);
        assert_eq!(dropped(&between(5, HOUR)), 2);
    }

    #[test]
    fn a_query_reads_as_it_was_written() {
        let all = Query::last(usize::MAX);
        let one = between(3, 9)
            .of(RequestId::hashed([5; 16]))
            .from_level(Level::Warn)
            .saying("paid".to_owned())
            .whose("user=5".parse().unwrap())
            .whose("shop=a b".parse().unwrap());
        for query in [Query::last(7), one] {
            let mut out = Vec::new();
            query.encode(&mut out).unwrap();
            let mut reader = Reader::new(&out);
            assert_eq!(Query::decode(&mut reader), Ok(query));
            assert!(reader.finish().is_ok());
            for short in 0..out.len() {
                assert!(Query::decode(&mut Reader::new(&out[..short])).is_err());
            }
        }
        let mut out = Vec::new();
        all.encode(&mut out).unwrap();
        // The tag before a number follows the times, the level and the count.
        assert_eq!(std::mem::replace(&mut out[21], 2), 0);
        assert!(Query::decode(&mut Reader::new(&out)).is_err());
    }

    #[test]
    fn a_query_asks_for_no_more_than_it_may() {
        assert_eq!(Query::last(7).up_to(9), Query::last(9));
        assert_eq!(Query::last(7).at_most(9), Query::last(7));
        assert_eq!(Query::last(7).at_most(5).most(), 5);
    }

    #[test]
    fn what_was_found_is_told_as_far_as_it_fits() {
        let entries: Vec<Entry> = [1, 2, 3].map(|at| said(at, &[(Level::Info, "a")])).into();
        let found = Found {
            entries,
            dropped: 4,
        };
        let mut out = Vec::new();
        found.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        let mut again = Vec::new();
        let read = Found::decode(&mut reader).unwrap();
        read.encode(&mut again).unwrap();
        assert_eq!(again, out);
        assert_eq!(read.entries().len(), 3);
        assert!(reader.finish().is_ok());
    }

    #[test]
    fn the_last_are_found_for_which_there_is_room() {
        let dir = tempfile::tempdir().unwrap();
        let of = |at| said(at, &[(Level::Info, "a")]);
        let long = said(3, &[(Level::Info, "as long as all the others together")]);
        let blocks = [&[of(1), long.clone()][..], &[of(5), of(4)], &[of(6)]];
        write(dir.path(), &blocks, 0);
        let size = of(1).size();
        let most = 3 * size + long.size();
        let all = [1, 3, 4, 5, 6];
        let cases = [
            (0, 0),
            (size - 1, 0),
            (size, 1),
            (3 * size, 3),
            (most - 1, 3),
        ];
        for (bytes, kept) in cases.into_iter().chain([(most, 4), (most + size, 5)]) {
            let found = millis(dir.path(), &Query::last(100).within(bytes));
            assert_eq!(found, all[5 - kept..], "in {bytes} bytes");
        }
        let two = Query::last(2).within(most);
        assert_eq!(millis(dir.path(), &two), [5, 6]);
    }

    #[test]
    fn no_more_is_looked_for_than_there_is_room_for_or_someone_asks_for() {
        let dir = tempfile::tempdir().unwrap();
        let blocks = [1, 2, 3].map(|at| [said(at, &[])]);
        write(
            dir.path(),
            &blocks.each_ref().map(<[Entry; 1]>::as_slice),
            0,
        );
        let read = |query: &Query| {
            let read = Cell::new(0);
            let asked = || {
                read.set(read.get() + 1);
                Ok(())
            };
            let _found = find(dir.path(), &owner(), query, asked).unwrap();
            read.get()
        };
        let one = said(1, &[]).size();
        assert_eq!(read(&Query::last(3)), 3);
        assert_eq!(read(&Query::last(1)), 1);
        assert_eq!(
            read(&Query::last(3).within(one)),
            2,
            "the first tells of it"
        );
        assert_eq!(read(&Query::last(3).within(2 * one)), 3);
        let gone = || Err(ErrorKind::Interrupted.into());
        let ended = find(dir.path(), &owner(), &Query::last(3), gone);
        assert_eq!(ended.unwrap_err().kind(), ErrorKind::Interrupted);
    }

    #[test]
    fn a_time_holds_its_ends() {
        let dir = tempfile::tempdir().unwrap();
        let of = [1, 2, 3, HOUR, HOUR + 1, 5 * HOUR].map(|at| said(at, &[]));
        let blocks: Vec<&[Entry]> = of.chunks(1).collect();
        write(dir.path(), &blocks, 0);
        assert_eq!(millis(dir.path(), &between(2, HOUR)), [2, 3, HOUR]);
        assert_eq!(
            millis(dir.path(), &between(HOUR + 1, 6 * HOUR)),
            [HOUR + 1, 5 * HOUR]
        );
        assert_eq!(millis(dir.path(), &between(4, 5)), [0; 0]);
        let whole = tempfile::tempdir().unwrap();
        write(whole.path(), &[&of[..3]], 0);
        assert_eq!(millis(whole.path(), &between(2, 2)), [2], "of a block");
    }

    #[test]
    fn an_app_that_never_logged_has_nothing() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(millis(dir.path(), &Query::last(5)), [0; 0]);
        write(dir.path(), &[&[said(1, &[])]], 0);
        fs::write(owner().folder(dir.path()).join("0-7"), "torn").unwrap();
        assert_eq!(millis(dir.path(), &Query::last(5)), [1]);
    }

    #[test]
    fn what_was_lost_is_told_of_the_time_that_was_searched() {
        let dir = tempfile::tempdir().unwrap();
        let at = |millis| said(millis, &[]);
        write(dir.path(), &[&[at(3)]], 5);
        write(dir.path(), &[&[at(7)], &[at(7)]], 1);
        let found = sought(dir.path(), &Query::last(1)).unwrap();
        assert_eq!(found.dropped(), 2, "one before each call of the moment 7");
    }

    /// Makes the file `name` a link that leads to `target`.
    #[cfg(unix)]
    fn link(dir: &Path, name: &str, target: &str) {
        let folder = owner().folder(dir);
        std::os::unix::fs::symlink(target, folder.join(name)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn no_file_is_opened_without_need() {
        let dir = tempfile::tempdir().unwrap();
        let of = [5 * HOUR, 5 * HOUR + 2, 6 * HOUR].map(|at| said(at, &[]));
        write(dir.path(), &[&of[..2]], 0);
        // Another process, which began while the first still wrote.
        write(dir.path(), &[&[said(5 * HOUR + 1, &[])], &of[2..]], 0);
        // A file that cannot be opened.
        link(dir.path(), "4-0", "4-0");
        let asked = |query: &Query| sought(dir.path(), query);
        assert!(asked(&Query::last(9)).is_err(), "all are read");
        assert_eq!(
            millis(dir.path(), &Query::last(2)),
            [5 * HOUR + 2, 6 * HOUR]
        );
        let since = between(5 * HOUR, u64::MAX);
        assert_eq!(asked(&since).unwrap().entries().len(), 4);
        let until = between(6 * HOUR, 6 * HOUR);
        assert_eq!(asked(&until).unwrap().entries().len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_is_gone_is_left_out() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), &[&[said(1, &[])]], 0);
        link(dir.path(), "0-9", "gone");
        assert_eq!(millis(dir.path(), &Query::last(5)), [1]);
    }

    fn for_request(at: u64, request: RequestId) -> Entry {
        let work = Work::new([0; 32], Trigger::Procedure, "add");
        let at = Moment::from_millis(at);
        Entry::new(at, work, Outcome::Done, Lines::default()).of(request)
    }

    #[test]
    fn a_request_is_looked_for_about_when_it_was_issued() {
        let dir = tempfile::tempdir().unwrap();
        let issued = RequestId::issued(Moment::from_millis(10 * HOUR), [1; 10]);
        let other = RequestId::issued(Moment::from_millis(10 * HOUR), [2; 10]);
        let early = 10 * HOUR - 600_000;
        let of = [
            for_request(early - 1, issued),
            for_request(early, issued),
            for_request(10 * HOUR, other),
            for_request(11 * HOUR, issued),
            for_request(11 * HOUR + 1, issued),
        ];
        write(dir.path(), &of.chunks(1).collect::<Vec<_>>(), 0);
        let last = Query::last(9);
        assert_eq!(
            millis(dir.path(), &last.clone().of(issued)),
            [early, 11 * HOUR]
        );
        assert_eq!(
            millis(dir.path(), &between(early + 1, 99 * HOUR).of(issued)),
            [11 * HOUR]
        );
        assert_eq!(
            millis(dir.path(), &between(0, 10 * HOUR).of(issued)),
            [early]
        );
        let hashed = RequestId::hashed([3; 16]);
        write(dir.path(), &[&[for_request(50 * HOUR, hashed)]], 0);
        assert_eq!(millis(dir.path(), &last.of(hashed)), [50 * HOUR]);
    }

    //= docs/apps.md#read-its-logs
    //# `--level warn`, `--text declined` and `--where user=5`, for lines in JSON, pick calls.
    #[test]
    fn lines_are_found_by_level_and_text() {
        let dir = tempfile::tempdir().unwrap();
        let failed = Entry::new(
            Moment::from_millis(3),
            Work::new([0; 32], Trigger::Http, "/pay"),
            Outcome::Failed("no card".to_owned()),
            Lines::default(),
        );
        let one = said(
            1,
            &[
                (Level::Info, "in"),
                (Level::Warn, "low"),
                (Level::Error, "out"),
            ],
        );
        write(
            dir.path(),
            &[&[one, said(2, &[(Level::Debug, "low")])], &[failed]],
            0,
        );
        let last = || Query::last(9);
        assert_eq!(texts(dir.path(), &last()), ["in", "low", "out", "low"]);
        let warned = last().from_level(Level::Warn);
        assert_eq!(texts(dir.path(), &warned), ["low", "out"]);
        assert_eq!(millis(dir.path(), &warned), [1, 3], "one that failed too");
        assert_eq!(
            texts(dir.path(), &last().saying("low".to_owned())),
            ["low", "low"]
        );
        assert_eq!(texts(dir.path(), &warned.saying("low".to_owned())), ["low"]);
        for said in ["pay", "card"] {
            assert_eq!(
                millis(dir.path(), &last().saying(said.to_owned())),
                [3],
                "{said}"
            );
        }
    }

    //= docs/apps.md#read-its-logs
    //# `--level warn`, `--text declined` and `--where user=5`, for lines in JSON, pick calls.
    #[test]
    fn lines_of_json_are_found_by_their_fields() {
        let dir = tempfile::tempdir().unwrap();
        let lines = [
            r#"{"user":{"id":5},"paid":true,"name":"Yui"}"#,
            r#"{"user":{"id":51},"paid":false,"a.b":"c","list":[1]}"#,
            "user.id=5",
        ];
        write(
            dir.path(),
            &[&[said(1, &lines.map(|line| (Level::Info, line)))]],
            0,
        );
        let whose = |text: &str| {
            let conditions = text.split(' ').map(|one| one.parse::<Condition>().unwrap());
            let query = conditions.fold(Query::last(9), Query::whose);
            let found = texts(dir.path(), &query);
            let at = found
                .iter()
                .map(|found| lines.iter().position(|line| line == found));
            at.map(Option::unwrap).collect::<Vec<_>>()
        };
        assert_eq!(whose("user.id=5"), [0]);
        assert_eq!(whose("name=Yui"), [0]);
        assert_eq!(whose("paid=false"), [1]);
        assert_eq!(whose("a.b=c"), [1]);
        assert_eq!(whose("paid=true user.id=5"), [0]);
        for none in [
            "paid=true user.id=51",
            "list=[1]",
            "user.name=x",
            "gone=null",
            "name=Yu",
        ] {
            assert_eq!(whose(none), [0; 0], "{none}");
        }
        for bad in ["name", "=x", ""] {
            assert_eq!(bad.parse::<Condition>(), Err(BadCondition), "{bad}");
        }
        assert_eq!(lines_with("a=b=c"), ("a".to_owned(), "b=c".to_owned()));
    }

    fn lines_with(text: &str) -> (String, String) {
        let condition: Condition = text.parse().unwrap();
        (condition.field, condition.value)
    }
}
