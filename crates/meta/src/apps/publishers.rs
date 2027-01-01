//! Which jobs of CI services put versions of the apps of a crash fault
//! tolerant space, without a key of their own.
//!
//! Its operator and its controllers enrol them. The meta shard records each
//! apart from the space:
//!
//! ```text
//! publishers/<id u32 BE><number>  the app and the publisher, as text
//! ```
//!
//! A publisher outlives the versions of its app, and goes when the app is
//! uninstalled: whoever may install it no more must not bring it back.

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::ops::Bound;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::Transaction;
use oleaph_jobs::{Publisher, PublisherId, Right};
use oleaph_shard::SpaceId;
use oleaph_storage::{AppName, BucketName, KvStateOn, Medium};

use crate::{Result, Space, SpaceName, Unread};

/// The prefix of every publisher's key.
const PUBLISHERS: &[u8] = b"publishers/";
/// What the name of a bucket comes after.
const BUCKET: &str = "bucket:";
const LIST: &str = "list";
const ADD: &str = "add";
const REMOVE: &str = "remove";

/// A publisher, and the app whose versions it puts in place.
///
/// Its text form is the app, the bucket that the app's files go to, if it has
/// any, and the publisher, such as `shop bucket:site github
/// https://token.actions.githubusercontent.com 123 45
/// .github/workflows/deploy.yml live branch:main`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Enrolment {
    app: AppName,
    bucket: Option<BucketName>,
    publisher: Publisher,
}

impl Enrolment {
    /// `publisher`, for versions of `app`.
    #[must_use]
    pub const fn new(app: AppName, publisher: Publisher) -> Self {
        Self {
            app,
            bucket: None,
            publisher,
        }
    }

    /// The same, whose versions may have files, which go to `bucket`.
    #[must_use]
    pub fn with_files(self, bucket: BucketName) -> Self {
        Self {
            bucket: Some(bucket),
            ..self
        }
    }

    /// The app.
    #[must_use]
    pub const fn app(&self) -> &AppName {
        &self.app
    }

    /// The app that what `right` says is done to: the publisher's own, or the
    /// one that stands in for it for a pull request, unless its name were too
    /// long.
    #[must_use]
    pub fn app_for(&self, right: Right) -> Option<AppName> {
        match right {
            Right::PullRequest(number) | Right::Closing(number) => self.app.stand_in(number),
            Right::Live | Right::Candidate | _ => Some(self.app.clone()),
        }
    }

    /// The bucket that its files go to, if its versions may have any.
    #[must_use]
    pub const fn bucket(&self) -> Option<&BucketName> {
        self.bucket.as_ref()
    }

    /// Who puts versions of it in place.
    #[must_use]
    pub const fn publisher(&self) -> &Publisher {
        &self.publisher
    }
}

/// The publishers of a space, by number.
///
/// Their text form has a line for each: its number and its [`Enrolment`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Publishers(BTreeMap<PublisherId, Enrolment>);

impl Publishers {
    /// Those of `space` that the meta shard's replica whose keys are `kv`
    /// applied: there may be newer ones.
    ///
    /// # Errors
    ///
    /// When `kv` cannot be read, or a record in it does not decode.
    pub fn read<M: Medium>(
        kv: &KvStateOn<M>,
        space: SpaceId,
    ) -> std::result::Result<Self, Unread<M::Error>> {
        let (start, end) = space_keys(space);
        let held = kv.range(Bound::Included(&start), Bound::Excluded(&end));
        let held = held.map(|entry| {
            let (key, value) = entry.map_err(Unread::Medium)?;
            Ok(enrolled(space, &key, &value)?)
        });
        held.collect::<std::result::Result<_, _>>().map(Self)
    }

    /// Those that `each` tells of, by number.
    #[must_use]
    pub fn of(each: impl IntoIterator<Item = (PublisherId, Enrolment)>) -> Self {
        Self(each.into_iter().collect())
    }

    /// Each with its number, in the order of these.
    pub fn iter(&self) -> impl Iterator<Item = (PublisherId, &Enrolment)> {
        self.0.iter().map(|(id, enrolment)| (*id, enrolment))
    }
}

