use std::path::Path;

use oleaph_graph::{Deed, GlobalVertexId};
use oleaph_storage::{Deadline, Lifetime, Version};
use proptest::prelude::*;

use super::{Act, Entry, FILES, Feed, Look};

fn moment(nanos: u64) -> Deadline {
    Deadline::from_nanos(nanos)
}

fn entry(version: u64, at: u64) -> Entry {
    let act = Act::Removed(vec![0; 40]);
    Entry::new(Version::new(version), moment(at), vec![act])
}

fn open(dir: &Path, version: u64, since: u64) -> Feed {
    open_in(dir, (version, since), 200)
}

fn open_in(dir: &Path, (version, since): (u64, u64), size: u64) -> Feed {
    let state = (Version::new(version), moment(since));
    Feed::open_in(dir.to_owned(), state, size).unwrap()
}

/// The versions read after `after` up to `until`, and the moment to go on
/// after; or since when it knows any, never if its files fail it.
fn read(feed: &mut Feed, after: u64, until: u64, most: usize) -> Result<(Vec<u64>, u64), u64> {
    let look = feed.look(moment(after), moment(until));
    let look = look.map_err(|_unwritten| u64::MAX)?;
    let found = look.map_err(|forgotten| forgotten.since().nanos())?;
    Ok(versions(found, most))
}

fn versions(look: Look, most: usize) -> (Vec<u64>, u64) {
    let changes = look.read(most).unwrap();
    let versions = changes.entries.iter().map(|entry| entry.version.get());
    (versions.collect(), changes.until.nanos())
}

#[test]
fn a_change_is_read_as_it_was_noted() {
    let dir = tempfile::tempdir().unwrap();
    let mut feed = open(dir.path(), 0, 0);
    let put = |lifetime| Act::Put {
        key: b"key".to_vec(),
        value: b"value".to_vec(),
        lifetime,
    };
    let vertex = GlobalVertexId::from_bits(3).unwrap();
    let acts = vec![
        put(Lifetime::Lasting),
        put(Lifetime::Until(moment(9))),
        Act::Removed(b"other".to_vec()),
        Act::Graph(Deed::Gone(vertex)),
    ];
    let noted = Entry::new(Version::new(1), moment(5), acts);
    feed.note(noted.clone(), moment(5)).unwrap();
    let look = feed.look(moment(0), moment(7)).unwrap().unwrap();
    let changes = look.read(99).unwrap();
    assert_eq!((changes.entries, changes.until), (vec![noted], moment(7)));
}

#[test]
fn what_commits_at_one_moment_is_read_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut feed = open(dir.path(), 0, 0);
    for (version, at) in [(1, 5), (2, 5), (3, 6)] {
        feed.note(entry(version, at), moment(at)).unwrap();
    }
    assert_eq!(read(&mut feed, 0, 9, 1), Ok((vec![1, 2], 5)));
    assert_eq!(read(&mut feed, 5, 9, 1), Ok((vec![3], 6)));
    assert_eq!(read(&mut feed, 6, 9, 1), Ok((vec![], 9)));
}

#[test]
fn changes_wait_to_be_written_together() {
    let dir = tempfile::tempdir().unwrap();
    // Up to a 64th of it wait.
    let mut feed = open_in(dir.path(), (0, 0), 64 * 200);
    drop(feed.flusher().unwrap());
    let written = |of: &Feed| of.files.next_lsn().get();
    let begun = written(&feed);
    feed.note(entry(1, 1), moment(1)).unwrap();
    assert_eq!(written(&feed), begun);
    assert_eq!(read(&mut feed, 0, 9, 99), Ok((vec![1], 9)));
    assert_eq!(written(&feed), begun + 1, "who looks finds them all");
    for version in 2..=9 {
        feed.note(entry(version, version), moment(version)).unwrap();
    }
    let on = written(&feed) - begun;
    assert!((2..9).contains(&on), "{on} without being asked for");
    feed.sync(Version::new(9), moment(9)).unwrap();
    assert_eq!(written(&feed), begun + 9);
}

#[test]
fn a_state_that_went_on_without_it_begins_it_anew() {
    let dir = tempfile::tempdir().unwrap();
    let mut feed = open(dir.path(), 0, 0);
    feed.note(entry(1, 5), moment(5)).unwrap();
    // Nothing was changed from there to the third.
    feed.sync(Version::new(3), moment(6)).unwrap();
    drop(feed);
    let mut known = open(dir.path(), 3, 6);
    assert_eq!(read(&mut known, 0, 9, 99), Ok((vec![1], 9)));
    drop(known);
    let mut anew = open(dir.path(), 4, 8);
    assert_eq!(
        read(&mut anew, 7, 9, 99),
        Err(8),
        "what the fourth did is lost"
    );
    assert_eq!(read(&mut anew, 8, 9, 99), Ok((vec![], 9)));
}

