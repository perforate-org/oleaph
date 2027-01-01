use std::ops::Bound;

use oleaph_changes::Author;
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::Transaction;
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{
    Allowance, Bodies, Command, Curb, Destinations, Digest, Editions, Fuel, Grants, Heap, Install,
    KeyValue, KvState, Limits, Manifest, Packed, ReadFuel, Searchable, SignIns, Sizes, Spent,
    Version, WriteBatch, Writers,
};

use super::bodies::{Module, keep_part, module};
use super::data::starting::{Came, Started, settle};
use super::history::Act;
use super::{
    APPS, Apps, JUDGED, ONLY_APPS, SPENT, TEXT, Turned, WRITERS, app_key, app_of, bodies_key,
    fuel_key, grants_key, heap_key, id_of, limits_key, outcalls_key, read_fuel_key, record,
    record_version, revision_key, searchable_key, sign_ins_key, sizes, spend, switch_version,
    versions, writers_key,
};
use crate::apps::spending::{WINDOWS, WINDOWS_END};
use crate::apps::{Day, Spending};

/// A transaction that applies each write to the state at once.
pub(crate) struct Applying<'a>(&'a mut KvState);

impl<'a> Applying<'a> {
    pub(crate) const fn new(state: &'a mut KvState) -> Self {
        Self(state)
    }
}

impl Applying<'_> {
    pub(crate) fn apply(&mut self, batch: WriteBatch) {
        let next = Version::new(self.0.version().get().saturating_add(1));
        let _applied = self
            .0
            .apply(next, Command::Kv(batch))
            .unwrap_or_else(|never| match never {});
    }
}

impl Transaction for Applying<'_> {
    fn get(&mut self, key: &[u8]) -> oleaph_consensus::Result<Option<Vec<u8>>> {
        let value = self.0.get(key).unwrap_or_else(|never| match never {});
        Ok(value.map(std::borrow::Cow::into_owned))
    }

    fn range(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> oleaph_consensus::Result<Vec<KeyValue>> {
        Ok(self
            .0
            .range(start, end)
            .map(|entry| {
                let (key, value) = entry.unwrap_or_else(|never| match never {});
                (key.into_owned(), value.into_owned())
            })
            .collect())
    }

    fn put(&mut self, key: impl Into<Vec<u8>>, value: impl Into<Vec<u8>>) {
        self.apply(WriteBatch::new().put(key, value));
    }

    fn delete(&mut self, key: impl Into<Vec<u8>>) {
        self.apply(WriteBatch::new().delete(key));
    }

    async fn commit(self) -> oleaph_consensus::Result<Version> {
        Ok(self.0.version())
    }
}

#[test]
fn each_space_has_its_own_sizes_until_set_back_to_the_default() {
    let mut kv = KvState::default();
    let (games, notes) = (SpaceId::new(2), SpaceId::new(3));
    let small: Sizes = "body 1 code 2 functions 3 globals 4".parse().unwrap();
    recording(&mut kv, games, &Install::Sizes(small));
    let mut txn = Applying(&mut kv);
    assert!(txn.get(b"sizes/\0\0\0\x02").unwrap().is_some(), "recorded");
    assert_eq!(sizes(&mut txn, games).unwrap(), small);
    assert_eq!(sizes(&mut txn, notes).unwrap(), Sizes::DEFAULT, "untouched");
    assert_eq!(
        record(&mut txn, games, &Install::Sizes(Sizes::DEFAULT)).ok(),
        Some(())
    );
    assert_eq!(sizes(&mut txn, games).unwrap(), Sizes::DEFAULT);
    assert_eq!(txn.get(b"sizes/\0\0\0\x02").unwrap(), None, "no record");
}

/// Has `install` recorded for `space` in `state`, an app's body in
/// parts: whether it is.
fn is_recorded(state: &mut KvState, space: SpaceId, install: &Install) -> bool {
    let mut txn = Applying(state);
    let act = Act::new(Author::Operator, 0);
    if let Install::Switch { app, digest } = install {
        let turned = switch_version(&mut txn, (space, app), *digest, &act).unwrap();
        return turned == Turned::Made;
    }
    let Some((app, body, debut)) = install.version() else {
        record(&mut txn, space, install).unwrap();
        return true;
    };
    let (manifest, parts) = Manifest::of(body);
    for (digest, part) in manifest.parts().iter().zip(parts) {
        keep_part(&mut txn, *digest, &Packed::new(part)).unwrap();
    }
    let turned = record_version(&mut txn, (space, app), (&manifest, debut), &act).unwrap();
    turned == Turned::Made
}

/// Has `install` recorded for `space` in `state`.
pub(crate) fn recording(state: &mut KvState, space: SpaceId, install: &Install) {
    assert!(is_recorded(state, space, install), "{install:?}");
}

/// The body `state` keeps as that of `digest`.
fn body_of(state: &KvState, digest: Digest) -> Option<Vec<u8>> {
    module(state, digest).unwrap().and_then(Module::body)
}

