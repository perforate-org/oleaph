//! The latest page of a copy, with those it follows.

use std::collections::BTreeSet;
use std::io;
use std::sync::Arc;

use oleaph_client::ChunkName;
use oleaph_objects::{BucketName, Moment, ObjectKey};

use crate::page::name::{FileName, PageName};
use crate::page::state::State;
use crate::page::{Object, Page, Placement};
use crate::place::Shelf;
use crate::sealed::bundle::loose;

/// How long a copy of a bucket that does not change goes without a page: a
/// day, in milliseconds.
const QUIET: u64 = 86_400_000;

/// How long pages follow one that says it all: 30 days, in milliseconds. While
/// one does, all that they go back to stays at the place, whatever the bucket
/// holds.
const FOLLOWED: u64 = 30 * QUIET;

/// How many pages follow one that says it all, at most.
const FOLLOWING: usize = 1000;

/// What a copy holds.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Holds {
    /// The namespace of the bucket it is of.
    pub namespace: String,
    /// The bucket.
    pub bucket: BucketName,
    /// When the bucket was made: another of the same name is another bucket.
    pub created: Moment,
    /// The moment it is of.
    pub through: Moment,
    /// How many objects it holds.
    pub objects: u64,
    /// How many bytes their bodies have.
    pub bytes: u64,
    /// The objects whose bodies could not be read then.
    pub lacking: Vec<ObjectKey>,
}

/// A page, and what it says together with those it follows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Head {
    name: PageName,
    state: State,
    /// How many bytes the page that says it all takes, and those that follow
    /// it.
    whole: u64,
    since: u64,
    /// The pages it follows, from the one that says it all on.
    chain: Vec<PageName>,
}

impl Head {
    /// The head that the page `name` is, which follows `before` unless it says
    /// it all.
    pub(crate) fn after(before: Option<Self>, name: PageName, page: Page) -> Self {
        let len = name.file().len();
        let before = before.filter(|_| page.parent.is_some());
        let Some(mut before) = before else {
            return Self {
                name,
                state: State::after(None, page),
                whole: len,
                since: 0,
                chain: Vec::new(),
            };
        };
        before.chain.push(before.name);
        Self {
            name,
            state: State::after(Some(before.state), page),
            whole: before.whole,
            since: before.since.saturating_add(len),
            chain: before.chain,
        }
    }

    /// The page.
    pub(crate) const fn name(&self) -> PageName {
        self.name
    }

    /// The object at `key`, if the copy holds one.
    pub(crate) fn object(&self, key: &ObjectKey) -> Option<&Arc<Object>> {
        self.state.objects.get(key)
    }

    /// The objects the copy holds, in order.
    pub(crate) fn objects(&self) -> impl Iterator<Item = (&ObjectKey, &Arc<Object>)> {
        self.state.objects.iter()
    }

    /// The objects whose bodies could not be read then.
    pub(crate) fn lacking(&self) -> impl Iterator<Item = &ObjectKey> {
        self.state.lacking.iter()
    }

    /// Where the chunk `name` lies.
    pub(crate) fn placed(&self, name: &ChunkName) -> Option<Placement> {
        self.state.placed.get(name).copied()
    }

    /// Where each chunk lies.
    pub(crate) fn chunks(&self) -> impl Iterator<Item = (ChunkName, Placement)> {
        let placed = self.state.placed.iter();
        placed.map(|(name, placed)| (*name, *placed))
    }

    /// What the copy holds, in short.
    pub(crate) fn holds(&self) -> Holds {
        let state = &self.state;
        Holds {
            namespace: state.of.namespace.clone(),
            bucket: state.of.bucket.clone(),
            created: state.of.created,
            through: state.through,
            objects: u64::try_from(state.objects.len()).unwrap_or(u64::MAX),
            bytes: state.bytes(),
            lacking: self.lacking().cloned().collect(),
        }
    }

    /// The page that has a copy whose head is `before` hold `state`: `None`
    /// when it does already, and says so of late.
    pub(crate) fn next(before: Option<&Self>, mut state: State) -> Option<Page> {
        let Some(before) = before else {
            return Some(state.whole());
        };
        let then = before.state.through.millis();
        state.through = state
            .through
            .max(Moment::from_millis(then.saturating_add(1)));
        let page = state.since(before.name, &before.state);
        let is_same = page.objects.is_empty()
            && page.placed.is_empty()
            && state.lacking == before.state.lacking;
        if is_same && state.through.millis().saturating_sub(then) < QUIET {
            None
        } else if before.ends(state.through) {
            Some(state.whole())
        } else {
            Some(page)
        }
    }

    /// Whether a page put at `now` is to say it all: those that follow take
    /// more than it would, are many to read one after the other, or have
    /// followed for long.
    fn ends(&self, now: Moment) -> bool {
        let first = self.chain.first().unwrap_or(&self.name).through();
        self.since > self.whole
            || self.chain.len() >= FOLLOWING
            || now.millis().saturating_sub(first.millis()) >= FOLLOWED
    }

