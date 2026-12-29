//! Finding entries again.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufReader, ErrorKind};
use std::path::Path;
use std::str::FromStr;

use serde_json::Value;

use crate::block::{Placed, Summary, blocks};
use crate::files::{Name, files};
use crate::{Entry, Level, Line, Moment, Owner, RequestId};

/// How long before the moment that a request's number tells a call for it may
/// have begun, by another node's clock, in milliseconds.
const EARLY: u64 = 10 * 60 * 1000;
/// How long after it the last call for it may begin, in milliseconds.
const LATE: u64 = 60 * 60 * 1000;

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
        entry.level() >= self.level && self.conditions.is_empty() && entry.concerns(&self.text)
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

impl Found {
    /// The entries, the call that began first first, each with only the lines
    /// that were asked for.
    #[must_use]
    pub fn entries(&self) -> &[Entry] {
        &self.entries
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
}

/// Where an entry lies: they are in order by it.
type Place = (Moment, Name, u64, usize);

/// The last entries that a query asks for, of those seen.
struct Finding<'query> {
    query: &'query Query,
    last: BTreeMap<Place, Entry>,
    dropped: u64,
}

impl Finding<'_> {
    /// Whether there are as many as were asked for, and all began at a moment
    /// that is `later`.
    fn is_done(&self, later: impl FnOnce(Moment) -> bool) -> bool {
        let first = self.last.first_key_value();
        self.last.len() >= self.query.most && first.is_none_or(|((oldest, ..), _)| later(*oldest))
    }

    /// Takes in what is asked for of `block` of the file `name`.
    fn take(&mut self, name: Name, block: &Placed, file: &mut BufReader<File>) -> io::Result<()> {
        for (nth, entry) in block.entries(file)?.into_iter().enumerate() {
            if let Some(entry) = self.query.picked(entry) {
                let place = (entry.at(), name, block.at(), nth);
                let _new = self.last.insert(place, entry);
            }
            if self.last.len() > self.query.most {
                drop(self.last.pop_first());
            }
        }
        Ok(())
    }
}

/// What `query` asks for of the logs of `owner` in `dir`: the last files are
/// read first, and no more than it takes.
pub(crate) fn find(dir: &Path, owner: &Owner, query: &Query) -> io::Result<Found> {
    let mut finding = Finding {
        query,
        last: BTreeMap::new(),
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
    use std::fs;
    use std::io::Cursor;
    use std::path::Path;

    use super::{BadCondition, Condition, Query, find};
    use crate::block::{Filling, blocks};
    use crate::entry::tests::said;
    use crate::files::Shelves;
    use crate::{Entry, Level, Limits, Lines, Moment, Outcome, Owner, RequestId, Trigger, Work};

    const HOUR: u64 = 3_600_000;

    fn owner() -> Owner {
        Owner::new(1, "shop").unwrap()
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
            shelves.append(&owner(), entries[0].at(), &block).unwrap();
        }
    }

    fn millis(dir: &Path, query: &Query) -> Vec<u64> {
        let found = find(dir, &owner(), query).unwrap();
        found
            .entries()
            .iter()
            .map(|entry| entry.at().millis())
            .collect()
    }

    fn texts(dir: &Path, query: &Query) -> Vec<String> {
        let found = find(dir, &owner(), query).unwrap().into_entries();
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
        let dropped = |query: &Query| find(dir.path(), &owner(), query).unwrap().dropped();
        assert_eq!(dropped(&Query::last(100)), 5);
        assert_eq!(dropped(&between(0, 2)), 1);
        assert_eq!(dropped(&between(5, HOUR)), 2);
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
        let found = find(dir.path(), &owner(), &Query::last(1)).unwrap();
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
        let asked = |query: &Query| find(dir.path(), &owner(), query);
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
