use std::ops::Bound;

use futures_util::FutureExt as _;
use oleaph_consensus::{NodeId, Replicated as _, Transaction as _};
use oleaph_shard::{Epoch, Shard, ShardId, SpaceId, Split};
use oleaph_storage::{
    AppName, Command, Deadline, Digest, Install, KvState, Revision, Sure as _, Version,
};

use super::{Archived, IMAGES, LEFT, Left, is_any_left, restarted};
use crate::alone::Alone;
use crate::apps::bodies::{Module, carried, module};
use crate::apps::data::know;
use crate::nodes::image::ImageReport;
use crate::space::SpaceName;
use crate::{
    Announcement, Came, Installing, Placement, Reported, Started, announce, create, discard,
    install, started,
};

/// A meta shard, whose one other shard is the first.
struct Records(Alone);

impl Records {
    fn new() -> Self {
        Self(Alone::empty())
    }

    fn install(&self, space: &str, change: &Install) {
        let name: SpaceName = space.parse().unwrap();
        let installed = install(&self.0, &name, change).now_or_never().unwrap();
        assert!(
            matches!(installed, Ok(Installing::Installed(_))),
            "{installed:?}"
        );
    }

    fn runs(&self, app: &str, body: &[u8]) {
        let app = app.parse().unwrap();
        let body = body.to_vec();
        self.install("default", &Install::App { app, body });
    }

    /// The body knows the formats 1 and 2 of the data of its app.
    fn knows_formats(&self, body: &[u8]) {
        let mut txn = self.0.begin().now_or_never().unwrap().unwrap();
        know(
            &mut txn,
            Digest::component(body),
            &"map 75 1 2\nsettled 1\n".parse().unwrap(),
        );
        let _at = txn.commit().now_or_never().unwrap().unwrap();
    }

    /// The shop is set up, whose first install had this `number`.
    fn sets_up(&self, number: u64) {
        let up = Started::new((SpaceId::DEFAULT, shop()), number, Came::Up);
        let told = started(&self.0, &up).now_or_never().unwrap().unwrap();
        assert_eq!(told, Reported::Recorded);
    }

    fn removes(&self, app: &str) {
        self.install("default", &Install::Removal(app.parse().unwrap()));
    }

    /// `node` has an image of `shard` at `revision`, and knows of the members
    /// `among`, by the entry `membership`.
    fn hears(
        &self,
        (node, revision): (u64, u64),
        shard: &Shard,
        (among, membership): (&[u64], u64),
    ) {
        let among = among.iter().copied().map(NodeId::new).collect();
        let placement = Placement::new(shard.clone(), among, membership);
        let image = ImageReport::new(NodeId::new(node), Revision::new(revision), placement);
        let told = Announcement::Image(image);
        let told = announce(&self.0, &told);
        let _told = told.now_or_never().unwrap().unwrap();
    }

    fn discards_at(&self, now: u64, archived: Archived) -> usize {
        let gone = discard(&self.0, Deadline::from_millis(now), archived);
        gone.now_or_never().unwrap().unwrap()
    }

    fn discards(&self) -> usize {
        self.discards_at(1, Archived::Nowhere)
    }

    fn state(&self) -> KvState {
        self.0.held()
    }

    fn has(&self, body: &[u8]) -> bool {
        let found = module(&self.state(), Digest::component(body)).sure();
        found.and_then(Module::body).as_deref() == Some(body)
    }

    /// How many records begin with `prefix`.
    fn count(&self, prefix: &[u8]) -> usize {
        let mut txn = self.0.begin().now_or_never().unwrap().unwrap();
        let all = txn
            .range(Bound::Included(prefix), Bound::Unbounded)
            .unwrap();
        all.iter()
            .filter(|(key, _)| key.starts_with(prefix))
            .count()
    }
}

/// Bytes that do not pack, others for each `seed`.
fn noise(seed: u8, len: usize) -> Vec<u8> {
    let mut noise = vec![0; len];
    blake3::Hasher::new_keyed(&[seed; 32])
        .finalize_xof()
        .fill(&mut noise);
    noise
}