#[test]
fn records_keep_the_versions_an_app_ran_and_those_tried() {
    let mut kv = KvState::default();
    let games = SpaceId::new(2);
    let version = |body: &[u8]| Digest::component(body);
    let recording = |state: &mut KvState, install: Install| is_recorded(state, games, &install);
    let running = |body: &[u8]| Install::App {
        app: shop(),
        body: body.to_vec(),
    };
    let trying = |body: &[u8]| Install::Trial {
        app: shop(),
        body: body.to_vec(),
    };
    let switching = |body: &[u8]| Install::Switch {
        app: shop(),
        digest: version(body),
    };
    let kept = |state: &KvState| {
        let apps = Apps::read(state, installs).unwrap();
        let (_, editions) = apps.of(games).next().unwrap();
        let [before, tried] = [editions.before(), editions.tried()].map(<[Digest]>::to_vec);
        (editions.live(), before, tried)
    };
    assert!(!recording(&mut kv, trying(b"new")), "no app to try it of");
    assert!(!recording(&mut kv, switching(b"new")), "nor to switch");
    assert!(recording(&mut kv, running(b"old")));
    assert!(!recording(&mut kv, trying(b"new")), "nor one not set up");
    let up = Started::new((games, shop()), 1, Came::Up);
    assert!(settle(&mut Applying(&mut kv), &up).unwrap());
    assert!(recording(&mut kv, trying(b"new")));
    assert_eq!(kept(&kv), (version(b"old"), vec![], vec![version(b"new")]));
    assert_eq!(
        body_of(&kv, version(b"new")),
        Some(b"new".to_vec()),
        "with its body"
    );
    assert!(!recording(&mut kv, switching(b"lost")), "not kept");
    assert!(recording(&mut kv, switching(b"new")));
    assert_eq!(kept(&kv), (version(b"new"), vec![version(b"old")], vec![]));
    assert!(recording(&mut kv, switching(b"old")), "and back");
    assert_eq!(kept(&kv), (version(b"old"), vec![], vec![version(b"new")]));
}

#[test]
fn records_keep_each_body_while_an_app_is_of_it() {
    let mut kv = KvState::default();
    let games = SpaceId::new(2);
    let installing = |state: &mut KvState, install: Install| {
        recording(state, games, &install);
    };
    let version = |name: &str, body: &[u8]| Install::App {
        app: name.parse().unwrap(),
        body: body.to_vec(),
    };
    installing(&mut kv, version("shop", b"one"));
    installing(&mut kv, version("cart", b"one"));
    installing(&mut kv, version("shop", b"two"));
    let kept = |state: &KvState, body: &[u8]| body_of(state, Digest::component(body));
    assert_eq!(kept(&kv, b"one"), Some(b"one".to_vec()), "cart is of it");
    assert_eq!(kept(&kv, b"two"), Some(b"two".to_vec()));
    installing(&mut kv, Install::Removal("cart".parse().unwrap()));
    assert_eq!(
        kept(&kv, b"one"),
        Some(b"one".to_vec()),
        "kept for a replica that has yet to run it"
    );
    let apps = Apps::read(&kv, installs).unwrap();
    let names: Vec<_> = apps
        .of(games)
        .map(|(app, editions)| (app.clone(), editions.live()))
        .collect();
    assert_eq!(names, [(shop(), Digest::component(b"two"))]);
    assert_eq!(apps.writers(games), Writers::Anyone);
    installing(&mut kv, Install::Writers(Writers::Apps));
    let guarded = Apps::read(&kv, installs).unwrap();
    assert_eq!(guarded.writers(games), Writers::Apps, "only apps");
    installing(&mut kv, Install::Writers(Writers::Anyone));
    let open = Apps::read(&kv, installs).unwrap();
    assert_eq!(open.writers(games), Writers::Anyone, "anyone again");
    let places: Destinations = "api.example.com:443".parse().unwrap();
    installing(&mut kv, Install::Destinations(places.clone()));
    let calling = Apps::read(&kv, installs).unwrap();
    assert_eq!(calling.destinations(games), places, "places named");
    installing(&mut kv, Install::Destinations(Destinations::NONE));
    assert_eq!(kv.get(&outcalls_key(games)).unwrap(), None, "no record");
    let shut = Apps::read(&kv, installs).unwrap();
    assert_eq!(shut.destinations(games), Destinations::NONE, "none again");
    assert_eq!(shut.searchable(games), Searchable::Not);
    installing(&mut kv, Install::Searchable(Searchable::Text));
    let indexed = Apps::read(&kv, installs).unwrap();
    assert_eq!(indexed.searchable(games), Searchable::Text, "indexed");
    installing(&mut kv, Install::Searchable(Searchable::Reranked));
    let reranked = Apps::read(&kv, installs).unwrap();
    assert_eq!(reranked.searchable(games), Searchable::Reranked, "read");
    installing(&mut kv, Install::Searchable(Searchable::Judged));
    let judged = Apps::read(&kv, installs).unwrap();
    assert_eq!(judged.searchable(games), Searchable::Judged, "judged");
    installing(&mut kv, Install::Searchable(Searchable::Not));
    assert_eq!(kv.get(&searchable_key(games)).unwrap(), None, "no record");
    let plain = Apps::read(&kv, installs).unwrap();
    assert_eq!(plain.searchable(games), Searchable::Not, "not again");
    let grants = "read:users/".parse::<Grants>().unwrap();
    installing(
        &mut kv,
        Install::Grants {
            app: shop(),
            grants: grants.clone(),
        },
    );
    let granted = Apps::read(&kv, installs).unwrap();
    assert_eq!(
        granted.grants(games).collect::<Vec<_>>(),
        [(&shop(), &grants)],
        "granted"
    );
    installing(
        &mut kv,
        Install::Grants {
            app: shop(),
            grants: Grants::NONE,
        },
    );
    assert_eq!(
        kv.get(&grants_key(games, &shop())).unwrap(),
        None,
        "no record"
    );
    installing(
        &mut kv,
        Install::Grants {
            app: shop(),
            grants,
        },
    );
    installing(&mut kv, Install::Removal(shop()));
    assert_eq!(
        kv.get(&grants_key(games, &shop())).unwrap(),
        None,
        "a removed app is granted nothing"
    );
}

