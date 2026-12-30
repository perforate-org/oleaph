use std::collections::BTreeSet;

use oleaph_changes::{Author, Change};
use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::Transaction as _;
use oleaph_data::Format;
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{
    Debut, Digest, Edition, End, Install, KvState, Manifest, Span, Spans, Start, WriteBatch,
    Writing,
};
use proptest::prelude::*;

use super::looked::{Far, Left, Look, Looked, all, keep};
use super::{DATA, Data, Goal, Migration, Misfit, hear, know, migration, overtaken};
use crate::apps::data::starting::{Came, Started, settle};
use crate::apps::history::Act;
use crate::apps::rollouts::{self, Rolling};
use crate::apps::tests::{Applying, recording, shop};
use crate::apps::{Apps, Turned, history, named_key, record_version, switch_version};
use crate::registry::{Registry, space_key};
use crate::space::{Assurance, Space, SpaceName};

const GAMES: SpaceId = SpaceId::new(2);

/// The versions of `specs/shapes`, and the formats that each says it knows.
/// `ONE` knows the first only, `TWO` both and can write both. `RASH` is `TWO`
/// without the way back, and `THREE` dropped the first.
const ONE: &str = "one";
const TWO: &str = "two";
const RASH: &str = "rash";
const THREE: &str = "three";
/// Others that know what `ONE` and `TWO` do.
const ONE_TOO: &str = "one too";
const TWO_TOO: &str = "two too";

const fn says(version: &str) -> &'static str {
    match version.as_bytes() {
        b"two" | b"two too" => "map 75 1 2\nsettled 1\n",
        b"rash" => "map 75 1 2!\nsettled 1\n",
        b"three" => "map 75 2 3\nsettled 1\n",
        _ => "settled 1\n",
    }
}

fn format(number: u32) -> Format {
    Format::new(number)
}

fn digest(version: &str) -> Digest {
    Digest::component(version.as_bytes())
}

fn act() -> Act {
    Act::new(Author::Operator, 7)
}

/// The meta shard's records, and the shards of the space, each with the keys
/// that it holds.
struct Region {
    kv: KvState,
}

/// All of the shop's keys, those before `m`, and the others.
fn keys(which: &str) -> Spans {
    let at = [shop().area(), b"m".to_vec()].concat();
    let before = Span::new(Vec::new(), End::Before(at.clone())).unwrap();
    let after = Span::new(at, End::Unbounded).unwrap();
    match which {
        "first" => shop().keys().within(&Spans::from(before)),
        "second" => shop().keys().within(&Spans::from(after)),
        _ => shop().keys(),
    }
}

impl Region {
    /// One where the shop runs `version`, set up.
    fn with(version: &str) -> Self {
        let mut region = Self {
            kv: KvState::default(),
        };
        assert_eq!(region.puts(version, Debut::Live), Turned::Made);
        region.comes(1, Came::Up);
        region
    }

    fn comes(&mut self, number: u64, came: Came) {
        let said = Started::new((GAMES, shop()), number, came);
        assert!(settle(&mut Applying::new(&mut self.kv), &said).unwrap());
    }

    fn puts(&mut self, version: &str, debut: Debut) -> Turned {
        let mut txn = Applying::new(&mut self.kv);
        let (manifest, _) = Manifest::of(version.as_bytes());
        know(&mut txn, digest(version), &says(version).parse().unwrap());
        record_version(&mut txn, (GAMES, &shop()), (&manifest, debut), &act()).unwrap()
    }

    fn deploys(&mut self, version: &str) -> Turned {
        self.puts(version, Debut::Live)
    }

    fn switches(&mut self, version: &str) -> Turned {
        let mut txn = Applying::new(&mut self.kv);
        switch_version(&mut txn, (GAMES, &shop()), digest(version), &act()).unwrap()
    }

    /// Has some people get `version`, which it keeps, first: `expected` comes of
    /// that.
    fn begins(&mut self, version: &str, expected: Result<(), Misfit>) {
        let mut txn = Applying::new(&mut self.kv);
        let plan = "5% 1m".parse().unwrap();
        let begun = (digest(version), &plan);
        let done = rollouts::begin(&mut txn, (GAMES, &shop()), begun, &act()).unwrap();
        assert_eq!(done, expected, "{version}");
    }