#[test]
fn a_body_goes_once_every_member_is_past_it() {
    let records = Records::new();
    let whole = Shard::first();
    let (among, membership) = (&[1, 2][..], 7);
    records.runs("shop", b"one");
    records.knows_formats(b"one");
    records.removes("shop");
    assert_eq!(records.discards(), 0, "no node said anything");
    assert_eq!(records.count(b"formats/"), 1);
    for (says, gone) in [((1, 2), 0), ((2, 1), 0), ((2, 2), 1)] {
        assert!(records.has(b"one"), "before {says:?}");
        records.hears(says, &whole, (among, membership));
        assert_eq!(records.discards(), gone, "{says:?}");
    }
    assert!(!records.has(b"one"));
    for prefix in [LEFT, b"module/", b"part/", b"formats/"] {
        assert_eq!(records.count(prefix), 0, "{prefix:?}");
    }
    assert_eq!(records.discards(), 0, "nothing left");
    records.runs("shop", b"one");
    assert!(records.has(b"one"), "sent again");
}

#[test]
fn members_are_those_that_all_of_them_know_of() {
    let records = Records::new();
    let whole = Shard::first();
    records.runs("shop", b"one");
    records.removes("shop");
    records.hears((1, 2), &whole, (&[1, 2], 7));
    records.hears((2, 2), &whole, (&[2, 3], 9));
    assert_eq!(records.discards(), 0, "2 knows of 3, which said nothing");
    records.hears((3, 1), &whole, (&[2, 3], 9));
    assert_eq!(records.discards(), 0, "3 is behind");
    assert_eq!(records.count(IMAGES), 2, "1 is no member");
    records.hears((3, 2), &whole, (&[2, 3], 9));
    assert_eq!(records.discards(), 1);
}

#[test]
fn shards_past_it_have_every_key_of_the_space() {
    let records = Records::new();
    let whole = Shard::first();
    let split = Split::new("m", ShardId::new(2), Epoch::ZERO);
    let halves = whole.split(&split).unwrap();
    records.runs("shop", b"one");
    records.removes("shop");
    records.hears((1, 2), halves.left(), (&[1], 1));
    assert_eq!(records.discards(), 0, "the right half is not known");
    let other = Shard::whole(SpaceId::new(9), ShardId::new(3));
    records.hears((1, 2), &other, (&[1], 1));
    assert_eq!(records.discards(), 0, "that is of another space");
    records.hears((1, 1), halves.right(), (&[1], 1));
    assert_eq!(records.discards(), 0, "the right half is behind");
    records.hears((1, 2), halves.right(), (&[1], 1));
    assert_eq!(records.discards(), 1);
}

#[test]
fn a_member_from_after_a_split_speaks_for_the_half_alone() {
    let records = Records::new();
    let whole = Shard::first();
    let split = Split::new("m", ShardId::new(2), Epoch::ZERO);
    let halves = whole.split(&split).unwrap();
    records.runs("shop", b"one");
    records.removes("shop");
    records.hears((1, 2), &whole, (&[1, 2], 1));
    records.hears((2, 2), halves.left(), (&[1, 2], 1));
    assert_eq!(records.discards(), 0);
    records.hears((2, 2), &whole, (&[1, 2], 1));
    assert_eq!(records.discards(), 1);
}

#[test]
fn a_body_that_an_app_keeps_stays() {
    let records = Records::new();
    let whole = Shard::first();
    let past = |revision| records.hears((1, revision), &whole, (&[1], 1));
    records.runs("shop", b"one");
    records.runs("cart", b"one");
    records.removes("shop");
    past(3);
    assert_eq!(records.discards(), 0, "cart runs it");
    records.removes("cart");
    assert_eq!(records.discards(), 0, "left later than that");
    records.runs("shop", b"one");
    records.sets_up(3);
    past(6);
    assert_eq!(records.discards(), 0, "run again");
    assert_eq!(records.count(LEFT), 0);
    // The version before is kept to go back to, as are two more.
    for body in [b"two", b"thr", b"fou"] {
        records.runs("shop", body);
    }
    past(9);
    assert_eq!(records.discards(), 0);
    records.runs("shop", b"fiv");
    past(10);
    assert_eq!(records.discards(), 1);
    assert!(
        !records.has(b"one") && records.has(b"two"),
        "the first of them"
    );
}