#[test]
fn records_say_whose_sign_ins_a_space_takes() {
    let (mut kv, games) = (KvState::default(), SpaceId::new(2));
    let app: SignIns = "1+2a01/id 7/id".parse().unwrap();
    recording(&mut kv, games, &Install::SignIns(app.clone()));
    let taking = Apps::read(&kv, installs).unwrap();
    assert_eq!(taking.sign_ins(games), app, "apps named");
    recording(&mut kv, games, &Install::SignIns(SignIns::NONE));
    assert_eq!(kv.get(&sign_ins_key(games)).unwrap(), None, "no record");
    let shut = Apps::read(&kv, installs).unwrap();
    assert_eq!(shut.sign_ins(games), SignIns::NONE, "none again");
}

#[test]
fn each_change_of_the_versions_kept_is_counted_and_nothing_else() {
    let mut kv = KvState::default();
    let (games, other) = (SpaceId::new(2), SpaceId::new(3));
    let app = |body: &[u8]| Install::App {
        app: shop(),
        body: body.to_vec(),
    };
    let revision = |state: &KvState, space| {
        let apps = Apps::read(state, installs).unwrap();
        let mut out = Vec::new();
        apps.encode(&mut out).unwrap();
        let read = Apps::decode(&mut Reader::new(&out), installs);
        assert_eq!(read.as_ref(), Ok(&apps));
        apps.revision(space).get()
    };
    assert_eq!(revision(&kv, games), 0, "no app was ever here");
    let switch = |body: &[u8]| Install::Switch {
        app: shop(),
        digest: Digest::component(body),
    };
    let trial = Install::Trial {
        app: shop(),
        body: b"three".to_vec(),
    };
    for (install, changes, why) in [
        (Install::Removal(shop()), 0, "of no app"),
        (app(b"one"), 1, "installed"),
    ] {
        let _recorded = is_recorded(&mut kv, games, &install);
        assert_eq!(revision(&kv, games), changes, "{why}");
    }
    let up = Started::new((games, shop()), 1, Came::Up);
    assert!(settle(&mut Applying::new(&mut kv), &up).unwrap());
    let steps = [
        (app(b"one"), 2, "it runs already, since it was set up"),
        (app(b"two"), 3, "replaced"),
        (Install::Writers(Writers::Apps), 3, "no version"),
        (trial.clone(), 4, "one to try"),
        (trial, 4, "tried already"),
        (switch(b"two"), 4, "it runs already"),
        (switch(b"one"), 5, "back"),
        (Install::Removal(shop()), 6, "removed"),
        (app(b"one"), 7, "and never from the start again"),
    ];
    for (install, changes, why) in steps {
        let _recorded = is_recorded(&mut kv, games, &install);
        assert_eq!(revision(&kv, games), changes, "{why}");
    }
    assert_eq!(revision(&kv, other), 0, "of each space apart");
    let short = holding(WriteBatch::new().put(revision_key(games), vec![0; 7]));
    assert!(Apps::read(&short, installs).is_err());
}

#[test]
fn a_space_that_says_less_or_more_is_recorded_until_the_default() {
    let mut kv = KvState::default();
    let games = SpaceId::new(2);
    let installing = |state: &mut KvState, install: Install| {
        record(&mut Applying(state), games, &install).unwrap();
    };
    let open = Apps::read(&kv, installs).unwrap();
    assert_eq!(open.allowance(games), Allowance::DEFAULT);
    installing(&mut kv, Install::Fuel(Fuel::new(7)));
    let starved = Apps::read(&kv, installs).unwrap();
    assert_eq!(
        starved.allowance(games),
        Allowance::DEFAULT.burning(Fuel::new(7)),
        "less fuel"
    );
    installing(&mut kv, Install::Fuel(Fuel::DEFAULT));
    assert_eq!(kv.get(&fuel_key(games)).unwrap(), None, "no record");
    let less = ReadFuel::new(Fuel::new(9)).unwrap();
    installing(&mut kv, Install::ReadFuel(less));
    let skimmed = Apps::read(&kv, installs).unwrap();
    assert_eq!(
        skimmed.allowance(games),
        Allowance::DEFAULT.reading(less),
        "less fuel for reads"
    );
    installing(&mut kv, Install::ReadFuel(ReadFuel::DEFAULT));
    assert_eq!(kv.get(&read_fuel_key(games)).unwrap(), None, "no record");
    let fed = Apps::read(&kv, installs).unwrap();
    assert_eq!(
        fed.allowance(games),
        Allowance::DEFAULT,
        "the default again"
    );
    let heap = Heap::new(300).unwrap();
    installing(&mut kv, Install::Heap(heap));
    let roomy = Apps::read(&kv, installs).unwrap();
    assert_eq!(
        roomy.allowance(games),
        Allowance::DEFAULT.holding(heap),
        "more memory"
    );
    installing(&mut kv, Install::Heap(Heap::DEFAULT));
    assert_eq!(kv.get(&heap_key(games)).unwrap(), None, "no record");
    installing(&mut kv, Install::Bodies(Bodies::MOST));
    let wide = Apps::read(&kv, installs).unwrap();
    assert_eq!(
        wide.allowance(games),
        Allowance::DEFAULT.exchanging(Bodies::MOST),
        "larger bodies"
    );
    installing(&mut kv, Install::Bodies(Bodies::DEFAULT));
    assert_eq!(kv.get(&bodies_key(games)).unwrap(), None, "no record");
}