    /// Does what `steering` says with the one that some people get.
    fn steers(&mut self, steering: &str) {
        let mut txn = Applying::new(&mut self.kv);
        let space = Space::new(GAMES, Assurance::Cft);
        let steering = steering.parse().unwrap();
        let rolling = rollouts::steer(&mut txn, (space, &shop()), &steering, &act());
        assert!(matches!(rolling, Ok(Rolling::Settled(..))), "{rolling:?}");
    }

    fn candidate(&self) -> Option<Digest> {
        let apps = self.apps();
        let (_, editions) = apps.of(GAMES).next()?;
        editions.candidate().map(|candidate| candidate.digest())
    }

    fn apps(&self) -> Apps {
        Apps::read(&self.kv, Ok).unwrap()
    }

    fn writing(&self) -> Writing {
        let apps = self.apps();
        let (_, editions) = apps.of(GAMES).next().unwrap();
        editions.writing()
    }

    fn live(&self) -> Digest {
        self.apps().of(GAMES).next().unwrap().1.live()
    }

    fn told(&mut self) -> Migration {
        let read = migration(&mut Applying::new(&mut self.kv), (GAMES, &shop()));
        read.unwrap().unwrap()
    }

    /// Asserts how far each shard is that said anything.
    #[track_caller]
    fn assert_far(&mut self, expected: &[Far<'_>]) {
        let told = self.told();
        let far: Vec<_> = told.shards().map(|(_, far)| far).collect();
        assert_eq!(far, expected);
    }

    fn present(&mut self) -> Vec<u32> {
        self.told().data.present().map(Format::get).collect()
    }

    /// The shard `which` says that it goes by `writing`, with `left`.
    fn says(&mut self, which: &str, writing: Writing, left: Left) -> bool {
        let shard = ShardId::new(if which == "second" { 6 } else { 5 });
        let look = Look::new(writing, keys(which), left);
        let looked = Looked::new((GAMES, shop()), shard, look);
        hear(&mut Applying::new(&mut self.kv), &looked).unwrap()
    }

    /// The shard `which` took the records of now, and has values left if they
    /// changed the format since it said so last.
    fn hears(&mut self, which: &str, left: Left) -> bool {
        self.says(which, self.writing(), left)
    }

    /// The one shard ran `two`, and the format changed.
    fn changed() -> Self {
        let mut region = Self::with(ONE);
        assert_eq!(region.deploys(TWO), Turned::Made);
        assert_eq!(region.writing().format(), format(1), "the one of before");
        assert_eq!(region.present(), [1]);
        assert!(region.hears("all", Left::Nothing));
        assert_eq!(region.writing().format(), format(2));
        assert_eq!(region.present(), [1, 2]);
        region
    }

    /// The same, and all is rewritten.
    fn rewritten() -> Self {
        let mut region = Self::changed();
        assert!(region.hears("all", Left::Some));
        assert_eq!(region.present(), [1, 2]);
        assert!(region.hears("all", Left::Nothing));
        assert_eq!(region.present(), [2]);
        region
    }
}

fn unread(number: u32) -> Turned {
    Turned::Misfit(Misfit::Unreadable(format(number)))
}

#[test]
fn a_change_ends_once_all_is_rewritten_and_the_next_version_drops_the_old_format() {
    let mut region = Region::rewritten();
    assert_eq!(region.apps().changing(GAMES).count(), 0, "it is over");
    assert_eq!(region.told().shards().count(), 0);
    let changed = region.writing();
    assert!(!region.hears("all", Left::Nothing), "nobody waits for that");
    assert_eq!(region.writing(), changed);
    assert_eq!(region.deploys(THREE), Turned::Made);
    assert_eq!(region.told().data.goal(), Some(format(3)));
}

#[test]
fn an_unfinished_change_keeps_the_old_format() {
    let mut region = Region::changed();
    let before = region.writing();
    assert_eq!(region.deploys(THREE), unread(1));
    assert_eq!(region.puts(THREE, Debut::Trial), unread(1));
    assert_eq!((region.live(), region.writing()), (digest(TWO), before));
    // What a shard said before it had the change does not end it.
    assert!(region.says("all", Writing::FIRST, Left::Nothing));
    assert!(region.hears("all", Left::Stopped("no name".into())));
    assert_eq!(region.present(), [1, 2]);
    let told = region.told();
    let far = told.shards().next();
    assert_eq!(far, Some((ShardId::new(5), Far::Stopped("no name"))));
}

//= docs/apps.md#change-the-data-an-app-keeps
//# While the version before may still run on a shard, the new one writes with
//# `down`, so that both can read all that is there.
#[test]
fn the_format_waits_for_every_shard() {
    let mut region = Region::with(ONE);
    let before = region.writing();
    assert_eq!(region.deploys(TWO), Turned::Made);
    assert!(region.hears("first", Left::Nothing));
    assert!(
        region.says("second", before, Left::Nothing),
        "one of before"
    );
    assert_eq!(region.writing().format(), format(1));
    assert_eq!(region.apps().changing(GAMES).count(), 1);
    region.assert_far(&[Far::Done, Far::Behind]);
    assert!(region.hears("second", Left::Nothing));
    assert_eq!(region.writing().format(), format(2));
    assert!(region.hears("second", Left::Some));
    // The first has yet to say.
    region.assert_far(&[Far::Rewriting]);
    assert!(region.hears("first", Left::Nothing));
    assert_eq!(region.present(), [1, 2], "the second has some left");
    assert!(!region.hears("first", Left::Nothing), "it said so");
    assert!(region.hears("second", Left::Nothing));
    assert_eq!(region.present(), [2]);
}

#[test]
fn a_cluster_that_starts_again_goes_by_the_shard_that_is_ahead() {
    let mut region = Region::with(ONE);
    assert_eq!(region.deploys(TWO), Turned::Made);
    let behind = region.kv.clone();
    let first = region.apps();
    assert!(region.hears("all", Left::Nothing));
    let ahead = region.apps();
    let (name, stranger) = (shop(), "stranger".parse().unwrap());
    let of = |apps: &Apps| apps.of(GAMES).next().unwrap().1.clone();
    let (first, ahead) = (of(&first), of(&ahead));
    let kept = [
        (GAMES, &name, &ahead),
        (GAMES, &name, &first),
        (GAMES, &stranger, &ahead),
    ];
    let none = overtaken(&region.kv, kept).unwrap();
    assert_eq!(none, WriteBatch::new(), "the records are no later");

    // What the records say of its data may be older than that it has any.
    let mut before = Region { kv: behind.clone() };
    let unset = WriteBatch::new().delete(named_key(DATA, GAMES, &name));
    Applying::new(&mut before.kv).apply(unset);
    let righted = overtaken(&before.kv, kept).unwrap();
    Applying::new(&mut before.kv).apply(righted);
    assert_eq!(before.present(), [1, 2], "it wrote both since");

    let mut again = Region { kv: behind };
    let batch = overtaken(&again.kv, kept).unwrap();
    Applying::new(&mut again.kv).apply(batch);
    assert_eq!(again.apps().of(GAMES).count(), 1, "none that is not there");
    assert_eq!(again.writing(), ahead.writing());
    assert_eq!(again.present(), [1, 2], "the shard may have written it");
    assert!(again.hears("all", Left::Nothing));
    assert_eq!(again.present(), [2]);
}

#[test]
fn before_the_change_the_last_version_runs_again_at_once() {
    let mut region = Region::with(ONE);
    assert_eq!(region.deploys(TWO), Turned::Made);
    assert_eq!(region.switches(ONE), Turned::Made);
    assert_eq!(region.told().data.goal(), None);
    assert!(!region.hears("all", Left::Nothing));
    assert_eq!(region.writing().format(), format(1));
}

//= docs/apps.md#change-the-data-an-app-keeps
//# If the data is already in a format that the older version cannot read, the
//# shards first rewrite it with `down`, and then change the version.
#[test]
fn after_it_the_last_version_runs_once_all_is_written_back() {
    let mut region = Region::changed();
    assert!(region.hears("all", Left::Some));
    assert_eq!(region.switches(ONE), Turned::Returning(format(1)));
    let data = region.told().data;
    assert_eq!(data.back(), Some(Edition::of(digest(ONE))));
    assert_eq!(region.live(), digest(TWO), "it writes the data back");
    // Every shard runs it still, as this one said before: it says so again.
    assert_eq!(region.told().shards().count(), 0);
    assert!(region.hears("all", Left::Nothing));
    assert_eq!(region.writing().format(), format(1));
    assert!(region.hears("all", Left::Some));
    assert_eq!(region.live(), digest(TWO));
    assert!(region.hears("all", Left::Nothing));
    assert_eq!((region.live(), region.present()), (digest(ONE), vec![1]));
    assert_eq!(region.told().data.goal(), None);
    let mut txn = Applying::new(&mut region.kv);
    let told = history::read(&mut txn, GAMES, &shop()).unwrap();
    let last = told.iter().next().unwrap();
    assert_eq!((last.change(), last.at()), (&Change::Switched, 7));
    assert_eq!(last.version(), Edition::of(digest(ONE)));
    // What it writes then is rewritten in the next change.
    assert_eq!(region.switches(TWO), Turned::Made);
    assert!(region.hears("all", Left::Nothing));
    assert_eq!(region.present(), [1, 2]);
}

#[test]
fn going_back_is_given_up_for_the_version_that_runs() {
    let mut region = Region::rewritten();
    assert_eq!(region.switches(ONE), Turned::Returning(format(1)));
    assert_eq!(region.switches(TWO), Turned::Made);
    assert_eq!(region.told().data.goal(), None);
    // Halfway back, it comes to its newest format again.
    assert_eq!(region.switches(ONE), Turned::Returning(format(1)));
    assert!(region.hears("all", Left::Nothing));
    assert_eq!(region.writing().format(), format(1));
    assert_eq!(region.switches(TWO), Turned::Made);
    assert_eq!(region.told().data.goal(), Some(format(2)));
}

/// The registry with the records of `region`, whose space is named `games`.
fn registered(region: &mut Region) -> Registry {
    let name: SpaceName = "games".parse().unwrap();
    let mut space = Vec::new();
    Space::new(GAMES, Assurance::Cft)
        .encode(&mut space)
        .unwrap();
    Applying::new(&mut region.kv).put(space_key(&name), space);
    Registry::read(&region.kv).unwrap()
}

#[test]
fn a_registry_tells_which_apps_change_the_format_of_their_data() {
    let mut region = Region::changed();
    let changing = registered(&mut region);
    assert!(changing.changing(GAMES).eq([&shop()]));
    assert_eq!(changing.changing(SpaceId::DEFAULT).next(), None);

    let mut settled = Region::with(ONE);
    assert_eq!(registered(&mut settled).changing(GAMES).next(), None);
}

#[test]
fn what_is_said_of_an_app_is_not_said_of_that_of_another_space() {
    let mut kv = KvState::default();
    let mut txn = Applying::new(&mut kv);
    let elsewhere = SpaceId::new(3);
    let look = Look::new(Writing::FIRST, keys("all"), Left::Some);
    let looked = Looked::new((GAMES, shop()), ShardId::new(5), look.clone());
    assert!(keep(&mut txn, &looked).unwrap());
    assert_eq!(all(&mut txn, (elsewhere, &shop())).unwrap(), []);
    let said = [(ShardId::new(5), look)];
    assert_eq!(all(&mut txn, (GAMES, &shop())).unwrap(), said);
}

#[test]
fn whoever_asks_is_told_how_far_each_shard_is() {
    let mut region = Region::changed();
    assert!(region.says("first", region.writing(), Left::Some));
    assert_eq!(
        region.told().to_string(),
        "writes 2\nholds 1 2\ns5 rewrites"
    );

    let stopped = Left::Stopped("at `k`: no such field".into());
    assert_eq!(stopped.to_string(), "stopped at `k`: no such field");

    let mut waiting = Region::with(ONE);
    assert_eq!(waiting.deploys(TWO), Turned::Made);
    assert_eq!(
        waiting.told().to_string(),
        "writes 1\nholds 1\nnext 2, once every shard runs this version"
    );
}

#[test]
fn whoever_asked_is_told_which_format_does_not_fit() {
    for named in [Misfit::Unreadable, Misfit::Hasty, Misfit::Parting] {
        let misfit = named(format(7));
        let mut out = Vec::new();
        misfit.encode(&mut out);
        assert_eq!(Misfit::decode(&mut Reader::new(&out)), Ok(misfit));
    }
}

#[test]
fn only_a_version_that_is_put_or_on_its_way_back_changes_the_records() {
    let space = Space::new(GAMES, Assurance::Cft);
    let recorded = |turned: Turned| turned.of(space).is_recorded();
    assert!(recorded(Turned::Made));
    assert!(recorded(Turned::Returning(format(1))));
    assert!(!recorded(Turned::Unkept));
    assert!(!recorded(Turned::Misfit(Misfit::Unreadable(format(1)))));
}

//= docs/apps.md#change-the-data-an-app-keeps
//# installing it is refused at first, with a reason that names the format the data would leave.
#[test]
fn a_version_without_a_way_back_writes_its_format_at_once() {
    let mut region = Region::with(ONE);
    let before = (region.live(), region.writing());
    let parting = Turned::Misfit(Misfit::Parting(format(1)));
    assert_eq!(region.deploys(RASH), parting, "nobody said that");
    let other = Debut::Leaving(format(2));
    assert_eq!(region.puts(RASH, other), parting, "it is in the first");
    assert_eq!(region.puts(RASH, Debut::Trial), Turned::Made);
    assert_eq!(region.switches(RASH), parting);
    assert_eq!((region.live(), region.writing()), before);
    let leaving = Debut::Leaving(format(1));
    assert_eq!(region.puts(RASH, leaving), Turned::Made);
    let writing = region.writing();
    assert_eq!(writing.format(), format(2));
    assert_eq!(writing.changed(), writing.stamp());
    assert_eq!(region.present(), [1, 2]);
    assert_eq!(region.switches(ONE), unread(2));
    assert!(region.hears("all", Left::Nothing));
    assert_eq!(region.present(), [2]);
    assert_eq!(region.switches(ONE), unread(2), "nor is there one later");
}

#[test]
fn one_tried_changes_no_format() {
    let mut region = Region::with(ONE);
    let before = region.writing();
    assert_eq!(region.puts(TWO, Debut::Trial), Turned::Made);
    assert_eq!(region.writing(), before);
    assert_eq!(region.told().data.goal(), None);
    assert_eq!(region.puts(THREE, Debut::Trial), unread(1));
}

//= docs/apps.md#give-a-new-version-to-some-people-first
//# lack `down` cannot, and is refused here.
#[test]
fn some_people_get_first_what_writes_the_format_of_the_others() {
    let mut region = Region::with(ONE);
    assert_eq!(region.puts(RASH, Debut::Trial), Turned::Made);
    let hasty = Err(Misfit::Hasty(format(1)));
    region.begins(RASH, hasty);
    assert_eq!(region.candidate(), None);
    assert_eq!(region.puts(TWO, Debut::Trial), Turned::Made);
    region.begins(TWO, Ok(()));
    assert!(!region.hears("all", Left::Nothing), "the format stays");
    assert_eq!(region.writing().format(), format(1));

    region.steers("next 2 0");
    assert_eq!((region.live(), region.candidate()), (digest(TWO), None));
    assert_eq!(region.told().data.goal(), Some(format(2)));
    assert_eq!(region.writing().format(), format(1), "ask the shards");
    assert!(region.hears("all", Left::Nothing));
    assert_eq!(region.writing().format(), format(2));
}

//= docs/apps.md#give-a-new-version-to-some-people-first
//# The data goes on to the new format once everybody has the new version.
#[test]
fn a_change_waits_for_the_version_that_some_people_get() {
    let mut region = Region::with(ONE);
    assert_eq!(region.puts(ONE_TOO, Debut::Trial), Turned::Made);
    assert_eq!(region.deploys(TWO), Turned::Made);
    region.begins(ONE_TOO, Ok(()));
    let shared = region.writing();
    assert!(region.hears("all", Left::Nothing));
    assert_eq!(region.writing(), shared, "that one reads no other");
    region.steers("stop 3");
    assert_eq!(region.candidate(), None);
    assert!(region.says("all", shared, Left::Nothing));
    assert_eq!(region.writing().format(), format(1), "it runs there still");
    assert!(region.hears("all", Left::Nothing));
    assert_eq!(region.writing().format(), format(2));
}

#[test]
fn going_back_waits_for_it_too() {
    let mut region = Region::rewritten();
    assert_eq!(region.switches(ONE), Turned::Returning(format(1)));
    assert!(region.hears("all", Left::Nothing));
    assert!(region.hears("all", Left::Some));
    assert_eq!(region.puts(TWO_TOO, Debut::Trial), Turned::Made);
    region.begins(TWO_TOO, Ok(()));
    assert!(region.hears("all", Left::Nothing));
    assert_eq!((region.live(), region.present()), (digest(TWO), vec![1]));
    region.steers("stop 3");
    assert!(region.hears("all", Left::Nothing));
    assert_eq!(region.live(), digest(ONE));
}

#[test]
fn an_app_begins_in_the_newest_format() {
    let mut region = Region::with(TWO);
    assert_eq!(region.writing().format(), format(2));
    assert_eq!(region.writing().changed(), 0);
    assert_eq!(region.present(), [2]);
    assert_eq!(region.told().data.goal(), None);
}

#[test]
fn what_an_app_left_there_is_known_when_it_comes_again() {
    let mut region = Region::changed();
    let before = region.writing();
    recording(&mut region.kv, GAMES, &Install::Removal(shop()));
    assert_eq!(
        region.apps().changing(GAMES).count(),
        1,
        "some is in the first"
    );
    assert_eq!(region.deploys(ONE), unread(2));
    assert_eq!(region.deploys(TWO), Turned::Made);
    assert!(region.writing().stamp() > before.stamp());
    assert!(region.writing().changed() > 0, "all is looked at");
    assert_eq!(region.present(), [1, 2]);
    region.comes(2, Came::Up);
    assert!(region.hears("all", Left::Nothing));
    assert_eq!(region.present(), [2]);
    recording(&mut region.kv, GAMES, &Install::Removal(shop()));
    assert_eq!(region.deploys(TWO), Turned::Made);
    assert_eq!(region.writing().changed(), 0, "there is nothing to rewrite");
}

#[test]
fn an_app_that_never_was_set_up_left_nothing_there() {
    let mut region = Region {
        kv: KvState::default(),
    };
    assert_eq!(region.deploys(TWO), Turned::Made);
    region.comes(1, Came::Failed("no currency".into()));
    assert_eq!(region.deploys(ONE), Turned::Made);
    assert_eq!(region.writing().format(), format(1));
    // One that was replaced or removed first may have been.
    assert_eq!(region.deploys(TWO), Turned::Made);
    assert_eq!(region.present(), [1, 2]);
    recording(&mut region.kv, GAMES, &Install::Removal(shop()));
    assert_eq!(region.deploys(ONE), unread(2));
}

#[test]
fn one_removed_before_it_was_set_up_may_have_left_something() {
    let mut region = Region {
        kv: KvState::default(),
    };
    assert_eq!(region.deploys(TWO), Turned::Made);
    recording(&mut region.kv, GAMES, &Install::Removal(shop()));
    assert_eq!(region.deploys(ONE), unread(2));
    super::forget(&mut Applying::new(&mut region.kv), (GAMES, &shop())).unwrap();
    assert_eq!(region.deploys(ONE), Turned::Made);
    let start = region.apps().of(GAMES).next().unwrap().1.start();
    assert_eq!(start, Start::Starting(2));
}

#[test]
fn the_records_carry_the_changes_under_way() {
    let mut region = Region::changed();
    assert_eq!(region.switches(ONE), Turned::Returning(format(1)));
    let apps = region.apps();
    let mut encoded = Vec::new();
    apps.encode(&mut encoded).unwrap();
    let mut reader = Reader::new(&encoded);
    assert_eq!(Apps::decode(&mut reader, Ok), Ok(apps));
    assert!(reader.finish().is_ok());
}

#[test]
fn nothing_is_told_of_an_app_that_is_not_there() {
    let mut kv = KvState::default();
    let mut txn = Applying::new(&mut kv);
    assert_eq!(migration(&mut txn, (GAMES, &shop())).unwrap(), None);
    let look = Look::new(Writing::FIRST, keys("all"), Left::Nothing);
    let looked = Looked::new((GAMES, shop()), ShardId::new(5), look);
    assert!(!hear(&mut txn, &looked).unwrap());
    let all = txn.range(std::ops::Bound::Unbounded, std::ops::Bound::Unbounded);
    assert_eq!(all.unwrap(), []);
}

#[test]
fn what_is_out_of_order_or_missing_is_no_data() {
    let read = |bytes: &[&[u8]]| Data::decode(&mut Reader::new(&bytes.concat()));
    let (one, two) = (1_u32.to_le_bytes(), 2_u32.to_le_bytes());
    assert!(read(&[&two, &one, &two, &[0]]).is_ok());
    assert_eq!(read(&[&two, &two, &one, &[0]]), Err(DecodeError::Invalid));
    assert_eq!(read(&[&two, &one, &one, &[0]]), Err(DecodeError::Invalid));
    assert_eq!(read(&[&[0; 4], &[0]]), Err(DecodeError::Invalid));
    assert_eq!(read(&[&one, &[0; 4], &[0]]), Err(DecodeError::Invalid));
    assert_eq!(read(&[&one, &one, &[2]]), Err(DecodeError::Tag(2)));
    let look = [&[0; 16][..], &[0; 4], &[3]].concat();
    let look = Look::decode(&mut Reader::new(&look));
    assert_eq!(look, Err(DecodeError::Tag(3)));
}

pub(crate) fn misfits() -> impl Strategy<Value = Misfit> {
    let formats = || (1..9_u32).prop_map(format);
    prop_oneof![
        formats().prop_map(Misfit::Unreadable),
        formats().prop_map(Misfit::Hasty),
        formats().prop_map(Misfit::Parting),
    ]
}

fn data() -> impl Strategy<Value = Data> {
    let back = proptest::option::of(any::<u8>());
    let goals = proptest::option::of((1..9_u32, any::<u64>(), back));
    (proptest::collection::btree_set(1..9_u32, 1..4), goals).prop_map(|(present, goal)| Data {
        present: present.into_iter().map(format).collect::<BTreeSet<_>>(),
        goal: goal.map(|(to, since, seed)| Goal {
            format: format(to),
            since,
            back: seed.map(|seed| (Digest::component(&[seed]), act())),
        }),
    })
}

fn looks() -> impl Strategy<Value = Look> {
    let left = prop_oneof![
        Just(Left::Nothing),
        Just(Left::Some),
        ".{0,8}".prop_map(Left::Stopped),
    ];
    let which = prop_oneof![Just("all"), Just("first"), Just("second")];
    (which, left, 0..9_u64).prop_map(|(which, left, number)| {
        let writing = Writing::begun(format(1), number).switched(format(2));
        Look::new(writing.stamped(), keys(which), left)
    })
}

pub(crate) fn reports() -> impl Strategy<Value = Looked> {
    (any::<u32>(), any::<u64>(), looks()).prop_map(|(space, shard, look)| {
        let of = (SpaceId::new(space), shop());
        Looked::new(of, ShardId::new(shard), look)
    })
}

pub(crate) fn migrations() -> impl Strategy<Value = Migration> {
    let looks = proptest::collection::vec((any::<u64>(), looks()), 0..3);
    (1..9_u32, data(), looks).prop_map(|(writing, data, looks)| Migration {
        writing: Writing::begun(format(writing), 3).stamped(),
        data,
        looks: looks
            .into_iter()
            .map(|(shard, look)| (ShardId::new(shard), look))
            .collect(),
    })
}
