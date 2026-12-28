//! What a node recorded of the spaces it leads shards of, over the last
//! day: a point a minute, in files of an hour each.
//!
//! ```text
//! <dir>/console/history/<hour>    a line for each minute: [at, {space: [reads, writes, bytes]}]
//! ```
//!
//! An hour is counted from the Unix epoch. A file is only appended to, and
//! removed once a day passed it, so that what is kept stays as large as a
//! day. Nothing waits for the disk: a power loss takes the last minutes
//! with it, and may tear a line, which is passed over.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use oleaph_storage::Deadline;
use oleaph_wal::disk;
use serde::{Deserialize, Serialize};

/// How long one point spans, in milliseconds.
const MINUTE: u64 = 60 * 1000;
/// How long the points of one file span, in milliseconds.
const HOUR: u64 = 60 * MINUTE;
/// How long a point is kept, in milliseconds.
const DAY: u64 = 24 * HOUR;

/// What the leaders on a node serve of one space: requests a second,
/// and the bytes it takes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Measure(u64, u64, u64);

impl Measure {
    /// `reads` and `writes` a second, over `bytes` stored.
    #[must_use]
    pub const fn new(reads: u64, writes: u64, bytes: u64) -> Self {
        Self(reads, writes, bytes)
    }

    /// Both together, as those of two shards of a space are.
    #[must_use]
    pub const fn plus(self, other: Self) -> Self {
        Self(
            self.0.saturating_add(other.0),
            self.1.saturating_add(other.1),
            self.2.saturating_add(other.2),
        )
    }

    /// What `times` measures that sum up to this one come to on average.
    fn over(self, times: u64) -> Self {
        let mean = |sum: u64| sum.checked_div(times).unwrap_or_default();
        Self(mean(self.0), mean(self.1), mean(self.2))
    }
}

/// The measure of each space, by its id.
pub type Measures = BTreeMap<u64, Measure>;

/// The minute being measured.
#[derive(Debug, Default)]
pub(crate) struct Minute {
    at: u64,
    sums: BTreeMap<u64, (Measure, u64)>,
}

impl Minute {
    /// Adds the `measures` taken at `now`. The first of another minute tells
    /// what the one before came to.
    pub(crate) fn add(&mut self, measures: Measures, now: Deadline) -> Option<Point> {
        let millis = now.millis();
        let at = millis.saturating_sub(millis.checked_rem(MINUTE).unwrap_or_default());
        let past = (at != self.at).then(|| std::mem::take(self));
        self.at = at;
        for (space, measure) in measures {
            let (sum, times) = self.sums.entry(space).or_default();
            *sum = sum.plus(measure);
            *times = times.saturating_add(1);
        }
        past.filter(|past| !past.sums.is_empty())
            .map(|past| past.so_far())
    }

    /// What it comes to so far.
    pub(crate) fn so_far(&self) -> Point {
        let sums = self.sums.iter();
        let means = sums.map(|(space, (sum, times))| (*space, sum.over(*times)));
        Point(self.at, means.collect())
    }
}

/// What the spaces came to in the minute from a moment on.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Point(u64, Measures);

/// The points of one space, the oldest first: the moments in
/// milliseconds since the Unix epoch, and what was measured then.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Track {
    at: Vec<u64>,
    reads: Vec<u64>,
    writes: Vec<u64>,
    bytes: Vec<u64>,
}

impl Track {
    /// It, and what `point` says of `space`, if it does.
    pub(crate) fn with(mut self, space: u64, point: Point) -> Self {
        let Point(at, measures) = point;
        if let Some(Measure(reads, writes, bytes)) = measures.get(&space) {
            self.at.push(at);
            self.reads.push(*reads);
            self.writes.push(*writes);
            self.bytes.push(*bytes);
        }
        self
    }
}

/// The folder that the points are kept in.
#[derive(Debug, Clone)]
pub(crate) struct History {
    dir: PathBuf,
}

impl History {
    pub(crate) const fn at(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// Keeps `point`, and forgets those that a day passed.
    pub(crate) fn keep(&self, point: &Point) -> io::Result<()> {
        disk::create_dir_all(&self.dir)?;
        let hour = hour(point.0);
        let path = self.dir.join(hour.to_string());
        if !path.try_exists()? {
            let since = self::hour(point.0.saturating_sub(DAY));
            for old in self.files()?.range(..since).map(|(_, file)| file) {
                disk::remove_file(old)?;
            }
        }
        let mut line = serde_json::to_vec(point)?;
        // The end before it too, so that a torn line spoils no other.
        line.insert(0, b'\n');
        let mut file = OpenOptions::new().append(true).create(true).open(path)?;
        file.write_all(&line)
    }

    /// The points of `space` in the day before `now`.
    pub(crate) fn of(&self, space: u64, now: Deadline) -> io::Result<Track> {
        let since = now.millis().saturating_sub(DAY);
        let mut track = Track::default();
        for file in self.files()?.range(hour(since)..).map(|(_, file)| file) {
            let lines = read(file)?;
            let lines = lines.split(|byte| *byte == b'\n');
            let points = lines.filter_map(|line| serde_json::from_slice(line).ok());
            let points = points.filter(|point: &Point| point.0 >= since);
            track = points.fold(track, |track, point| track.with(space, point));
        }
        Ok(track)
    }

    /// The file of each hour there is.
    fn files(&self) -> io::Result<BTreeMap<u64, PathBuf>> {
        let entries = match fs::read_dir(&self.dir) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            entries => entries?,
        };
        let mut files = BTreeMap::new();
        for entry in entries {
            let entry = entry?;
            let hour = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse().ok());
            if let Some(hour) = hour {
                let _same = files.insert(hour, entry.path());
            }
        }
        Ok(files)
    }
}