/// What is to become of a space's publishers.
///
/// Its text form is `list`, `add <number> <enrolment>` or `remove
/// <number>`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Enrolling {
    /// Nothing: they are only told.
    List,
    /// One more, with a number drawn at random for it.
    Add(PublisherId, Enrolment),
    /// The one with this number is one no more.
    Remove(PublisherId),
}

/// The text says nothing of publishers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not an app and the publisher of its versions")]
#[non_exhaustive]
pub struct BadEnrolment;

impl fmt::Display for Enrolment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ", self.app)?;
        if let Some(bucket) = &self.bucket {
            write!(f, "{BUCKET}{bucket} ")?;
        }
        write!(f, "{}", self.publisher)
    }
}

impl FromStr for Enrolment {
    type Err = BadEnrolment;

    fn from_str(text: &str) -> std::result::Result<Self, BadEnrolment> {
        let (app, rest) = text.split_once(' ').ok_or(BadEnrolment)?;
        let (bucket, publisher) = match rest.strip_prefix(BUCKET) {
            Some(rest) => {
                let (bucket, publisher) = rest.split_once(' ').ok_or(BadEnrolment)?;
                let bucket = bucket.parse().map_err(|_| BadEnrolment)?;
                (Some(bucket), publisher)
            }
            None => (None, rest),
        };
        Ok(Self {
            app: app.parse().map_err(|_| BadEnrolment)?,
            bucket,
            publisher: publisher.parse().map_err(|_| BadEnrolment)?,
        })
    }
}

/// The number and the enrolment that `text` says.
fn numbered(text: &str) -> std::result::Result<(PublisherId, Enrolment), BadEnrolment> {
    let (id, enrolment) = text.split_once(' ').ok_or(BadEnrolment)?;
    Ok((id.parse().map_err(|_| BadEnrolment)?, enrolment.parse()?))
}

impl fmt::Display for Publishers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.iter()
            .try_for_each(|(id, enrolment)| writeln!(f, "{id} {enrolment}"))
    }
}

impl FromStr for Publishers {
    type Err = BadEnrolment;

    fn from_str(text: &str) -> std::result::Result<Self, BadEnrolment> {
        text.lines()
            .map(numbered)
            .collect::<std::result::Result<_, _>>()
            .map(Self)
    }
}

impl fmt::Display for Enrolling {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::List => f.write_str(LIST),
            Self::Add(id, enrolment) => write!(f, "{ADD} {id} {enrolment}"),
            Self::Remove(id) => write!(f, "{REMOVE} {id}"),
        }
    }
}

impl FromStr for Enrolling {
    type Err = BadEnrolment;

    fn from_str(text: &str) -> std::result::Result<Self, BadEnrolment> {
        if text == LIST {
            return Ok(Self::List);
        }
        match text.split_once(' ') {
            Some((ADD, enrolment)) => {
                numbered(enrolment).map(|(id, enrolment)| Self::Add(id, enrolment))
            }
            Some((REMOVE, id)) => id.parse().map(Self::Remove).map_err(|_| BadEnrolment),
            _ => Err(BadEnrolment),
        }
    }
}

/// Whether [`record`] did what it was to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Entry {
    /// It is so now.
    Made,
    /// Another publisher has the number: nothing changed.
    Taken,
}

/// Records in `txn` what `enrolling` says of the publishers of `space`.
/// Saying it twice changes nothing.
pub(crate) fn record(
    txn: &mut impl Transaction,
    space: SpaceId,
    enrolling: &Enrolling,
) -> Result<Entry> {
    match enrolling {
        Enrolling::List => {}
        Enrolling::Add(id, enrolment) => {
            let key = publisher_key(space, *id);
            let text = enrolment.to_string().into_bytes();
            if txn.get(&key)?.is_some_and(|held| held != text) {
                return Ok(Entry::Taken);
            }
            txn.put(key, text);
        }
        Enrolling::Remove(id) => txn.delete(publisher_key(space, *id)),
    }
    Ok(Entry::Made)
}