#[test]
fn a_space_listed_twice_does_not_decode() {
    let editions = versions(&Editions::new(Digest::component(b"one")));
    let kv = holding(WriteBatch::new().put(app_key(SpaceId::new(2), &shop()), editions));
    let (mut out, mut none) = (Vec::new(), Vec::new());
    Apps::read(&kv, installs).unwrap().encode(&mut out).unwrap();
    Apps::default().encode(&mut none).unwrap();
    // The space, between how many there are and the empty rest.
    let rest = &none[4..];
    let listed = out[4..].strip_suffix(rest).unwrap();
    let once = [&1_u32.to_le_bytes(), listed, rest].concat();
    assert!(Apps::decode(&mut Reader::new(&once), installs).is_ok());
    let twice = [&2_u32.to_le_bytes(), listed, listed, rest].concat();
    assert_eq!(
        Apps::decode(&mut Reader::new(&twice), installs),
        Err(DecodeError::Invalid)
    );
}

#[test]
fn each_shard_reports_in_place_of_before_and_spaces_sum_their_shards() {
    let mut kv = KvState::default();
    let spending = |space, shard, apps: &[(&str, u64, u64)]| {
        Spending::new(
            (SpaceId::new(space), ShardId::new(shard)),
            Day::new(1),
            apps.iter()
                .map(|(name, fuel, stored)| (name.parse().unwrap(), Spent::new(*fuel, *stored))),
        )
    };
    let reporting =
        |state: &mut KvState, spent: &Spending| spend(&mut Applying(state), spent).unwrap();
    assert!(reporting(
        &mut kv,
        &spending(2, 1, &[("shop", 5, 10), ("cart", 1, 2)])
    ));
    assert!(reporting(&mut kv, &spending(2, 7, &[("shop", 3, 4)])));
    assert!(reporting(&mut kv, &spending(3, 7, &[("shop", 100, 0)])));
    assert!(
        !reporting(&mut kv, &spending(2, 7, &[("shop", 3, 4)])),
        "unchanged"
    );
    assert!(
        reporting(&mut kv, &spending(2, 1, &[("shop", 6, 10)])),
        "cart is gone"
    );
    let apps = Apps::read(&kv, installs).unwrap();
    let spent = |id| {
        apps.spent(SpaceId::new(id))
            .map(|(app, spent)| (app.as_str().to_owned(), spent.fuel(), spent.stored()))
            .collect::<Vec<_>>()
    };
    assert_eq!(spent(2), [("shop".to_owned(), 9, 14)]);
    assert_eq!(spent(3), [("shop".to_owned(), 100, 0)]);
    assert!(spent(4).is_empty(), "none");
    let mut out = Vec::new();
    apps.encode(&mut out).unwrap();
    let decoded = Apps::decode(&mut Reader::new(&out), installs).unwrap();
    assert_eq!(decoded.spent(SpaceId::new(2)).count(), 1);
    assert!(reporting(&mut kv, &spending(2, 7, &[])), "nothing left");
    assert!(reporting(&mut kv, &spending(2, 1, &[])), "nothing left");
    let left = Apps::read(&kv, installs).unwrap();
    assert_eq!(left.spent(SpaceId::new(2)).count(), 0);
    assert_eq!(left.spent(SpaceId::new(3)).count(), 1, "3 is left");
}

//= docs/apps.md#limits
//# what one app stores, and burns a day
#[test]
fn an_app_over_its_limits_is_curbed_until_its_day_is_over() {
    let mut kv = KvState::default();
    let games = SpaceId::new(2);
    let report = |state: &mut KvState, (shard, day): (u64, u64), (fuel, stored): (u64, u64)| {
        let spending = Spending::new(
            (games, ShardId::new(shard)),
            Day::new(day),
            [(shop(), Spent::new(fuel, stored))],
        );
        spend(&mut Applying(state), &spending).unwrap()
    };
    let curbs = |state: &KvState, day: u64| {
        Apps::read(state, installs)
            .unwrap()
            .curbs(games, Day::new(day))
            .map(|(app, curb)| (app.as_str().to_owned(), curb))
            .collect::<Vec<_>>()
    };
    let shop_is = |curb| vec![("shop".to_owned(), curb)];
    assert!(
        report(&mut kv, (1, 5), (100, 10)),
        "burned before its limits"
    );
    let limiting = |state: &mut KvState, limits: Limits| {
        let app = shop();
        let set = Install::Limits { app, limits };
        record(&mut Applying(state), games, &set).unwrap();
    };
    let limits: Limits = "stores 50 burns 30".parse().unwrap();
    limiting(&mut kv, limits);
    assert_eq!(curbs(&kv, 5), [], "nothing counted today yet");
    assert!(report(&mut kv, (1, 5), (120, 10)), "the day begins at 100");
    assert_eq!(curbs(&kv, 5), [], "20 burned today");
    assert!(report(&mut kv, (2, 5), (15, 45)));
    assert_eq!(
        curbs(&kv, 5),
        shop_is(Curb::Exhausted),
        "35 burned, 55 stored"
    );
    assert_eq!(curbs(&kv, 6), shop_is(Curb::Full), "a new day");
    assert!(report(&mut kv, (2, 6), (15, 30)), "the day begins at 135");
    assert_eq!(curbs(&kv, 6), [], "40 stored");
    assert!(!report(&mut kv, (2, 6), (15, 30)), "unchanged");
    let apps = Apps::read(&kv, installs).unwrap();
    assert_eq!(apps.limits(games).collect::<Vec<_>>(), [(&shop(), limits)]);
    let mut out = Vec::new();
    apps.encode(&mut out).unwrap();
    assert_eq!(Apps::decode(&mut Reader::new(&out), installs), Ok(apps));
    assert!(report(&mut kv, (2, 6), (60, 30)));
    assert_eq!(curbs(&kv, 6), shop_is(Curb::Exhausted), "45 burned today");
    limiting(&mut kv, Limits::NONE);
    assert_eq!(curbs(&kv, 6), [], "unlimited");
    assert_eq!(
        kv.range(Bound::Included(WINDOWS), Bound::Excluded(WINDOWS_END))
            .count(),
        0,
        "and no window kept"
    );
    limiting(&mut kv, limits);
    assert_eq!(
        record(&mut Applying(&mut kv), games, &Install::Removal(shop())).ok(),
        Some(())
    );
    assert_eq!(
        Apps::read(&kv, installs).unwrap().limits(games).count(),
        0,
        "removed"
    );
}