/// What the file `path` holds: nothing, if it was removed just now.
fn read(path: &Path) -> io::Result<Vec<u8>> {
    match fs::read(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        read => read,
    }
}

/// The hour of the moment `millis`.
fn hour(millis: u64) -> u64 {
    millis.checked_div(HOUR).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::fs::{self, OpenOptions};
    use std::io::Write as _;

    use oleaph_storage::Deadline;

    use super::{DAY, HOUR, History, MINUTE, Measure, Measures, Minute, Point, Track};

    #[test]
    fn a_file_holds_an_hour_and_one_that_is_gone_holds_nothing() {
        assert_eq!((HOUR, DAY), (3_600_000, 86_400_000));
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(super::read(&dir.path().join("1")).unwrap(), b"");
        // What is there and cannot be read is no empty file.
        assert!(super::read(dir.path()).is_err());
    }

    fn one(space: u64, reads: u64) -> Measures {
        Measures::from([(space, Measure::new(reads, 1, 10))])
    }

    fn reads(track: &Track) -> Vec<(u64, u64)> {
        let at = track.at.iter().copied();
        at.zip(track.reads.iter().copied()).collect()
    }

    #[test]
    fn a_minute_comes_to_the_mean_of_its_measures() {
        let mut minute = Minute::default();
        let at = |second: u64| Deadline::from_millis(5 * MINUTE + second * 1000);
        assert_eq!(minute.add(one(1, 10), at(0)), None);
        assert_eq!(minute.add(one(1, 20), at(59)), None);
        let mean = minute.add(one(2, 7), at(60));
        assert_eq!(mean, Some(Point(5 * MINUTE, one(1, 15))));
        let past = minute.add(Measures::new(), at(180));
        assert_eq!(past, Some(Point(6 * MINUTE, one(2, 7))));
        assert_eq!(minute.add(one(1, 1), at(240)), None, "nothing measured");
    }

    #[test]
    fn measures_of_two_shards_add_up() {
        let both = Measure::new(1, 2, 3).plus(Measure::new(10, 20, 30));
        assert_eq!(both, Measure::new(11, 22, 33));
    }

    //= docs/browser.md#what-it-shows-of-the-past
    //# Each node writes down its own, in `console/history` in its directory,
    //# and removes it after a day.
    #[test]
    fn a_day_is_kept_and_no_more() {
        let dir = tempfile::tempdir().unwrap();
        let history = History::at(dir.path().join("history"));
        let now = Deadline::from_millis(100 * HOUR);
        assert_eq!(history.of(1, now).unwrap(), Track::default());
        for (at, count) in [
            (100 * HOUR - DAY - MINUTE, 1),
            (100 * HOUR - DAY, 2),
            (100 * HOUR - MINUTE, 3),
        ] {
            history.keep(&Point(at, one(1, count))).unwrap();
        }
        let track = history.of(1, now).unwrap();
        let day = [(76 * HOUR, 2), (100 * HOUR - MINUTE, 3)];
        assert_eq!(reads(&track), day);
        assert_eq!((track.writes, track.bytes), (vec![1, 1], vec![10, 10]));
        assert_eq!(history.of(2, now).unwrap(), Track::default());
        history.keep(&Point(100 * HOUR, one(1, 4))).unwrap();
        let left = history.files().unwrap().into_keys().collect::<Vec<_>>();
        assert_eq!(left, [76, 99, 100], "the hour a day before is needed yet");
    }

    #[test]
    fn a_torn_line_spoils_no_other() {
        let dir = tempfile::tempdir().unwrap();
        let history = History::at(dir.path().to_path_buf());
        history.keep(&Point(HOUR, one(1, 1))).unwrap();
        let path = dir.path().join("1");
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(b"\n[3660000,{\"1\":[").unwrap();
        history.keep(&Point(HOUR + 2 * MINUTE, one(1, 2))).unwrap();
        fs::write(dir.path().join("other"), "[1,{}]").unwrap();
        let track = history.of(1, Deadline::from_millis(2 * HOUR)).unwrap();
        assert_eq!(reads(&track), [(HOUR, 1), (HOUR + 2 * MINUTE, 2)]);
    }
}