    /// The bundles whose chunks are to be packed anew by a page put at `now`:
    /// none, unless that is to say it all, as the pages before it need them.
    pub(crate) fn loose(&self, now: Moment) -> BTreeSet<FileName> {
        if !self.ends(now) {
            return BTreeSet::new();
        }
        let objects = self.state.objects.values();
        let chunks: BTreeSet<_> = objects.flat_map(|object| object.chunks()).collect();
        loose(chunks.iter().filter_map(|chunk| self.placed(chunk)))
    }

    /// The latest at `shelf` that is of `until` or before, if there is one.
    /// `known` is one read there before, which counts while all it goes back to
    /// is there.
    pub(crate) fn find(
        shelf: &Shelf,
        known: Option<&Arc<Self>>,
        until: Option<Moment>,
    ) -> io::Result<Option<Arc<Self>>> {
        let is_there = |name: &PageName| shelf.pages.contains(name);
        let known = known.filter(|known| known.chain.iter().all(is_there));
        let of_then = |name: &&PageName| until.is_none_or(|until| name.through() <= until);
        for name in shelf.pages.iter().rev().filter(of_then) {
            if let Some(known) = known.filter(|known| known.name == *name) {
                return Ok(Some(Arc::clone(known)));
            }
            match Self::read(shelf, *name, known) {
                Ok(Some(head)) => return Ok(Some(Arc::new(head))),
                Ok(None) => {}
                // One before it may be whole.
                Err(error) if error.kind() == io::ErrorKind::InvalidData => {}
                Err(error) => return Err(error),
            }
        }
        Ok(None)
    }