#[test]
fn limits_decode_only_in_order_and_never_empty() {
    let one = |name: &str| {
        let limits = b"stores 1 burns none";
        [
            &u32::try_from(name.len()).unwrap().to_le_bytes()[..],
            name.as_bytes(),
            &u32::try_from(limits.len()).unwrap().to_le_bytes(),
            limits,
            &[0; 16],
        ]
        .concat()
    };
    let limited = |ids: &[u32], names: &[&str]| {
        let listed: Vec<u8> = names.iter().flat_map(|name| one(name)).collect();
        let count = u32::try_from(names.len()).unwrap().to_le_bytes();
        let spaces: Vec<u8> = ids
            .iter()
            .flat_map(|id| [&id.to_le_bytes()[..], &count, &listed].concat())
            .collect();
        let ids = u32::try_from(ids.len()).unwrap().to_le_bytes();
        [&[0; 44][..], &ids, &spaces, &[0; 24]].concat()
    };
    let read = |ids: &[u32], names: &[&str]| {
        Apps::decode(&mut Reader::new(&limited(ids, names)), installs)
    };
    assert!(read(&[2, 3], &["cart", "shop"]).is_ok(), "in order");
    assert_eq!(read(&[3, 2], &["shop"]).err(), Some(DecodeError::Invalid));
    assert_eq!(read(&[2, 2], &["shop"]).err(), Some(DecodeError::Invalid));
    assert_eq!(
        read(&[2], &["shop", "cart"]).err(),
        Some(DecodeError::Invalid)
    );
    assert_eq!(
        read(&[2], &["shop", "shop"]).err(),
        Some(DecodeError::Invalid)
    );
    assert_eq!(read(&[2], &[]).err(), Some(DecodeError::Invalid));
    assert_eq!(read(&[9], &["shop"]).err(), Some(DecodeError::Invalid));
    let unlimited =
        holding(WriteBatch::new().put(limits_key(SpaceId::new(2), &shop()), b"stores".to_vec()));
    assert!(Apps::read(&unlimited, installs).is_err(), "not limits");
}

#[test]
fn spending_decodes_only_in_order_and_never_empty() {
    let one = |name: &str| {
        [
            &u32::try_from(name.len()).unwrap().to_le_bytes()[..],
            name.as_bytes(),
            &[0; 16],
        ]
        .concat()
    };
    let spent = |ids: &[u32], names: &[&str]| {
        let listed: Vec<u8> = names.iter().flat_map(|name| one(name)).collect();
        let count = u32::try_from(names.len()).unwrap().to_le_bytes();
        let spaces: Vec<u8> = ids
            .iter()
            .flat_map(|id| [&id.to_le_bytes()[..], &count, &listed].concat())
            .collect();
        let ids = u32::try_from(ids.len()).unwrap().to_le_bytes();
        [&[0; 40][..], &ids, &spaces, &[0; 28]].concat()
    };
    let read =
        |ids: &[u32], names: &[&str]| Apps::decode(&mut Reader::new(&spent(ids, names)), installs);
    assert!(read(&[2, 3], &["cart", "shop"]).is_ok(), "in order");
    assert_eq!(read(&[3, 2], &["shop"]).err(), Some(DecodeError::Invalid));
    assert_eq!(read(&[2, 2], &["shop"]).err(), Some(DecodeError::Invalid));
    assert_eq!(
        read(&[2], &["shop", "cart"]).err(),
        Some(DecodeError::Invalid)
    );
    assert_eq!(
        read(&[2], &["shop", "shop"]).err(),
        Some(DecodeError::Invalid)
    );
    assert_eq!(read(&[2], &[]).err(), Some(DecodeError::Invalid));
    assert_eq!(read(&[9], &["shop"]).err(), Some(DecodeError::Invalid));
    let damaged = holding(WriteBatch::new().put([SPENT, b"\0\0\0\x02"].concat(), vec![0; 16]));
    assert!(Apps::read(&damaged, installs).is_err(), "no shard");
    let short = holding(WriteBatch::new().put(
        [SPENT, &[0, 0, 0, 2], &[0; 8], b"shop"].concat(),
        vec![0; 15],
    ));
    assert!(Apps::read(&short, installs).is_err(), "too short");
}

pub(crate) fn shop() -> oleaph_storage::AppName {
    "shop".parse().unwrap()
}