/// The publisher `id` that `txn` reads of `space`, if it is one.
pub(crate) fn one(
    txn: &mut impl Transaction,
    space: SpaceId,
    id: PublisherId,
) -> Result<Option<Enrolment>> {
    let Some(record) = txn.get(&publisher_key(space, id))? else {
        return Ok(None);
    };
    let enrolment = std::str::from_utf8(&record).ok();
    let enrolment = enrolment.and_then(|text| text.parse().ok());
    Ok(Some(enrolment.ok_or(DecodeError::Invalid)?))
}

/// The publishers `txn` reads of `space`.
pub(crate) fn read(txn: &mut impl Transaction, space: SpaceId) -> Result<Publishers> {
    let (start, end) = space_keys(space);
    let held = txn.range(Bound::Included(&start), Bound::Excluded(&end))?;
    let held = held.iter().map(|(key, value)| enrolled(space, key, value));
    let publishers: std::result::Result<_, _> = held.collect();
    Ok(Publishers(publishers?))
}

/// The publisher of `space` that is recorded as `value` at `key`.
fn enrolled(
    space: SpaceId,
    key: &[u8],
    value: &[u8],
) -> std::result::Result<(PublisherId, Enrolment), DecodeError> {
    let id = key.strip_prefix(space_key(space).as_slice());
    let id = id.and_then(|id| id.try_into().ok());
    let id = id.ok_or(DecodeError::Invalid)?;
    Ok((PublisherId::new(id), super::spelled(value)?))
}

/// Takes the publishers of `app` off the records of `space`.
pub(crate) fn forget(txn: &mut impl Transaction, space: SpaceId, app: &AppName) -> Result<()> {
    for (id, enrolment) in read(txn, space)?.iter() {
        if enrolment.app() == app {
            txn.delete(publisher_key(space, id));
        }
    }
    Ok(())
}

/// What the keys of the publishers of the space `space` start with.
fn space_key(space: SpaceId) -> Vec<u8> {
    [PUBLISHERS, &space.get().to_be_bytes()].concat()
}

/// The keys that those of the publishers of the space `space` are between.
fn space_keys(space: SpaceId) -> (Vec<u8>, Vec<u8>) {
    let start = space_key(space);
    let end = [start.as_slice(), &[u8::MAX; 17]].concat();
    (start, end)
}

/// The key of the publisher `id` of the space `space`.
fn publisher_key(space: SpaceId, id: PublisherId) -> Vec<u8> {
    [space_key(space).as_slice(), id.as_bytes()].concat()
}

/// What [`enrol`](crate::remote::client::enrol) did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Enrolled {
    /// These are the space's publishers from now on.
    Enrolled(Space, Publishers),
    /// Another publisher of the space has the number. Nothing changed.
    Taken(Space),
    /// Whoever asked is no controller of the space. Nothing changed.
    Uncontrolled(Space),
    /// A Byzantine fault tolerant space's publishers are not recorded here.
    /// Nothing changed.
    Unrecorded(Space),
    /// There is no space of this name. Nothing changed.
    Unknown(SpaceName),
}

const ENROLLED: u8 = 1;
const TAKEN: u8 = 2;
const UNKNOWN: u8 = 3;
const UNRECORDED: u8 = 4;
const UNCONTROLLED: u8 = 5;