#[test]
fn a_part_stays_while_one_is_packed_over_it() {
    let records = Records::new();
    let whole = Shard::first();
    let old = noise(1, 100_000);
    let new = [&old[..], b"and more"].concat();
    records.runs("shop", &old);
    records.sets_up(1);
    records.runs("shop", &new);
    assert_eq!(records.count(b"over/"), 1, "packed over the one before");
    let digest = Digest::component(&new);
    records.install(
        "default",
        &Install::Switch {
            app: shop(),
            digest,
        },
    );
    // What keeps the old version leaves it.
    for body in [b"two", b"thr", b"fou"] {
        records.runs("shop", body);
    }
    records.hears((1, 6), &whole, (&[1], 1));
    assert_eq!(records.discards(), 1, "the old one");
    assert!(records.has(&new), "with what it is packed over");
    assert_eq!(records.count(b"part/"), 5);

    let batch = carried(&records.state(), digest).sure().unwrap();
    let mut elsewhere = KvState::default();
    drop(elsewhere.apply(Version::new(1), Command::Kv(batch)).sure());
    let found = module(&elsewhere, digest).sure().and_then(Module::body);
    assert_eq!(found, Some(new), "carried whole");
    let lost = carried(&elsewhere, Digest::component(b"two")).sure();
    assert_eq!(lost, None);

    records.runs("shop", b"fiv");
    records.hears((1, 7), &whole, (&[1], 1));
    assert_eq!(records.discards(), 1, "the new one");
    assert_eq!(records.count(b"part/"), 4, "both parts went");
    assert_eq!(records.count(b"over/"), 0);
}

fn shop() -> AppName {
    "shop".parse().unwrap()
}

#[test]
fn an_archive_has_a_later_image_first() {
    let records = Records::new();
    records.runs("shop", b"one");
    records.removes("shop");
    let since = |millis| Archived::Since(Some(Deadline::from_millis(millis)));
    records.hears((1, 2), &Shard::first(), (&[1], 1));
    assert_eq!(records.discards_at(50, since(90)), 1, "it has already");

    records.runs("shop", b"two");
    records.removes("shop");
    records.hears((1, 4), &Shard::first(), (&[1], 1));
    for (now, archived) in [(100, Archived::Since(None)), (200, since(99))] {
        assert_eq!(records.discards_at(now, archived), 0, "{archived:?}");
        assert!(records.has(b"two"));
    }
    assert_eq!(records.discards_at(300, since(100)), 1, "since it was past");
}

#[test]
fn a_cluster_that_starts_again_knows_nothing_of_its_replicas() {
    let records = Records::new();
    records.runs("shop", b"one");
    records.removes("shop");
    assert_eq!(is_any_left(&records.state()), Ok(true));
    records.hears((1, 2), &Shard::first(), (&[1], 1));
    assert_eq!(records.discards_at(100, Archived::Since(None)), 0, "past");
    let mut state = records.state();
    let batch = restarted(&state, |_| Revision::new(6)).unwrap();
    drop(state.apply(Version::new(99), Command::Kv(batch)).sure());
    let left: Vec<_> = state
        .range(Bound::Included(LEFT), Bound::Excluded(b"left0"))
        .map(|entry| entry.sure().1.into_owned())
        .collect();
    assert_eq!(left, [Left::at(Revision::new(6)).encode()]);
    let images = state.range(Bound::Included(IMAGES), Bound::Excluded(b"image0"));
    assert_eq!(images.count(), 0);
    assert_eq!(is_any_left(&KvState::default()), Ok(false));
}

#[test]
fn a_space_that_left_it_waits_for_one_that_keeps_it() {
    let records = Records::new();
    let games: SpaceName = "games".parse().unwrap();
    let alone = [NodeId::new(1)].into();
    let made = create(&records.0, &games, &alone, 1);
    drop(made.now_or_never().unwrap().unwrap());
    let one = |space: &str| {
        let body = b"one".to_vec();
        records.install(space, &Install::App { app: shop(), body });
    };
    one("default");
    one("games");
    records.removes("shop");
    records.hears((1, 2), &Shard::first(), (&[1], 1));
    assert_eq!(records.discards(), 0, "games runs it");
    records.install("games", &Install::Removal(shop()));
    assert_eq!(records.discards(), 0, "a shard of games may");
    let shard = Shard::whole(space_of(&records, &games), ShardId::new(2));
    records.hears((1, 2), &shard, (&[1], 1));
    assert_eq!(records.discards(), 1);
}

fn space_of(records: &Records, name: &SpaceName) -> SpaceId {
    let registry = crate::Registry::read(&records.state()).unwrap();
    let mut spaces = registry.spaces();
    spaces.find(|(named, _)| *named == name).unwrap().1.id()
}