/// Every space but the one of id 9 takes apps.
fn installs(id: SpaceId) -> Result<SpaceId, DecodeError> {
    if id == SpaceId::new(9) {
        Err(DecodeError::Invalid)
    } else {
        Ok(id)
    }
}

/// A meta shard's state that holds `batch`.
fn holding(batch: WriteBatch) -> KvState {
    let mut kv = KvState::default();
    let _applied = kv
        .apply(Version::new(1), Command::Kv(batch))
        .unwrap_or_else(|never| match never {});
    kv
}

fn recorded() -> KvState {
    let digest = Digest::component(b"body");
    holding(
        WriteBatch::new()
            .put(
                app_key(SpaceId::new(2), &shop()),
                versions(&Editions::new(digest)),
            )
            .put(
                app_key(SpaceId::new(2), &"cart".parse().unwrap()),
                versions(&Editions::new(digest)),
            )
            .put(
                app_key(SpaceId::new(3), &shop()),
                versions(&Editions::new(digest)),
            )
            .put(writers_key(SpaceId::new(3)), vec![ONLY_APPS])
            .put(fuel_key(SpaceId::new(3)), 7_u64.to_le_bytes().to_vec())
            .put(read_fuel_key(SpaceId::new(3)), b"10000000000".to_vec())
            .put(heap_key(SpaceId::new(3)), b"512MiB".to_vec())
            .put(bodies_key(SpaceId::new(3)), b"32MiB 32MiB".to_vec())
            .put(
                outcalls_key(SpaceId::new(3)),
                b"api.example.com:443".to_vec(),
            )
            .put(sign_ins_key(SpaceId::new(3)), b"7/id".to_vec())
            .put(searchable_key(SpaceId::new(3)), vec![TEXT])
            .put(searchable_key(SpaceId::new(2)), vec![JUDGED])
            .put(
                grants_key(SpaceId::new(3), &shop()),
                b"write:orders/".to_vec(),
            ),
    )
}