    /// The page `last` at `shelf` with those it follows: `None` when one is
    /// gone.
    fn read(shelf: &Shelf, last: PageName, known: Option<&Arc<Self>>) -> io::Result<Option<Self>> {
        let mut pages = Vec::new();
        let mut next = Some(last);
        let mut head = None;
        while let Some(name) = next {
            if let Some(known) = known.filter(|known| known.name == name) {
                head = Some(Self::clone(known));
                break;
            }
            let Some(page) = shelf.page(&name)? else {
                return Ok(None);
            };
            next = page.parent;
            pages.push((name, page));
        }
        let pages = pages.into_iter().rev();
        Ok(pages.fold(head, |head, (name, page)| {
            Some(Self::after(head, name, page))
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Arc;

    use oleaph_client::ChunkName;
    use oleaph_objects::{ETag, Moment};
    use proptest::prelude::*;

    use super::{FOLLOWED, FOLLOWING, Head, QUIET};
    use crate::page::name::{FileName, PageName};
    use crate::page::state::State;
    use crate::page::{Identity, Laid, Object, Page, Placement};

    /// Objects by key, each of a chunk that `chunk` tells from others.
    fn state(through: u64, objects: &BTreeMap<u8, u8>, lacking: &[u8]) -> State {
        let key = |key: u8| format!("key-{key}").parse().unwrap();
        let chunk = |chunk: u8| ChunkName::of(&[chunk]);
        let object = |body: u8| Object {
            size: 1,
            content_type: String::new(),
            etag: ETag::of(&[body]),
            metadata: Vec::new(),
            created: Moment::from_millis(0),
            laid: Laid::Whole(vec![chunk(body)]),
        };
        let bundle = FileName::of([0; 16], &[]);
        let placed = |at: u8| Placement {
            bundle,
            at: at.into(),
            len: 1,
        };
        State {
            of: Identity {
                namespace: "app".to_owned(),
                bucket: "photos".parse().unwrap(),
                created: Moment::from_millis(0),
            },
            through: Moment::from_millis(through),
            objects: objects
                .iter()
                .map(|(at, body)| (key(*at), Arc::new(object(*body))))
                .collect(),
            placed: objects
                .values()
                .map(|body| (chunk(*body), placed(*body)))
                .collect(),
            lacking: lacking.iter().map(|at| key(*at)).collect(),
        }
    }

    /// The head once `page`, whose file has `len` bytes, was put.
    fn put(before: Option<Head>, page: Page, len: usize) -> Head {
        let name = PageName::new(page.through, FileName::of([1; 16], &vec![0; len]));
        Head::after(before, name, page)
    }

    fn start(objects: &BTreeMap<u8, u8>) -> Head {
        put(
            None,
            Head::next(None, state(1000, objects, &[])).unwrap(),
            100,
        )
    }

    proptest! {
        #[test]
        fn pages_say_what_the_copy_holds(
            states: Vec<(BTreeMap<u8, u8>, Vec<u8>)>,
            len in 1_usize..200,
        ) {
            let mut head: Option<Head> = None;
            for (at, (objects, lacking)) in (0..).zip(states) {
                let state = state(at, &objects, &lacking);
                if let Some(page) = Head::next(head.as_ref(), state.clone()) {
                    prop_assert!(head.as_ref().is_none_or(|head| head.name().through() < page.through));
                    head = Some(put(head, page, len));
                }
                let head = head.as_ref().unwrap();
                prop_assert_eq!(&head.state.objects, &state.objects);
                prop_assert_eq!(&head.state.lacking, &state.lacking);
                let placed: BTreeMap<_, _> = head.chunks().collect();
                prop_assert!(state.placed.iter().all(|(chunk, there)| placed.get(chunk) == Some(there)));
            }
        }
    }

    #[test]
    fn a_page_says_nothing_changed_once_a_day() {
        let objects = BTreeMap::from([(1, 1)]);
        let head = start(&objects);
        let next = |state| Head::next(Some(&head), state);
        assert_eq!(next(state(1000 + QUIET - 1, &objects, &[])), None);
        assert!(next(state(1000 + QUIET, &objects, &[])).is_some());
        assert!(next(state(1001, &objects, &[2])).is_some());
        assert!(next(state(1001, &BTreeMap::new(), &[])).is_some());
        let mut moved = state(1001, &objects, &[]);
        for placed in moved.placed.values_mut() {
            placed.at = 7;
        }
        let page = next(moved).unwrap();
        assert_eq!((page.objects.len(), page.placed.len()), (0, 1));
    }

    #[test]
    fn the_clock_may_run_behind() {
        let page = Head::next(
            Some(&start(&BTreeMap::new())),
            state(5, &[(1, 1)].into(), &[]),
        );
        assert_eq!(page.unwrap().through, Moment::from_millis(1001));
    }

    #[test]
    fn a_page_says_it_all_once_the_others_are_long_or_many() {
        let next = |head: &Head, body| {
            let then = head.name().through().millis() + 1;
            Head::next(Some(head), state(then, &[(1, body)].into(), &[])).unwrap()
        };
        let mut head = start(&BTreeMap::new());
        for body in 1..=5 {
            let page = next(&head, body);
            assert!(page.parent.is_some(), "{body}: they take {}", head.since);
            head = put(Some(head), page, 25);
        }
        let page = next(&head, 6);
        assert_eq!((page.parent, page.objects.len()), (None, 1));
        let mut head = put(Some(head), page, 100);
        assert_eq!((head.since, head.chain.len()), (0, 0));

        for count in 0..FOLLOWING {
            let short = next(&head, u8::from(count % 2 == 0));
            assert!(short.parent.is_some());
            head = put(Some(head), short, 0);
        }
        assert_eq!(next(&head, 9).parent, None);
    }

    #[test]
    fn pages_follow_one_for_30_days() {
        let objects = BTreeMap::from([(1, 1)]);
        let day = |day: u64| state(1000 + day * QUIET, &objects, &[]);
        let mut head = start(&objects);
        for now in 1..30 {
            let page = Head::next(Some(&head), day(now)).unwrap();
            assert!(page.parent.is_some(), "{now}");
            head = put(Some(head), page, 0);
        }
        let ends = 1000 + FOLLOWED;
        assert!(!head.ends(Moment::from_millis(ends - 1)));
        assert!(head.ends(Moment::from_millis(ends)));
        assert_eq!(Head::next(Some(&head), day(30)).unwrap().parent, None);
    }

    #[test]
    fn bundles_are_loose_only_as_a_page_is_to_say_it_all() {
        let mut state = state(1000, &[(1, 1), (2, 2)].into(), &[]);
        let bundles = [1, 2].map(|id| FileName::of([id; 16], &[]));
        for (placed, bundle) in state.placed.values_mut().zip(bundles) {
            placed.bundle = bundle;
        }
        // What no object needs weighs nothing.
        let unneeded = Placement {
            bundle: FileName::of([3; 16], &[]),
            at: 0,
            len: 1,
        };
        state.placed.extend([(ChunkName::of(&[3]), unneeded)]);
        let head = put(None, state.whole(), 100);
        let at = |now| head.loose(Moment::from_millis(1000 + now));
        assert_eq!(at(FOLLOWED - 1), BTreeSet::new());
        assert_eq!(at(FOLLOWED), bundles.into());
    }

    #[test]
    fn a_head_tells_what_the_copy_holds() {
        let page = Head::next(None, state(9, &[(1, 1), (2, 1)].into(), &[3])).unwrap();
        let head = put(None, page, 1);
        let holds = head.holds();
        assert_eq!((holds.objects, holds.bytes), (2, 2));
        assert_eq!(holds.through, Moment::from_millis(9));
        assert_eq!(holds.lacking, head.lacking().cloned().collect::<Vec<_>>());
        let keys: BTreeSet<_> = head.objects().map(|(key, _)| key.to_string()).collect();
        assert_eq!(keys, ["key-1".to_owned(), "key-2".to_owned()].into());
    }
}