impl Enrolled {
    /// Appends
    ///
    /// ```text
    /// 1 enrolled bytes(space) bytes(publishers) | 2 taken bytes(space)
    /// 3 unknown bytes(name) | 4 unrecorded bytes(space)
    /// 5 uncontrolled bytes(space)
    /// ```
    ///
    /// # Errors
    ///
    /// When it is too long for its length to be written.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let (tag, space) = match self {
            Self::Unknown(name) => {
                out.push(UNKNOWN);
                return put_bytes(out, name.as_str().as_bytes());
            }
            Self::Enrolled(space, _) => (ENROLLED, space),
            Self::Taken(space) => (TAKEN, space),
            Self::Unrecorded(space) => (UNRECORDED, space),
            Self::Uncontrolled(space) => (UNCONTROLLED, space),
        };
        out.push(tag);
        space.put(out)?;
        if let Self::Enrolled(_, publishers) = self {
            put_bytes(out, publishers.to_string().as_bytes())?;
        }
        Ok(())
    }

    /// Reads what [`Enrolled::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        let tag: u8 = reader.read()?;
        if tag == UNKNOWN {
            return Ok(Self::Unknown(SpaceName::from_bytes(reader.bytes()?)?));
        }
        let space = Space::decode(reader.bytes()?)?;
        Ok(match tag {
            ENROLLED => Self::Enrolled(space, super::spelled(reader.bytes()?)?),
            TAKEN => Self::Taken(space),
            UNRECORDED => Self::Unrecorded(space),
            UNCONTROLLED => Self::Uncontrolled(space),
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use futures_util::FutureExt as _;
    use oleaph_consensus::{NodeId, Replicated as _};
    use oleaph_crypto::{KeyPurpose, NodeSecret, VerifyingKey};
    use oleaph_jobs::{Grant, Issuer, Source};
    use oleaph_storage::{Install, WriteBatch};
    use proptest::prelude::*;

    use super::*;
    use crate::alone::Alone;
    use crate::registry::space_key as named;
    use crate::{
        Answer, Assurance, Call, Controlling, Enrolled, Installing, Space, SpaceName,
        answer_client, control, enrol, install,
    };

    pub(crate) fn enrolments() -> impl Strategy<Value = Enrolment> {
        let grants = prop_oneof![
            Just(Grant::PullRequests),
            ".{1,8}".prop_map(|branch| Grant::Live(Source::Branch(branch))),
        ];
        let names = ("[a-z]{1,8}", proptest::option::of("[a-z.]{3,8}"));
        (names, any::<(u64, u64)>(), ".{1,8}", grants).prop_map(
            |((app, bucket), (repository, owner), workflow, grant)| {
                let publisher =
                    Publisher::new(Issuer::github(), repository, owner, workflow, grant);
                let enrolment = Enrolment::new(app.parse().unwrap(), publisher.unwrap());
                match bucket.and_then(|bucket| bucket.parse().ok()) {
                    Some(bucket) => enrolment.with_files(bucket),
                    None => enrolment,
                }
            },
        )
    }

    fn ids() -> impl Strategy<Value = PublisherId> {
        any::<[u8; 16]>().prop_map(PublisherId::new)
    }

    pub(crate) fn publishers() -> impl Strategy<Value = Publishers> {
        proptest::collection::btree_map(ids(), enrolments(), 0..4).prop_map(Publishers)
    }

    pub(crate) fn enrollings() -> impl Strategy<Value = Enrolling> {
        prop_oneof![
            Just(Enrolling::List),
            (ids(), enrolments()).prop_map(|(id, enrolment)| Enrolling::Add(id, enrolment)),
            ids().prop_map(Enrolling::Remove),
        ]
    }

    proptest! {
        #[test]
        fn publishers_read_as_they_are_written(publishers in publishers(), enrolling in enrollings()) {
            prop_assert_eq!(publishers.to_string().parse(), Ok(publishers));
            prop_assert_eq!(enrolling.to_string().parse(), Ok(enrolling));
        }
    }

    const PUBLISHER: &str =
        "github https://token.actions.githubusercontent.com 1 2 a.yml live tags";

    #[test]
    fn a_publisher_has_a_bucket_for_the_files_or_none() {
        let read = |app: &str| format!("{app} {PUBLISHER}").parse::<Enrolment>().unwrap();
        assert_eq!(read("shop").bucket(), None);
        let site = read("shop bucket:site");
        assert_eq!(site.bucket(), Some(&"site".parse().unwrap()));
        assert_eq!(site, read("shop").with_files("site".parse().unwrap()));
    }

    #[test]
    fn what_says_nothing_of_publishers_does_not_read() {
        let id = "0".repeat(32);
        for wrong in [
            "",
            "lists",
            "remove",
            "remove 0",
            "add shop",
            &format!("add {id} shop"),
            &format!("add {id} shop bucket:site"),
            &format!("add {id} shop bucket:S {PUBLISHER}"),
            &format!("add {id} shop bucket: {PUBLISHER}"),
        ] {
            assert_eq!(wrong.parse::<Enrolling>(), Err(BadEnrolment), "{wrong}");
        }
    }

    fn name(name: &str) -> SpaceName {
        name.parse().unwrap()
    }

    fn id(seed: u8) -> PublisherId {
        PublisherId::new([seed; 16])
    }

    /// The jobs of the repository `repository`, for `app`.
    fn enrolment(app: &str, repository: u64) -> Enrolment {
        let grant = Grant::Live(Source::Branch("main".to_owned()));
        let publisher = Publisher::new(Issuer::github(), repository, 1, "a.yml".to_owned(), grant);
        Enrolment::new(app.parse().unwrap(), publisher.unwrap())
    }

    /// The meta shard with a space `ledger` its committee keeps, `games`, whose
    /// number follows the default one's, and the default one.
    fn meta() -> Alone {
        let others = [
            ("ledger", SpaceId::new(7), Assurance::Bft),
            ("games", GAMES, Assurance::Cft),
        ];
        let held = others
            .into_iter()
            .fold(WriteBatch::new(), |held, (called, id, assurance)| {
                let mut record = Vec::new();
                Space::new(id, assurance).encode(&mut record).unwrap();
                held.put(named(&name(called)), record)
            });
        Alone::holding(held)
    }

    const GAMES: SpaceId = SpaceId::new(1);

    fn enrols(meta: &Alone, within: &str, enrolling: &Enrolling) -> Enrolled {
        let enrolled = enrol(meta, &name(within), enrolling).now_or_never();
        enrolled.unwrap().unwrap()
    }

    /// The numbers and apps of the publishers of the space called `within`.
    fn listed(meta: &Alone, within: &str) -> Vec<(PublisherId, String)> {
        let Enrolled::Enrolled(space, publishers) = enrols(meta, within, &Enrolling::List) else {
            panic!("{within} has publishers");
        };
        let local = meta.read(|state| Publishers::read(state.kv(), space.id()));
        let local = local.now_or_never().unwrap().unwrap().unwrap();
        assert_eq!(local, publishers, "a replica reads as the leader does");
        let listed = publishers.iter();
        listed
            .map(|(id, enrolment)| (id, enrolment.app().to_string()))
            .collect()
    }

    #[test]
    fn a_space_has_the_publishers_enrolled_in_it() {
        let meta = meta();
        assert_eq!(listed(&meta, "default"), [], "none at first");
        // The largest number there is, which ends the keys of its space.
        let (first, last) = (id(0), id(u8::MAX));
        let shop = Enrolling::Add(last, enrolment("shop", 1));
        for _twice in 0..2 {
            assert!(matches!(
                enrols(&meta, "default", &shop),
                Enrolled::Enrolled(space, publishers)
                    if space == Space::founding() && publishers.iter().count() == 1
            ));
        }
        for (within, app) in [("default", "blog"), ("games", "chess")] {
            let adds = Enrolling::Add(first, enrolment(app, 2));
            drop(enrols(&meta, within, &adds));
        }
        let both = [(first, "blog".to_owned()), (last, "shop".to_owned())];
        assert_eq!(listed(&meta, "default"), both);
        assert_eq!(listed(&meta, "games"), [(first, "chess".to_owned())]);

        let other = Enrolling::Add(last, enrolment("shop", 2));
        assert_eq!(
            enrols(&meta, "default", &other),
            Enrolled::Taken(Space::founding()),
            "the number is another's"
        );
        for _twice in 0..2 {
            drop(enrols(&meta, "default", &Enrolling::Remove(first)));
            assert_eq!(listed(&meta, "default"), both[1..]);
        }
        assert_eq!(listed(&meta, "games").len(), 1, "a space's own");
    }

    //= docs/apps.md#let-a-ci-service-publish-an-app
    //# Uninstalling an app removes its publishers.
    #[test]
    fn an_app_that_is_uninstalled_loses_its_publishers() {
        let meta = meta();
        for (seed, within, app) in [
            (1, "default", "shop"),
            (2, "default", "blog"),
            (3, "default", "shop"),
            (4, "games", "shop"),
        ] {
            let adds = Enrolling::Add(id(seed), enrolment(app, 1));
            drop(enrols(&meta, within, &adds));
        }
        let removal = Install::Removal("shop".parse().unwrap());
        let removed = install(&meta, &name("default"), &removal).now_or_never();
        assert!(matches!(removed, Some(Ok(Installing::Installed(_)))));
        assert_eq!(listed(&meta, "default"), [(id(2), "blog".to_owned())]);
        assert_eq!(listed(&meta, "games").len(), 1, "another space's app");
    }

    #[test]
    fn a_committee_and_a_space_that_is_not_have_no_publishers_here() {
        let meta = meta();
        assert!(matches!(
            enrols(&meta, "ledger", &Enrolling::List),
            Enrolled::Unrecorded(space) if space.id() == SpaceId::new(7)
        ));
        assert_eq!(
            enrols(&meta, "nowhere", &Enrolling::List),
            Enrolled::Unknown(name("nowhere"))
        );
    }

    fn key(seed: u8) -> VerifyingKey {
        NodeSecret::from_seed([seed; 32]).public_key(KeyPurpose::Transport)
    }

    #[test]
    fn a_controller_enrols_and_a_stranger_does_not_even_read() {
        let meta = meta();
        let them = key(1).to_string().parse().unwrap();
        let controlled = control(&meta, &name("default"), &them).now_or_never();
        assert!(matches!(controlled, Some(Ok(Controlling::Controlled(..)))));
        let asks = |seed, enrolling: &Enrolling| {
            let call = Call::Enrol(name("default"), enrolling.clone());
            answer_client(&meta, &call, &key(seed))
                .now_or_never()
                .unwrap()
        };
        let adds = Enrolling::Add(id(1), enrolment("shop", 1));
        for enrolling in [&adds, &Enrolling::List, &Enrolling::Remove(id(1))] {
            assert_eq!(
                asks(2, enrolling),
                Some(Answer::Enrolled(Enrolled::Uncontrolled(Space::founding())))
            );
        }
        assert_eq!(listed(&meta, "default"), [], "nothing changed");
        assert!(matches!(
            asks(1, &adds),
            Some(Answer::Enrolled(Enrolled::Enrolled(..)))
        ));
        assert_eq!(listed(&meta, "default").len(), 1);
    }

    /// The leader of the meta shard, which a controller of key 1 asks.
    struct Leader(Alone);

    impl crate::Ask for Leader {
        async fn ask(
            &self,
            _: NodeId,
            _: &oleaph_consensus::Peer,
            call: &Call,
        ) -> io::Result<Answer> {
            let answer = answer_client(&self.0, call, &key(1)).await;
            answer.ok_or_else(|| io::Error::other("not a client's to ask"))
        }
    }

    #[test]
    fn a_controller_enrols_from_afar() {
        let leader = Leader(meta());
        let them = key(1).to_string().parse().unwrap();
        drop(control(&leader.0, &name("default"), &them).now_or_never());
        let at = oleaph_consensus::Peer::new(
            ([127, 0, 0, 1], 7000).into(),
            NodeSecret::from_seed([9; 32]).transport_key(),
        );
        let nodes = BTreeMap::from([(NodeId::new(1), at)]);
        let adds = Enrolling::Add(id(1), enrolment("shop", 1));
        let enrolled = crate::Outside::new(&nodes, &leader)
            .enrol(name("default"), adds)
            .now_or_never();
        assert!(matches!(enrolled, Some(Ok(Enrolled::Enrolled(..)))));
        assert_eq!(listed(&leader.0, "default").len(), 1);
    }
}