#[test]
fn the_records_say_the_apps_and_writers_of_each_space() {
    let kv = recorded();
    let apps = Apps::read(&kv, installs).unwrap();
    let digest = Digest::component(b"body");
    let names = |id| {
        apps.of(SpaceId::new(id))
            .map(|(app, kept)| (app.as_str().to_owned(), kept.live()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(2),
        [("cart".to_owned(), digest), ("shop".to_owned(), digest)]
    );
    assert_eq!(names(3), [("shop".to_owned(), digest)]);
    assert!(names(4).is_empty(), "none");
    assert_eq!(apps.writers(SpaceId::new(2)), Writers::Anyone);
    assert_eq!(apps.writers(SpaceId::new(3)), Writers::Apps);
    assert_eq!(apps.allowance(SpaceId::new(2)), Allowance::DEFAULT);
    assert_eq!(
        apps.allowance(SpaceId::new(3)),
        Allowance::new(Fuel::new(7), ReadFuel::MOST, Heap::MOST, Bodies::MOST)
    );
    assert_eq!(apps.destinations(SpaceId::new(2)), Destinations::NONE);
    assert_eq!(
        apps.destinations(SpaceId::new(3)).to_string(),
        "api.example.com:443"
    );
    assert_eq!(apps.sign_ins(SpaceId::new(2)), SignIns::NONE);
    assert_eq!(apps.sign_ins(SpaceId::new(3)).to_string(), "7/id");
    assert_eq!(apps.searchable(SpaceId::new(2)), Searchable::Judged);
    assert_eq!(apps.searchable(SpaceId::new(3)), Searchable::Text);
    assert_eq!(apps.searchable(SpaceId::new(4)), Searchable::Not);
    assert_eq!(apps.grants(SpaceId::new(2)).count(), 0, "none granted");
    assert_eq!(
        apps.grants(SpaceId::new(3))
            .map(|(app, grants)| (app.as_str(), grants.to_string()))
            .collect::<Vec<_>>(),
        [("shop", "write:orders/".to_owned())]
    );
}

#[test]
fn apps_round_trip_and_reject_what_they_may_not_hold() {
    let apps = Apps::read(&recorded(), installs).unwrap();
    let mut out = Vec::new();
    apps.encode(&mut out).unwrap();
    let mut reader = Reader::new(&out);
    assert_eq!(Apps::decode(&mut reader, installs), Ok(apps));
    assert!(reader.finish().is_ok());
    let refuses = |id| {
        move |space: SpaceId| {
            Some(space)
                .filter(|kept| *kept != SpaceId::new(id))
                .ok_or(DecodeError::Invalid)
        }
    };
    assert_eq!(
        Apps::decode(&mut Reader::new(&out), refuses(2)),
        Err(DecodeError::Invalid),
        "apps where the operator installs none"
    );
    assert_eq!(
        Apps::decode(&mut Reader::new(&out), refuses(3)),
        Err(DecodeError::Invalid),
        "guarded where the operator installs none"
    );
    let empty = [
        1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    assert_eq!(
        Apps::decode(&mut Reader::new(&empty), installs),
        Err(DecodeError::Invalid),
        "a space listed without apps"
    );
    let twice = [
        0, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    assert_eq!(
        Apps::decode(&mut Reader::new(&twice), installs),
        Err(DecodeError::Invalid),
        "guarded twice"
    );
    let fuel = |id: u32| [&id.to_le_bytes()[..], &[0; 8]].concat();
    let fuels = |ids: &[u32]| {
        let listed: Vec<u8> = ids.iter().flat_map(|id| fuel(*id)).collect();
        let count = u32::try_from(ids.len()).unwrap().to_le_bytes();
        [&[0; 8][..], &count, &listed, &[0; 60]].concat()
    };
    assert!(
        Apps::decode(&mut Reader::new(&fuels(&[2, 3])), installs).is_ok(),
        "in order"
    );
    assert_eq!(
        Apps::decode(&mut Reader::new(&fuels(&[3, 3])), installs),
        Err(DecodeError::Invalid),
        "fuel twice"
    );
    assert_eq!(
        Apps::decode(&mut Reader::new(&fuels(&[3, 2])), installs),
        Err(DecodeError::Invalid),
        "fuel out of order"
    );
    let place = |id: u32| [&id.to_le_bytes()[..], &3_u32.to_le_bytes(), b"a.b"].concat();
    let places = |ids: &[u32]| {
        let listed: Vec<u8> = ids.iter().flat_map(|id| place(*id)).collect();
        let count = u32::try_from(ids.len()).unwrap().to_le_bytes();
        [&[0; 24][..], &count, &listed, &[0; 44]].concat()
    };
    assert!(
        Apps::decode(&mut Reader::new(&places(&[2, 3])), installs).is_ok(),
        "places in order"
    );
    assert_eq!(
        Apps::decode(&mut Reader::new(&places(&[3, 3])), installs),
        Err(DecodeError::Invalid),
        "places twice"
    );
    assert_eq!(
        Apps::decode(&mut Reader::new(&places(&[3, 2])), installs),
        Err(DecodeError::Invalid),
        "places out of order"
    );
    let indexed = |ids: &[u32]| {
        let listed: Vec<u8> = ids
            .iter()
            .flat_map(|id| [&id.to_le_bytes()[..], &[TEXT]].concat())
            .collect();
        let count = u32::try_from(ids.len()).unwrap().to_le_bytes();
        [&[0; 28][..], &count, &listed, &[0; 40]].concat()
    };
    let read = |ids: &[u32]| Apps::decode(&mut Reader::new(&indexed(ids)), installs);
    assert!(read(&[2, 3]).is_ok(), "searchable in order");
    assert_eq!(read(&[3, 3]), Err(DecodeError::Invalid), "searchable twice");
    assert_eq!(
        read(&[3, 2]),
        Err(DecodeError::Invalid),
        "searchable out of order"
    );
}

#[test]
fn read_fuels_heaps_and_bodies_decode_only_in_order_and_within_bounds() {
    // How many counts of none come before, and after.
    let listing = |(before, after): (usize, usize), ids: &[u32], text: &str| {
        let mut listed = [
            &vec![0; before * 4][..],
            &u32::try_from(ids.len()).unwrap().to_le_bytes(),
        ]
        .concat();
        for id in ids {
            listed.extend_from_slice(&id.to_le_bytes());
            put_bytes(&mut listed, text.as_bytes()).unwrap();
        }
        listed.extend_from_slice(&vec![0; after * 4]);
        Apps::decode(&mut Reader::new(&listed), installs)
    };
    let heaps = |ids: &[u32], text: &str| listing((4, 13), ids, text);
    let bodies = |ids: &[u32], text: &str| listing((5, 12), ids, text);
    let read_fuels = |ids: &[u32], text: &str| listing((3, 14), ids, text);
    assert!(read_fuels(&[2, 3], "7").is_ok(), "read fuels in order");
    for (ids, text, why) in [
        (&[3, 3][..], "7", "a read fuel twice"),
        (&[3, 2], "7", "read fuels out of order"),
        (&[2], "some", "not a read fuel"),
    ] {
        assert_eq!(read_fuels(ids, text), Err(DecodeError::Invalid), "{why}");
    }
    assert!(heaps(&[2, 3], "64MiB").is_ok(), "heaps in order");
    for (ids, text, why) in [
        (&[3, 3][..], "64MiB", "a heap twice"),
        (&[3, 2], "64MiB", "heaps out of order"),
        (&[2], "0MiB", "not a heap"),
    ] {
        assert_eq!(heaps(ids, text), Err(DecodeError::Invalid), "{why}");
    }
    assert!(bodies(&[2, 3], "1MiB 9MiB").is_ok(), "bodies in order");
    for (ids, text, why) in [
        (&[3, 3][..], "1MiB 9MiB", "bodies twice"),
        (&[3, 2], "1MiB 9MiB", "bodies out of order"),
        (&[2], "1MiB", "not bodies"),
    ] {
        assert_eq!(bodies(ids, text), Err(DecodeError::Invalid), "{why}");
    }
}

#[test]
fn grants_decode_only_with_their_apps_in_order() {
    let text = |bytes: &[u8]| {
        [
            &u32::try_from(bytes.len()).unwrap().to_le_bytes()[..],
            bytes,
        ]
        .concat()
    };
    let granted = |names: &[&str]| {
        let listed: Vec<u8> = names
            .iter()
            .flat_map(|name| [text(name.as_bytes()), text(b"read:a")].concat())
            .collect();
        let count = u32::try_from(names.len()).unwrap().to_le_bytes();
        let space = [&1_u32.to_le_bytes()[..], &2_u32.to_le_bytes()].concat();
        [&[0; 36][..], &space, &count, &listed, &[0; 32]].concat()
    };
    let read = |names: &[&str]| Apps::decode(&mut Reader::new(&granted(names)), installs);
    let apps = read(&["cart", "shop"]).unwrap();
    assert_eq!(apps.grants(SpaceId::new(2)).count(), 2, "in order");
    assert_eq!(read(&["shop", "shop"]), Err(DecodeError::Invalid), "twice");
    assert_eq!(
        read(&["shop", "cart"]),
        Err(DecodeError::Invalid),
        "out of order"
    );
    let one = [&1_u32.to_le_bytes()[..], &text(b"shop"), &text(b"read:a")].concat();
    let spaces = |ids: &[u32]| {
        let listed: Vec<u8> = ids
            .iter()
            .flat_map(|id| [&id.to_le_bytes()[..], &one].concat())
            .collect();
        let count = u32::try_from(ids.len()).unwrap().to_le_bytes();
        [&[0; 36][..], &count, &listed, &[0; 32]].concat()
    };
    let spread = |ids: &[u32]| Apps::decode(&mut Reader::new(&spaces(ids)), installs);
    assert!(spread(&[2, 3]).is_ok(), "spaces in order");
    assert_eq!(spread(&[3, 3]), Err(DecodeError::Invalid), "a space twice");
    assert_eq!(
        spread(&[3, 2]),
        Err(DecodeError::Invalid),
        "spaces out of order"
    );
}

#[test]
fn stand_ins_decode_only_with_their_apps_in_order() {
    let counted = |count: usize| u32::try_from(count).unwrap().to_le_bytes();
    let one = |name: &str| {
        let length = counted(name.len());
        [&length[..], name.as_bytes(), &7_u64.to_le_bytes()].concat()
    };
    let read = |ids: &[u32], names: &[&str]| {
        let listed: Vec<u8> = names.iter().flat_map(|name| one(name)).collect();
        let count = counted(names.len());
        let of = |id: &u32| [&id.to_le_bytes()[..], &count, &listed].concat();
        let spaces: Vec<u8> = ids.iter().flat_map(of).collect();
        let all = [&[0; 48][..], &counted(ids.len()), &spaces, &[0; 20]].concat();
        Apps::decode(&mut Reader::new(&all), installs)
    };
    let apps = read(&[2, 3], &["shop-pr-1", "shop-pr-2"]).unwrap();
    assert_eq!(apps.leaving(SpaceId::new(3), 7).count(), 2, "in order");
    for (ids, names, why) in [
        (&[3, 3][..], &["shop-pr-1"][..], "a space twice"),
        (&[3, 2], &["shop-pr-1"], "spaces out of order"),
        (&[2], &["shop-pr-1", "shop-pr-1"], "one twice"),
        (&[2], &["shop-pr-2", "shop-pr-1"], "out of order"),
        (&[2], &[], "a space without any"),
    ] {
        assert_eq!(read(ids, names), Err(DecodeError::Invalid), "{why}");
    }
}

#[test]
fn damaged_records_do_not_read() {
    let unknown = holding(WriteBatch::new().put(app_key(SpaceId::new(9), &shop()), vec![0; 20]));
    assert!(Apps::read(&unknown, installs).is_err(), "no such space");
    let short = holding(WriteBatch::new().put(app_key(SpaceId::new(2), &shop()), vec![0; 19]));
    assert!(Apps::read(&short, installs).is_err(), "not a digest");
    let odd = holding(WriteBatch::new().put(writers_key(SpaceId::new(2)), vec![2]));
    assert!(Apps::read(&odd, installs).is_err(), "not a writers record");
    let starving = holding(WriteBatch::new().put(fuel_key(SpaceId::new(2)), vec![0; 7]));
    assert!(
        Apps::read(&starving, installs).is_err(),
        "not a fuel record"
    );
    let cramped = holding(WriteBatch::new().put(heap_key(SpaceId::new(2)), b"64".to_vec()));
    assert!(Apps::read(&cramped, installs).is_err(), "not a heap record");
    let vague = holding(WriteBatch::new().put(searchable_key(SpaceId::new(2)), vec![4]));
    assert!(
        Apps::read(&vague, installs).is_err(),
        "not a searchable record"
    );
    for spelt in ["7/", "none"] {
        let spelt = WriteBatch::new().put(sign_ins_key(SpaceId::new(2)), spelt.as_bytes().to_vec());
        assert!(Apps::read(&holding(spelt), installs).is_err(), "no apps");
    }
    let lost = holding(WriteBatch::new().put(outcalls_key(SpaceId::new(2)), b"a/".to_vec()));
    assert!(Apps::read(&lost, installs).is_err(), "not a place");
    let empty = holding(WriteBatch::new().put(outcalls_key(SpaceId::new(2)), b"none".to_vec()));
    assert!(
        Apps::read(&empty, installs).is_err(),
        "no place is no record"
    );
    let ungranted = holding(WriteBatch::new().put(
        grants_key(SpaceId::new(2), &shop()),
        0_u32.to_le_bytes().to_vec(),
    ));
    assert!(
        Apps::read(&ungranted, installs).is_err(),
        "no grant is no record"
    );
    assert_eq!(
        app_of(&[APPS, &[0, 0, 0, 2], b"a-"].concat()),
        Err(DecodeError::Invalid),
        "not a name"
    );
    assert_eq!(app_of(&[APPS, &[0, 0]].concat()), Err(DecodeError::Invalid));
    assert_eq!(app_of(b"module/"), Err(DecodeError::Invalid), "not an app");
    assert_eq!(
        id_of(&[WRITERS, &[0, 0, 0, 7]].concat(), WRITERS),
        Ok(SpaceId::new(7))
    );
    assert_eq!(id_of(WRITERS, WRITERS), Err(DecodeError::Invalid));
    assert_eq!(id_of(b"x", WRITERS), Err(DecodeError::Invalid));
}