#[test]
fn no_more_files_are_kept_than_there_is_room_for() {
    let dir = tempfile::tempdir().unwrap();
    let mut feed = open(dir.path(), 0, 0);
    for version in 1..400 {
        feed.note(entry(version, version), moment(version)).unwrap();
    }
    feed.forget(moment(0)).unwrap();
    assert_eq!(feed.files.starts().count(), FILES);
    let since = read(&mut feed, 0, 400, usize::MAX).unwrap_err();
    let (versions, _) = read(&mut feed, since, 400, usize::MAX).unwrap();
    assert_eq!(versions, (since + 1..400).collect::<Vec<_>>());
}

#[test]
fn what_is_forgotten_while_it_is_read_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let mut feed = open(dir.path(), 0, 0);
    for version in 1..20 {
        feed.note(entry(version, version), moment(version)).unwrap();
    }
    let look = feed.look(moment(0), moment(19)).unwrap().unwrap();
    feed.forget(moment(15)).unwrap();
    assert!(look.read(usize::MAX).unwrap_err().is_gone());
    assert!(
        read(&mut feed, 0, 19, 1).is_err(),
        "as it says when asked again"
    );
}

/// Something that happens to a replica and what it keeps.
#[derive(Debug, Clone)]
enum Step {
    /// The clock goes on by so much, and a version commits so long before it.
    Note(u64, u64),
    /// The state is stored.
    Store,
    /// It starts again from the state it stored last.
    Crash,
    /// It forgets what is so much older than its clock.
    Forget(u64),
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        6 => (0_u64..4, prop_oneof![3 => Just(0_u64), 1 => 1_u64..6])
            .prop_map(|(on, late)| Step::Note(on, late)),
        1 => Just(Step::Store),
        1 => Just(Step::Crash),
        1 => (0_u64..30).prop_map(Step::Forget),
    ]
}

proptest! {
    /// Whatever it is asked for, it tells all that committed then, or that it
    /// forgot some: page by page as well as at once.
    #[test]
    fn nothing_is_missed(
        steps in proptest::collection::vec(step(), 1..60),
        asks in proptest::collection::vec((0_u64..120, 0_u64..120, 1_usize..300), 1..8),
        size in prop_oneof![Just(200_u64), Just(20_000)],
    ) {
        let dir = tempfile::tempdir().unwrap();
        let mut feed = open_in(dir.path(), (0, 0), size);
        // The clock at each version, and when it committed.
        let mut all: Vec<(u64, u64)> = Vec::new();
        let mut stored = (0_u64, 0_u64);
        let mut forgot = 0;
        for step in steps {
            let clock = all.last().map_or(0, |(clock, _)| *clock);
            let newest = u64::try_from(all.len()).unwrap();
            match step {
                Step::Note(on, late) => {
                    let ticked = clock.saturating_add(on).saturating_add(1);
                    let at = ticked.saturating_sub(late).max(1);
                    all.push((ticked, at));
                    let entry = entry(newest.saturating_add(1), at);
                    feed.note(entry, moment(ticked)).unwrap();
                }
                Step::Store => {
                    feed.sync(Version::new(newest), moment(clock)).unwrap();
                    stored = (newest, clock);
                }
                Step::Crash => {
                    drop(feed);
                    feed = open_in(dir.path(), stored, size);
                    let noted = usize::try_from(stored.0).unwrap();
                    for (version, (then, at)) in (1..).zip(&all).skip(noted) {
                        feed.note(entry(version, *at), moment(*then)).unwrap();
                    }
                }
                Step::Forget(age) => {
                    let before = clock.saturating_sub(age);
                    feed.forget(moment(before)).unwrap();
                    forgot = forgot.max(before);
                }
            }
        }
        for (after, until, most) in asks {
            let until = until.max(after);
            let mut expected: Vec<_> = { (1_u64..).zip(&all) }
                .filter(|(_, (_, at))| after < *at && *at <= until)
                .map(|(version, (_, at))| (*at, version))
                .collect();
            expected.sort_unstable();
            let (mut found, mut from) = (Vec::new(), after);
            loop {
                match read(&mut feed, from, until, most) {
                    Err(since) => {
                        prop_assert!(after < since && since <= forgot, "{since} {forgot}");
                        break;
                    }
                    Ok((versions, on)) => {
                        found.extend(versions);
                        from = on;
                    }
                }
                if from == until {
                    let expected: Vec<_> = expected.iter().map(|(_, version)| *version).collect();
                    prop_assert_eq!(&found, &expected);
                    break;
                }
            }
        }
    }
}
