//! The apps the operator installs in each crash fault tolerant space,
//! and whether only they may write it.
//!
//! The meta shard records them apart from the space:
//!
//! ```text
//! app/<id u32 BE><name>   the digests of the app's versions: the one it
//!                         runs, those it ran before and those tried
//! writers/<id u32 BE>     1 when only apps may write the space
//! fuel/<id u32 BE>        the fuel a call may burn, u64 LE
//! readfuel/<id u32 BE>    the fuel a call that only reads may burn, as text
//! outcalls/<id u32 BE>    where its apps may call out to, as text
//! signins/<id u32 BE>     the apps whose sign-ins it takes, as text
//! searchable/<id u32 BE>  1 when its replicas index values' text, 2
//!                         when they also judge searches unless asked
//! recording/<id u32 BE>     `kept` when its replicas keep what writes changed
//! grants/<id u32 BE><name> the keys outside its area the app may
//!                         reach, and the graph, as text, such as
//!                         `read:users/ write:orders/ read-graph`
//! revisions/<id u32 BE>   how often the versions its apps keep changed,
//!                         u64 LE
//! limits/<id u32 BE><name> what the app may spend, as text, such as
//!                         `stores 1000000 burns none`
//! ```
//!
//! and the bodies of the versions as [`bodies`] does, what apps spent as
//! [`spending`] keeps it, and who else may install
//! apps as [`controllers`], [`publishers`] and [`publications`] do, and what
//! an app that has yet to be set up is told, and why one failed to be, as
//! [`starting`] does, and which formats the apps' data may be in, as [`data`]
//! does. Who gave an app which version is told as [`history`]
//! keeps it, and how far a version is that some people get first as
//! [`rollouts`] does, and what nobody may ask an app for a while as [`pauses`]
//! does.
//!
//! A space without a `writers` record lets anyone write it, one
//! without a `fuel` record gives each call [`Fuel::DEFAULT`], one
//! without a `readfuel` record each that only reads [`ReadFuel::DEFAULT`], one
//! without an `outcalls` record lets its apps call nowhere, one
//! without a `signins` record takes nobody's sign-ins, and one
//! without a `searchable` record is not indexed for search, one without a
//! `recording` record keeps no changes, and an app
//! without a `grants` record reaches nothing outside its area, one
//! without a `limits` record may spend without limit. Each node
//! has the shards it leads install what their space's records say,
//! one [`Install`] command at a time: the records are what the operator
//! asked for, and the shards follow.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::ops::Bound;
use std::str::FromStr;

use oleaph_changes::Change;
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::Transaction;
use oleaph_data::Format;
use oleaph_shard::SpaceId;
use oleaph_storage::{
    Allowance, AppName, Bodies, Config, Curb, Debut, Destinations, Digest, Edition, Editions, Fuel,
    Grants, Heap, Install, KvStateOn, Lacked, Limits, Manifest, Medium, Pauses, ReadFuel,
    Recording, Revision, Searchable, SignIns, Sizes, Spent, Start, Unadmitted, Writers,
};

use self::data::stand_ins::{Leaving, STANDS, STANDS_END};
use self::data::starting::{CONFIGS, CONFIGS_END, FAILED, FAILED_END};
use self::data::{DATA, DATA_END, Data, Misfit, stand_ins, starting};
use self::history::Act;
use self::history::pauses::{self, PAUSES, PAUSES_END};
use self::spending::{
    SPENT, SPENT_END, WINDOWS, WINDOWS_END, Window, spent_by, spent_of, window_key,
};
use crate::Unread;
use crate::space::{Space, SpaceName};

pub(crate) mod bodies;
pub(crate) mod controllers;
pub(crate) mod data;
pub(crate) mod history;
pub(crate) mod publications;
pub(crate) mod publishers;
pub(crate) mod rollouts;
pub(crate) mod spending;

pub(crate) use spending::spend;
pub use spending::{Day, Spending};

/// The prefix of every app's key.
const APPS: &[u8] = b"app/";
/// The first key after every app's.
const APPS_END: &[u8] = b"app0";
/// The prefix of every space's revision's key.
const REVISIONS: &[u8] = b"revisions/";
/// The first key after every space's revision's.
const REVISIONS_END: &[u8] = b"revisions0";
/// The prefix of every space's writers' key.
const WRITERS: &[u8] = b"writers/";
/// The first key after every space's writers'.
const WRITERS_END: &[u8] = b"writers0";
/// The prefix of every space's fuel's key.
const FUELS: &[u8] = b"fuel/";
/// The first key after every space's fuel's.
const FUELS_END: &[u8] = b"fuel0";
/// The prefix of the key of every space's fuel of reads.
const READ_FUELS: &[u8] = b"readfuel/";
/// The first key after those of every space's fuel of reads.
const READ_FUELS_END: &[u8] = b"readfuel0";
/// The prefix of every space's heap's key.
const HEAPS: &[u8] = b"heap/";
/// The first key after every space's heap's.
const HEAPS_END: &[u8] = b"heap0";
/// The prefix of the key of every space's bodies' bounds.
const BODIES: &[u8] = b"bodies/";
/// The first key after those of every space's bodies' bounds.
const BODIES_END: &[u8] = b"bodies0";
/// The prefix of every space's destinations' key.
const OUTCALLS: &[u8] = b"outcalls/";
/// The first key after every space's destinations'.
const OUTCALLS_END: &[u8] = b"outcalls0";
/// The prefix of the key of whose sign-ins every space takes.
const SIGN_INS: &[u8] = b"signins/";
/// The first key after those of whose sign-ins every space takes.
const SIGN_INS_END: &[u8] = b"signins0";
/// The prefix of every space's searchable record's key.
const SEARCHABLE: &[u8] = b"searchable/";
/// The first key after every space's searchable record's.
const SEARCHABLE_END: &[u8] = b"searchable0";
/// The prefix of every space's recording record's key.
const RECORDING: &[u8] = b"recording/";
/// The first key after every space's recording record's.
const RECORDING_END: &[u8] = b"recording0";
/// The prefix of every app's grants' key.
const GRANTS: &[u8] = b"grants/";
/// The first key after every app's grants'.
const GRANTS_END: &[u8] = b"grants0";
/// The prefix of every app's limits' key.
const LIMITS: &[u8] = b"limits/";
/// The first key after every app's limits'.
const LIMITS_END: &[u8] = b"limits0";
/// The prefix of every space's sizes' key.
const SIZES: &[u8] = b"sizes/";
/// The record of [`Writers::Apps`].
const ONLY_APPS: u8 = 1;
/// The record of [`Searchable::Text`].
const TEXT: u8 = 1;
/// The record of [`Searchable::Judged`].
const JUDGED: u8 = 2;
/// The record of [`Searchable::Reranked`].
const RERANKED: u8 = 3;

/// The apps installed in each space, the spaces only apps
/// write, and the fuel, the heap and the bodies of those whose calls may use other
/// than [`Allowance::DEFAULT`], as the meta shard records them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Apps {
    installed: BTreeMap<SpaceId, BTreeMap<AppName, Editions>>,
    guarded: BTreeSet<SpaceId>,
    fuels: BTreeMap<SpaceId, Fuel>,
    read_fuels: BTreeMap<SpaceId, ReadFuel>,
    heaps: BTreeMap<SpaceId, Heap>,
    bodies: BTreeMap<SpaceId, Bodies>,
    destinations: BTreeMap<SpaceId, Destinations>,
    sign_ins: BTreeMap<SpaceId, SignIns>,
    searchable: BTreeMap<SpaceId, Searchable>,
    recording: BTreeMap<SpaceId, Recording>,
    grants: BTreeMap<SpaceId, BTreeMap<AppName, Grants>>,
    /// What each app spent on all the space's shards together.
    spent: BTreeMap<SpaceId, BTreeMap<AppName, Spent>>,
    /// What each app with limits may spend, and the window of its day.
    limits: BTreeMap<SpaceId, Limited>,
    /// Until when each stand-in for a pull request lasts, in seconds since
    /// 1970.
    stands: BTreeMap<SpaceId, BTreeMap<AppName, u64>>,
    /// How often the versions that the apps of each space keep changed.
    revisions: BTreeMap<SpaceId, Revision>,
    /// What the setup of each app is told that is told anything.
    configs: BTreeMap<SpaceId, BTreeMap<AppName, Config>>,
    /// Why each app is not installed whose setup failed.
    failed: BTreeMap<SpaceId, BTreeMap<AppName, String>>,
    /// The formats of the data of each app where they change.
    changing: BTreeMap<SpaceId, BTreeMap<AppName, Data>>,
    /// What nobody may ask each app for a while, of those with any such.
    pauses: BTreeMap<SpaceId, BTreeMap<AppName, Pauses>>,
}

impl Apps {
    /// The apps installed in `space`, each with the versions of it
    /// kept, by name.
    pub(crate) fn of(&self, space: SpaceId) -> impl Iterator<Item = (&AppName, &Editions)> {
        self.installed.get(&space).into_iter().flatten()
    }

    /// The apps of `space` that stood in for another one for a pull request and
    /// are to leave its shards at `now`, in seconds since 1970, by name.
    pub(crate) fn leaving(
        &self,
        space: SpaceId,
        now: u64,
    ) -> impl Iterator<Item = (&AppName, Leaving)> {
        let installed = self.installed.get(&space);
        let is_there = move |app: &AppName| installed.is_some_and(|apps| apps.contains_key(app));
        let stands = self.stands.get(&space).into_iter().flatten();
        stands.filter_map(move |(app, until)| {
            let removed = (!is_there(app)).then_some(Leaving::Erased);
            Some((app, stand_ins::leaving(*until, now).or(removed)?))
        })
    }

    /// How often the versions that the apps of `space` keep changed.
    #[must_use]
    pub(crate) fn revision(&self, space: SpaceId) -> Revision {
        self.revisions.get(&space).copied().unwrap_or_default()
    }

    /// Who may write `space`: [`Writers::Anyone`] unless the operator
    /// said only its apps.
    #[must_use]
    pub(crate) fn writers(&self, space: SpaceId) -> Writers {
        if self.guarded.contains(&space) {
            Writers::Apps
        } else {
            Writers::Anyone
        }
    }

    /// What a call in `space` may use: what [`Allowance::DEFAULT`] says
    /// but for what the operator said.
    #[must_use]
    pub(crate) fn allowance(&self, space: SpaceId) -> Allowance {
        let fuel = self.fuels.get(&space).copied().unwrap_or_default();
        let read_fuel = self.read_fuels.get(&space).copied();
        let heap = self.heaps.get(&space).copied().unwrap_or_default();
        let bodies = self.bodies.get(&space).copied().unwrap_or_default();
        Allowance::new(fuel, read_fuel.unwrap_or_default(), heap, bodies)
    }

    /// The apps whose sign-ins `space` takes: none unless the operator said
    /// which.
    pub(crate) fn sign_ins(&self, space: SpaceId) -> SignIns {
        self.sign_ins.get(&space).cloned().unwrap_or_default()
    }

    /// Where the apps of `space` may call out to: nowhere unless the
    /// operator said where.
    #[must_use]
    pub(crate) fn destinations(&self, space: SpaceId) -> Destinations {
        self.destinations.get(&space).cloned().unwrap_or_default()
    }

    /// Whether the replicas of `space` index its values for search:
    /// [`Searchable::Not`] unless the operator said so.
    #[must_use]
    pub(crate) fn searchable(&self, space: SpaceId) -> Searchable {
        self.searchable.get(&space).copied().unwrap_or_default()
    }

    /// Whether the replicas of `space` keep what each write changed.
    #[must_use]
    pub(crate) fn recording(&self, space: SpaceId) -> Recording {
        self.recording.get(&space).copied().unwrap_or_default()
    }

    /// What each app of `space` granted any keys outside its area
    /// may reach, by name.
    pub(crate) fn grants(&self, space: SpaceId) -> impl Iterator<Item = (&AppName, &Grants)> {
        self.grants.get(&space).into_iter().flatten()
    }

    /// What the setup of each app of `space` is told that is told anything,
    /// by name.
    pub(crate) fn configs(&self, space: SpaceId) -> impl Iterator<Item = (&AppName, &Config)> {
        self.configs.get(&space).into_iter().flatten()
    }

    /// Why each app of `space` is not installed whose setup failed, by name.
    pub(crate) fn failed(&self, space: SpaceId) -> impl Iterator<Item = (&AppName, &str)> {
        let failed = self.failed.get(&space).into_iter().flatten();
        failed.map(|(app, reason)| (app, reason.as_str()))
    }

    /// Each app of `space` whose shards are to say how far they are with a
    /// change of the format of its data, by name.
    pub(crate) fn changing(&self, space: SpaceId) -> impl Iterator<Item = &AppName> {
        self.changing
            .get(&space)
            .into_iter()
            .flat_map(BTreeMap::keys)
    }

    /// What each app of `space` that spent anything spent on all its
    /// shards together, by name.
    pub(crate) fn spent(&self, space: SpaceId) -> impl Iterator<Item = (&AppName, Spent)> {
        self.spent
            .get(&space)
            .into_iter()
            .flatten()
            .map(|(app, spent)| (app, *spent))
    }

    /// What nobody may ask each app of `space` for a while that has any such,
    /// by name.
    pub(crate) fn pauses(&self, space: SpaceId) -> impl Iterator<Item = (&AppName, &Pauses)> {
        self.pauses.get(&space).into_iter().flatten()
    }

    /// What each app of `space` with limits may spend, by name.
    pub(crate) fn limits(&self, space: SpaceId) -> impl Iterator<Item = (&AppName, Limits)> {
        self.limits
            .get(&space)
            .into_iter()
            .flatten()
            .map(|(app, (limits, _))| (app, *limits))
    }

    /// What curbs each app of `space` that spent more than its limits
    /// let it, the fuel counted from the start of `today`, by name.
    pub(crate) fn curbs(
        &self,
        space: SpaceId,
        today: Day,
    ) -> impl Iterator<Item = (&AppName, Curb)> {
        let spent = self.spent.get(&space);
        self.limits
            .get(&space)
            .into_iter()
            .flatten()
            .filter_map(move |(app, (limits, window))| {
                let total = spent
                    .and_then(|apps| apps.get(app))
                    .copied()
                    .unwrap_or_default();
                let curb = limits.curb(total.stored(), window.burned_on(today, total.fuel()));
                (curb != Curb::Free).then_some((app, curb))
            })
    }

    /// What the records in `kv` say, for the spaces `installs` lets
    /// apps be installed in.
    pub(crate) fn read<M: Medium>(
        kv: &KvStateOn<M>,
        installs: impl Fn(SpaceId) -> Result<SpaceId, DecodeError>,
    ) -> Result<Self, Unread<M::Error>> {
        let mut apps = Self::default();
        for entry in kv.range(Bound::Included(APPS), Bound::Excluded(APPS_END)) {
            let (key, value) = entry.map_err(Unread::Medium)?;
            let (id, app) = app_of(&key)?;
            let mut reader = Reader::new(value.as_ref());
            let editions = Editions::decode(&mut reader)?;
            reader.finish()?;
            let _earlier = apps
                .installed
                .entry(installs(id)?)
                .or_default()
                .insert(app, editions);
        }
        for entry in kv.range(Bound::Included(REVISIONS), Bound::Excluded(REVISIONS_END)) {
            let (key, value) = entry.map_err(Unread::Medium)?;
            let _earlier = apps
                .revisions
                .insert(installs(id_of(&key, REVISIONS)?)?, revision_of(&value)?);
        }
        for entry in kv.range(Bound::Included(WRITERS), Bound::Excluded(WRITERS_END)) {
            let (key, value) = entry.map_err(Unread::Medium)?;
            if value.as_ref() != [ONLY_APPS] {
                return Err(DecodeError::Invalid.into());
            }
            let _new = apps.guarded.insert(installs(id_of(&key, WRITERS)?)?);
        }
        for entry in kv.range(Bound::Included(FUELS), Bound::Excluded(FUELS_END)) {
            let (key, value) = entry.map_err(Unread::Medium)?;
            let fuel: [u8; 8] = value
                .as_ref()
                .try_into()
                .map_err(|_| DecodeError::Invalid)?;
            let _earlier = apps.fuels.insert(
                installs(id_of(&key, FUELS)?)?,
                Fuel::new(u64::from_le_bytes(fuel)),
            );
        }
        apps.read_fuels = spelled_of(kv, (READ_FUELS, READ_FUELS_END), &installs)?;
        apps.heaps = spelled_of(kv, (HEAPS, HEAPS_END), &installs)?;
        apps.bodies = spelled_of(kv, (BODIES, BODIES_END), &installs)?;
        for entry in kv.range(Bound::Included(OUTCALLS), Bound::Excluded(OUTCALLS_END)) {
            let (key, value) = entry.map_err(Unread::Medium)?;
            let _earlier = apps
                .destinations
                .insert(installs(id_of(&key, OUTCALLS)?)?, destinations(&value)?);
        }
        for entry in kv.range(Bound::Included(SIGN_INS), Bound::Excluded(SIGN_INS_END)) {
            let (key, value) = entry.map_err(Unread::Medium)?;
            let space = installs(id_of(&key, SIGN_INS)?)?;
            let _earlier = apps.sign_ins.insert(space, sign_ins(&value)?);
        }
        for entry in kv.range(Bound::Included(SEARCHABLE), Bound::Excluded(SEARCHABLE_END)) {
            let (key, value) = entry.map_err(Unread::Medium)?;
            let [record] = value.as_ref() else {
                return Err(DecodeError::Invalid.into());
            };
            let _new = apps
                .searchable
                .insert(installs(id_of(&key, SEARCHABLE)?)?, searchable_of(*record)?);
        }
        apps.recording = spelled_of(kv, (RECORDING, RECORDING_END), &installs)?;
        apps.grants = named_of(kv, (GRANTS, GRANTS_END), &installs, granted)?;
        for entry in kv.range(Bound::Included(SPENT), Bound::Excluded(SPENT_END)) {
            let (key, value) = entry.map_err(Unread::Medium)?;
            let (id, app) = spent_by(&key)?;
            let total = apps
                .spent
                .entry(installs(id)?)
                .or_default()
                .entry(app)
                .or_default();
            *total = total.plus(spent_of(&value)?);
        }
        apps.limits = limits_in(kv, &installs)?;
        for entry in kv.range(Bound::Included(STANDS), Bound::Excluded(STANDS_END)) {
            let (key, until) = entry.map_err(Unread::Medium)?;
            let (id, app) = named_in(&key, STANDS)?;
            let stands = apps.stands.entry(installs(id)?).or_default();
            let _earlier = stands.insert(app, stand_ins::read(&until)?);
        }
        apps.configs = named_of(kv, (CONFIGS, CONFIGS_END), &installs, starting::told)?;
        apps.failed = named_of(kv, (FAILED, FAILED_END), &installs, spelled)?;
        apps.changing = named_of(kv, (DATA, DATA_END), &installs, data::held)?;
        for of in apps.changing.values_mut() {
            of.retain(|_, data| data.changes());
        }
        apps.changing.retain(|_, of| !of.is_empty());
        apps.pauses = named_of(kv, (PAUSES, PAUSES_END), &installs, pauses::told)?;
        Ok(apps)
    }

    /// Writes `count u32 | (space u32 | count u32 | (name |
    /// versions)*)* | count u32 | space u32* | count u32 | (space u32 |
    /// fuel u64)* | (count u32 | (space u32 | record)*){3} | count u32 |
    /// (space u32 | destinations)* | count u32 | (space u32 | sign-ins)* |
    /// count u32 | (space u32 | record u8)* | count u32 | (space u32 | count u32 | (name | grants)*)* |
    /// count u32 | (space u32 | count u32 | (name | fuel u64 | stored
    /// u64)*)* | count u32 | (space u32 | count u32 | (name | limits |
    /// day u64 | fuel u64)*)* | count u32 | (space u32 | count u32 | (name |
    /// until u64)*)* | count u32 | (space u32 | revision u64)* | (count u32 |
    /// (space u32 | count u32 | (name | text)*)*){2} | count u32 | (space u32 |
    /// count u32 | (name | data)*)* | count u32 | (space u32 | count u32 | (name |
    /// pauses)*)*`: the apps of each space that has any, then
    /// the spaces only apps write, then the fuel, the fuel of reads, the
    /// memory, the bodies and the destinations of each space that records
    /// them, whose sign-ins each that takes any does, then the spaces indexed
    /// for search, then the grants of each
    /// app granted any, what each app that spent anything spent, the
    /// limits and the window of each app with limits, until when each
    /// stand-in for a pull request lasts, the revision of each space whose
    /// apps ever changed, what each app's setup is told and why each that
    /// failed did, the formats of the data of each app where they change, and
    /// what nobody may ask each app for a while, all in order, the
    /// records of reads, memory and bodies, the destinations, the sign-ins, the grants,
    /// the limits and the pauses as text, length prefixed.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_count(out, self.installed.len())?;
        for (id, apps) in &self.installed {
            out.extend_from_slice(&id.get().to_le_bytes());
            put_count(out, apps.len())?;
            for (app, editions) in apps {
                put_bytes(out, app.as_str().as_bytes())?;
                editions.encode(out);
            }
        }
        put_count(out, self.guarded.len())?;
        for id in &self.guarded {
            out.extend_from_slice(&id.get().to_le_bytes());
        }
        put_count(out, self.fuels.len())?;
        for (id, fuel) in &self.fuels {
            out.extend_from_slice(&id.get().to_le_bytes());
            out.extend_from_slice(&fuel.get().to_le_bytes());
        }
        put_spelt(out, &self.read_fuels)?;
        put_spelt(out, &self.heaps)?;
        put_spelt(out, &self.bodies)?;
        put_spelt(out, &self.destinations)?;
        put_spelt(out, &self.sign_ins)?;
        put_count(out, self.searchable.len())?;
        for (id, searchable) in &self.searchable {
            out.extend_from_slice(&id.get().to_le_bytes());
            out.push(record_of(*searchable));
        }
        put_spelt(out, &self.recording)?;
        put_named(out, &self.grants, spelt)?;
        put_count(out, self.spent.len())?;
        for (id, apps) in &self.spent {
            out.extend_from_slice(&id.get().to_le_bytes());
            put_count(out, apps.len())?;
            for (app, spent) in apps {
                put_bytes(out, app.as_str().as_bytes())?;
                out.extend_from_slice(&spent.fuel().to_le_bytes());
                out.extend_from_slice(&spent.stored().to_le_bytes());
            }
        }
        put_count(out, self.limits.len())?;
        for (id, apps) in &self.limits {
            out.extend_from_slice(&id.get().to_le_bytes());
            put_count(out, apps.len())?;
            for (app, (limits, window)) in apps {
                put_bytes(out, app.as_str().as_bytes())?;
                put_bytes(out, limits.to_string().as_bytes())?;
                out.extend_from_slice(&window.encode());
            }
        }
        put_count(out, self.stands.len())?;
        for (id, apps) in &self.stands {
            out.extend_from_slice(&id.get().to_le_bytes());
            put_count(out, apps.len())?;
            for (app, until) in apps {
                put_bytes(out, app.as_str().as_bytes())?;
                out.extend_from_slice(&until.to_le_bytes());
            }
        }
        put_count(out, self.revisions.len())?;
        for (id, revision) in &self.revisions {
            out.extend_from_slice(&id.get().to_le_bytes());
            out.extend_from_slice(&revision.get().to_le_bytes());
        }
        put_named(out, &self.configs, |config| config.bytes().into())?;
        put_named(out, &self.failed, |reason| reason.as_bytes().into())?;
        put_count(out, self.changing.len())?;
        for (id, apps) in &self.changing {
            out.extend_from_slice(&id.get().to_le_bytes());
            put_count(out, apps.len())?;
            for (app, data) in apps {
                put_bytes(out, app.as_str().as_bytes())?;
                data.encode(out)?;
            }
        }
        put_named(out, &self.pauses, spelt)?;
        Ok(())
    }

    /// Reads what [`Apps::encode`] wrote off the front of `reader`, for
    /// the spaces `installs` lets apps be installed in.
    pub(crate) fn decode(
        reader: &mut Reader<'_>,
        installs: impl Fn(SpaceId) -> Result<SpaceId, DecodeError>,
    ) -> Result<Self, DecodeError> {
        let installed = by_space(reader, &installs, |reader| filled(decode_apps(reader)?))?;
        let mut guarded = BTreeSet::new();
        for _ in 0..reader.read::<u32>()? {
            let id = installs(SpaceId::new(reader.read()?))?;
            if guarded.last().is_some_and(|last| *last >= id) {
                return Err(DecodeError::Invalid);
            }
            let _new = guarded.insert(id);
        }
        Ok(Self {
            installed,
            guarded,
            fuels: by_space(reader, &installs, |reader| Ok(Fuel::new(reader.read()?)))?,
            read_fuels: by_space(reader, &installs, |reader| spelled(reader.bytes()?))?,
            heaps: by_space(reader, &installs, |reader| spelled(reader.bytes()?))?,
            bodies: by_space(reader, &installs, |reader| spelled(reader.bytes()?))?,
            destinations: by_space(reader, &installs, |reader| {
                let named = destinations(reader.bytes()?)?;
                if named == Destinations::NONE {
                    return Err(DecodeError::Invalid);
                }
                Ok(named)
            })?,
            sign_ins: by_space(reader, &installs, |reader| sign_ins(reader.bytes()?))?,
            searchable: by_space(reader, &installs, |reader| searchable_of(reader.read()?))?,
            recording: by_space(reader, &installs, |reader| spelled(reader.bytes()?))?,
            grants: by_space(reader, &installs, |reader| {
                filled(decode_named(reader, granted)?)
            })?,
            spent: by_space(reader, &installs, |reader| filled(decode_spent(reader)?))?,
            limits: by_space(reader, &installs, |reader| filled(decode_limits(reader)?))?,
            stands: by_space(reader, &installs, |reader| filled(decode_stands(reader)?))?,
            revisions: by_space(reader, &installs, |reader| {
                Ok(Revision::new(reader.read()?))
            })?,
            configs: by_space(reader, &installs, |reader| {
                filled(decode_named(reader, starting::told)?)
            })?,
            failed: by_space(reader, &installs, |reader| {
                filled(decode_named(reader, spelled)?)
            })?,
            changing: by_space(reader, &installs, |reader| {
                filled(by_name(reader, Data::decode)?)
            })?,
            pauses: by_space(reader, &installs, |reader| {
                filled(decode_named(reader, pauses::told)?)
            })?,
        })
    }
}

/// Reads `count u32 | (space u32 | value)*` off the front of `reader`,
/// the spaces in order and each one `installs` lets by, and each value
/// as `value` reads it.
fn by_space<V>(
    reader: &mut Reader<'_>,
    installs: impl Fn(SpaceId) -> Result<SpaceId, DecodeError>,
    value: impl Fn(&mut Reader<'_>) -> Result<V, DecodeError>,
) -> Result<BTreeMap<SpaceId, V>, DecodeError> {
    let mut values = BTreeMap::new();
    for _ in 0..reader.read::<u32>()? {
        let id = installs(SpaceId::new(reader.read()?))?;
        if values.last_key_value().is_some_and(|(last, _)| *last >= id) {
            return Err(DecodeError::Invalid);
        }
        let _new = values.insert(id, value(reader)?);
    }
    Ok(values)
}

/// `apps`, unless there are none: a space without any is not listed.
fn filled<V>(apps: BTreeMap<AppName, V>) -> Result<BTreeMap<AppName, V>, DecodeError> {
    if apps.is_empty() {
        return Err(DecodeError::Invalid);
    }
    Ok(apps)
}

/// Reads `count u32 | (name | fuel u64 | stored u64)*` off the front of
/// `reader`, the names in order.
fn decode_spent(reader: &mut Reader<'_>) -> Result<BTreeMap<AppName, Spent>, DecodeError> {
    let mut apps: BTreeMap<AppName, Spent> = BTreeMap::new();
    for _ in 0..reader.read::<u32>()? {
        let app = spelled(reader.bytes()?)?;
        if apps.last_key_value().is_some_and(|(last, _)| *last >= app) {
            return Err(DecodeError::Invalid);
        }
        let _new = apps.insert(app, Spent::new(reader.read()?, reader.read()?));
    }
    Ok(apps)
}

/// Reads `count u32 | (name | limits | window)*` off the front of
/// `reader`, the names in order.
fn decode_limits(
    reader: &mut Reader<'_>,
) -> Result<BTreeMap<AppName, (Limits, Window)>, DecodeError> {
    by_name(reader, |reader| {
        let limits: Limits = spelled(reader.bytes()?)?;
        Ok((limits, Window::decode(reader.take(16)?)?))
    })
}

/// Reads `count u32 | (name | until u64)*` off the front of `reader`, the
/// names in order.
fn decode_stands(reader: &mut Reader<'_>) -> Result<BTreeMap<AppName, u64>, DecodeError> {
    by_name(reader, Reader::read)
}

/// Reads `count u32 | (name | bytes(value))*` off the front of `reader`, the
/// names in order, and each value as `value` reads it.
fn decode_named<V>(
    reader: &mut Reader<'_>,
    value: impl Fn(&[u8]) -> Result<V, DecodeError>,
) -> Result<BTreeMap<AppName, V>, DecodeError> {
    by_name(reader, |reader| value(reader.bytes()?))
}

/// Reads `count u32 | (name | value)*` off the front of `reader`, the names in
/// order, and each value as `value` reads it off there.
fn by_name<'bytes, V>(
    reader: &mut Reader<'bytes>,
    value: impl Fn(&mut Reader<'bytes>) -> Result<V, DecodeError>,
) -> Result<BTreeMap<AppName, V>, DecodeError> {
    let mut apps: BTreeMap<AppName, V> = BTreeMap::new();
    for _ in 0..reader.read::<u32>()? {
        let app = spelled(reader.bytes()?)?;
        if apps.last_key_value().is_some_and(|(last, _)| *last >= app) {
            return Err(DecodeError::Invalid);
        }
        let _new = apps.insert(app, value(reader)?);
    }
    Ok(apps)
}

/// Appends `count u32 | (space u32 | count u32 | (name | bytes(value))*)*`,
/// each value as `bytes` writes it.
fn put_named<V>(
    out: &mut Vec<u8>,
    named: &BTreeMap<SpaceId, BTreeMap<AppName, V>>,
    bytes: impl Fn(&V) -> Cow<'_, [u8]>,
) -> io::Result<()> {
    put_count(out, named.len())?;
    for (id, apps) in named {
        out.extend_from_slice(&id.get().to_le_bytes());
        put_count(out, apps.len())?;
        for (app, value) in apps {
            put_bytes(out, app.as_str().as_bytes())?;
            put_bytes(out, &bytes(value))?;
        }
    }
    Ok(())
}

/// Appends `count u32 | (space u32 | bytes(text))*`, what each space said.
fn put_spelt(out: &mut Vec<u8>, spelt: &BTreeMap<SpaceId, impl ToString>) -> io::Result<()> {
    put_count(out, spelt.len())?;
    for (id, said) in spelt {
        out.extend_from_slice(&id.get().to_le_bytes());
        put_bytes(out, said.to_string().as_bytes())?;
    }
    Ok(())
}

/// `value` as text, for [`put_named`].
fn spelt(value: &impl ToString) -> Cow<'_, [u8]> {
    value.to_string().into_bytes().into()
}

/// Reads `count u32 | (name | versions)*` off the front of `reader`,
/// the names in order.
fn decode_apps(reader: &mut Reader<'_>) -> Result<BTreeMap<AppName, Editions>, DecodeError> {
    let mut apps: BTreeMap<AppName, Editions> = BTreeMap::new();
    for _ in 0..reader.read::<u32>()? {
        let app = spelled(reader.bytes()?)?;
        let editions = Editions::decode(reader)?;
        if apps.last_key_value().is_some_and(|(last, _)| *last >= app) {
            return Err(DecodeError::Invalid);
        }
        let _new = apps.insert(app, editions);
    }
    Ok(apps)
}

/// What [`install`](crate::install) did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Installing {
    /// The space's shards install it from now on, as each node that
    /// leads one learns of it.
    Installed(Space),
    /// A Byzantine fault tolerant space's apps are its controllers'
    /// to install, not the operator's. Nothing changed.
    Uninstalled(Space),
    /// There is no space of this name. Nothing changed.
    Unknown(SpaceName),
    /// The app's version is larger than the space lets a body be, or
    /// no app at all, as this says. Nothing changed.
    Unadmitted(Space, Unadmitted),
    /// The space keeps no such version of the app to switch to, or has
    /// no such app to try one of. Nothing changed.
    Unkept(Space),
    /// These parts of the body were neither sent nor recorded: who installs
    /// it is to send them, over those recorded that this names. Nothing
    /// changed.
    Lacking(Vec<Lacked>),
    /// Whoever asked is no controller of the space. Nothing changed.
    Uncontrolled(Space),
    /// That guards the machines the space is on: the operator says it,
    /// no controller. Nothing changed.
    Reserved(Space),
    /// The app of that name stands in for another one for a pull request, or
    /// did lately. Nothing changed.
    Lent(Space),
    /// The version does not go with the format of the data that the app has, as
    /// this says. Nothing changed.
    Misfit(Space, Misfit),
    /// The app goes back to the version once the one that runs has rewritten its
    /// data in this format, which both know.
    Returning(Space, Format),
    /// The leader of each of the space's shards answers reads alone already:
    /// how many nodes do is no app's to choose. Nothing changed.
    Led(Space),
}

const INSTALLED: u8 = 1;
const UNINSTALLED: u8 = 2;
const UNKNOWN: u8 = 3;
const UNADMITTED: u8 = 4;
const UNCONTROLLED: u8 = 5;
const RESERVED: u8 = 6;
const LACKING: u8 = 7;
const UNKEPT: u8 = 8;
const LENT: u8 = 9;
const MISFIT: u8 = 10;
const RETURNING: u8 = 11;
const LED: u8 = 12;

/// What came of giving an app another version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Turned {
    /// It has it.
    Made,
    /// It keeps no such version, or is not installed or set up yet.
    Unkept,
    /// The version does not go with the format of the app's data.
    Misfit(Misfit),
    /// It goes back to it once its data is in this format.
    Returning(Format),
}

impl Turned {
    /// The same of an app of `space`.
    pub(crate) const fn of(self, space: Space) -> Installing {
        match self {
            Self::Made => Installing::Installed(space),
            Self::Unkept => Installing::Unkept(space),
            Self::Misfit(misfit) => Installing::Misfit(space, misfit),
            Self::Returning(format) => Installing::Returning(space, format),
        }
    }
}

impl Installing {
    /// Whether that changes the records.
    pub(crate) const fn is_recorded(&self) -> bool {
        matches!(self, Self::Installed(_) | Self::Returning(..))
    }

    /// Appends
    ///
    /// ```text
    /// 1 installed bytes(space) | 2 uninstalled bytes(space)
    /// 3 unknown bytes(name) | 4 unadmitted bytes(space) unadmitted
    /// 5 uncontrolled bytes(space) | 6 reserved bytes(space)
    /// 7 lacking count u32 lacked* | 8 unkept bytes(space)
    /// 9 lent bytes(space) | 10 misfit bytes(space) misfit
    /// 11 returning bytes(space) format u32 | 12 led bytes(space)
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
            Self::Lacking(parts) => {
                out.push(LACKING);
                let count = u32::try_from(parts.len()).map_err(io::Error::other)?;
                out.extend_from_slice(&count.to_le_bytes());
                for part in parts {
                    part.encode(out);
                }
                return Ok(());
            }
            Self::Installed(space) => (INSTALLED, space),
            Self::Uninstalled(space) => (UNINSTALLED, space),
            Self::Unadmitted(space, _) => (UNADMITTED, space),
            Self::Uncontrolled(space) => (UNCONTROLLED, space),
            Self::Reserved(space) => (RESERVED, space),
            Self::Unkept(space) => (UNKEPT, space),
            Self::Lent(space) => (LENT, space),
            Self::Misfit(space, _) => (MISFIT, space),
            Self::Returning(space, _) => (RETURNING, space),
            Self::Led(space) => (LED, space),
        };
        out.push(tag);
        let mut encoded = Vec::new();
        space.encode(&mut encoded)?;
        put_bytes(out, &encoded)?;
        match self {
            Self::Unadmitted(_, unadmitted) => unadmitted.encode(out).map_err(io::Error::other),
            Self::Misfit(_, misfit) => {
                misfit.encode(out);
                Ok(())
            }
            Self::Returning(_, format) => {
                out.extend_from_slice(&format.get().to_le_bytes());
                Ok(())
            }
            Self::Installed(_)
            | Self::Uninstalled(_)
            | Self::Unknown(_)
            | Self::Lacking(_)
            | Self::Uncontrolled(_)
            | Self::Reserved(_)
            | Self::Unkept(_)
            | Self::Lent(_)
            | Self::Led(_) => Ok(()),
        }
    }

    /// Reads what [`Installing::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let tag: u8 = reader.read()?;
        if tag == UNKNOWN {
            return Ok(Self::Unknown(SpaceName::from_bytes(reader.bytes()?)?));
        }
        if tag == LACKING {
            let count: u32 = reader.read()?;
            let parts = (0..count).map(|_| Lacked::decode(reader));
            return Ok(Self::Lacking(parts.collect::<Result<_, _>>()?));
        }
        let space = |from: &mut Reader<'_>| Space::decode(from.bytes()?);
        Ok(match tag {
            INSTALLED => Self::Installed(space(reader)?),
            UNINSTALLED => Self::Uninstalled(space(reader)?),
            UNADMITTED => Self::Unadmitted(space(reader)?, Unadmitted::decode(reader)?),
            UNCONTROLLED => Self::Uncontrolled(space(reader)?),
            RESERVED => Self::Reserved(space(reader)?),
            UNKEPT => Self::Unkept(space(reader)?),
            LENT => Self::Lent(space(reader)?),
            LED => Self::Led(space(reader)?),
            MISFIT => Self::Misfit(space(reader)?, Misfit::decode(reader)?),
            RETURNING => Self::Returning(space(reader)?, Format::new(reader.read()?)),
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

/// Records in `txn` that `app` of the space `space` has the version of
/// `manifest`, whose parts [`bodies::keep_part`] kept, as `debut` says, by
/// `act`. The body is kept as long as a replica may need it, the app's version
/// since replaced or not: see [`bodies::disuse`].
///
/// An app that is installed for the first time has yet to be set up, as
/// [`starting`] says.
///
/// A version to try of an app that is not installed, or not set up yet, is not
/// recorded, nor any that does not read all of the app's data.
///
/// # Errors
///
/// When the versions of the app do not read, and as [`bodies::record`].
pub(crate) fn record_version(
    txn: &mut impl Transaction,
    of: (SpaceId, &AppName),
    (manifest, debut): (&Manifest, Debut),
    act: &Act,
) -> crate::Result<Turned> {
    let digest = manifest.body();
    let kept = editions(txn, of.0, of.1)?;
    let taken = match (kept.clone(), debut) {
        (Some(mut editions), _) if editions.start() == Start::Running => {
            editions.take(digest, debut);
            if debut.is_live() {
                data::turned(txn, of, editions, debut)?
            } else {
                data::reads(txn, of, digest)?.map(|()| editions)
            }
        }
        (_, Debut::Live | Debut::Leaving(_)) => starting::begin(txn, of, (kept.as_ref(), digest))?,
        (_, Debut::Trial) => return Ok(Turned::Unkept),
    };
    let taken = match taken {
        Ok(taken) => taken,
        Err(misfit) => return Ok(Turned::Misfit(misfit)),
    };
    bodies::record(txn, manifest)?;
    let change = if debut.is_live() {
        Change::Live
    } else {
        Change::Tried
    };
    turn(txn, of, (kept.as_ref(), &taken), (change, digest), act)?;
    Ok(Turned::Made)
}

/// Records in `txn` that `app` of the space `space` runs the version `digest`,
/// which it kept, by `act`.
///
/// A version that is not kept is not recorded. One that does not read all of the
/// app's data runs once the version of now has rewritten that, if it can.
///
/// # Errors
///
/// When the versions of the app do not read.
pub(crate) fn switch_version(
    txn: &mut impl Transaction,
    of: (SpaceId, &AppName),
    digest: Digest,
    act: &Act,
) -> crate::Result<Turned> {
    let (space, app) = of;
    let Some(kept) = editions(txn, space, app)? else {
        return Ok(Turned::Unkept);
    };
    let mut switched = kept.clone();
    if !switched.switch(digest) {
        return Ok(Turned::Unkept);
    }
    let switched = match data::turned(txn, of, switched, Debut::Live)? {
        Ok(switched) => switched,
        Err(misfit @ Misfit::Unreadable(_)) => {
            let back = data::go_back(txn, of, (&kept, digest), act)?;
            return Ok(back.map_or(Turned::Misfit(misfit), Turned::Returning));
        }
        Err(misfit) => return Ok(Turned::Misfit(misfit)),
    };
    turn(
        txn,
        of,
        (Some(&kept), &switched),
        (Change::Switched, digest),
        act,
    )?;
    Ok(Turned::Made)
}

/// Records in `txn` that an app of a space keeps the versions `after` instead
/// of `before`, which `change` of the version of `digest` by `act` made of
/// them, if they are others.
fn turn(
    txn: &mut impl Transaction,
    of: (SpaceId, &AppName),
    (before, after): (Option<&Editions>, &Editions),
    (change, digest): (Change, Digest),
    act: &Act,
) -> crate::Result<()> {
    if before == Some(after) {
        return Ok(());
    }
    let (space, app) = of;
    if is_news(before, after) {
        publications::count(txn, of)?;
    }
    if after.candidate().is_none() {
        rollouts::forget(txn, space, app);
    }
    history::note(txn, of, (change, Edition::of(digest)), act)?;
    keep(txn, of, before, Some(after))
}

/// Records in `txn` that an app of a space keeps the versions `after` instead
/// of `before`, or is not installed: every change of what the shards install
/// is made here, and counted.
///
/// # Errors
///
/// As [`changed`].
fn keep(
    txn: &mut impl Transaction,
    (space, app): (SpaceId, &AppName),
    before: Option<&Editions>,
    after: Option<&Editions>,
) -> crate::Result<()> {
    let key = app_key(space, app);
    match after {
        Some(after) => txn.put(key, versions(after)),
        None => txn.delete(key),
    }
    let revision = changed(txn, space)?;
    bodies::disuse::turn(txn, (space, revision), before, after);
    Ok(())
}

/// Whether a job that was told of the versions `before` does not know what the
/// app runs by `after`. It does when the candidate goes to more people, or to
/// everybody: that is what a candidate is for.
fn is_news(before: Option<&Editions>, after: &Editions) -> bool {
    let Some(before) = before else {
        return true;
    };
    match (before.candidate(), after.candidate()) {
        (None, None) => before.live() != after.live(),
        (None, Some(_)) => true,
        (Some(had), None) => had.digest() != after.live(),
        (Some(had), Some(has)) => had.cohort().turn() != has.cohort().turn(),
    }
}

/// Counts in `txn` that the versions which the apps of `space` keep changed:
/// how often they did.
///
/// # Errors
///
/// When the medium fails, or the count does not read.
fn changed(txn: &mut impl Transaction, space: SpaceId) -> crate::Result<Revision> {
    let key = revision_key(space);
    let last = txn.get(&key)?.map(|record| revision_of(&record));
    let revision = last.transpose()?.unwrap_or_default().next();
    txn.put(key, revision.get().to_le_bytes());
    Ok(revision)
}

/// What the version of `app` that `space` runs is made of, as `txn`
/// reads it.
///
/// # Errors
///
/// When the medium fails, or the versions do not read.
fn installed(
    txn: &mut impl Transaction,
    space: SpaceId,
    app: &AppName,
) -> crate::Result<Option<Manifest>> {
    let kept = editions(txn, space, app)?;
    kept.map_or(Ok(None), |kept| bodies::manifest(txn, kept.live()))
}

/// Records at `key` in `txn` what was `said`, as text: nothing where that is
/// what holds of a space that says nothing.
fn say<T: PartialEq + ToString>(
    txn: &mut impl Transaction,
    key: Vec<u8>,
    (said, unsaid): (&T, &T),
) {
    if said == unsaid {
        txn.delete(key);
    } else {
        txn.put(key, said.to_string().into_bytes());
    }
}

/// Records `install` for the space `space` in `txn`: all but an
/// app's version, which [`record_version`] and [`switch_version`] do.
///
/// # Errors
///
/// When the versions of the app do not read.
pub(crate) fn record(
    txn: &mut impl Transaction,
    space: SpaceId,
    install: &Install,
) -> crate::Result<()> {
    match install {
        Install::Removal(app) => {
            let kept = editions(txn, space, app)?;
            data::leave(txn, (space, app), kept.as_ref())?;
            if let Some(kept) = kept {
                keep(txn, (space, app), Some(&kept), None)?;
            }
            txn.delete(grants_key(space, app));
            txn.delete(limits_key(space, app));
            txn.delete(window_key(space, app));
            publishers::forget(txn, space, app)?;
            publications::forget(txn, space, app);
            rollouts::forget(txn, space, app);
            history::forget(txn, space, app)?;
        }
        Install::Config { app, config } => starting::tell(txn, (space, app), config),
        Install::Limits { app, limits } => {
            if *limits == Limits::NONE {
                txn.delete(limits_key(space, app));
                txn.delete(window_key(space, app));
            } else {
                txn.put(limits_key(space, app), limits.to_string().into_bytes());
            }
        }
        Install::Writers(writers) => {
            if *writers == Writers::Apps {
                txn.put(writers_key(space), [ONLY_APPS]);
            } else {
                txn.delete(writers_key(space));
            }
        }
        Install::Destinations(destinations) => {
            say(
                txn,
                outcalls_key(space),
                (destinations, &Destinations::NONE),
            );
        }
        Install::SignIns(apps) => {
            say(txn, sign_ins_key(space), (apps, &SignIns::default()));
        }
        Install::Fuel(fuel) => {
            if *fuel == Fuel::DEFAULT {
                txn.delete(fuel_key(space));
            } else {
                txn.put(fuel_key(space), fuel.get().to_le_bytes());
            }
        }
        Install::ReadFuel(fuel) => {
            say(txn, read_fuel_key(space), (fuel, &ReadFuel::DEFAULT));
        }
        Install::Heap(heap) => {
            say(txn, heap_key(space), (heap, &Heap::DEFAULT));
        }
        Install::Bodies(bodies) => {
            say(txn, bodies_key(space), (bodies, &Bodies::DEFAULT));
        }
        Install::Searchable(searchable) => {
            if *searchable == Searchable::Not {
                txn.delete(searchable_key(space));
            } else {
                txn.put(searchable_key(space), [record_of(*searchable)]);
            }
        }
        Install::Recording(recording) => {
            say(txn, recording_key(space), (recording, &Recording::Nothing));
        }
        Install::Grants { app, grants } => {
            say(txn, grants_key(space, app), (grants, &Grants::NONE));
        }
        Install::Sizes(sizes) => {
            say(txn, sizes_key(space), (sizes, &Sizes::DEFAULT));
        }
        // What curbs an app is the meta shard's judgement, not the
        // operator's record, and a pause is recorded with who asked for it. How
        // many nodes answer its reads is recorded for none: see
        // [`Installing::Led`].
        Install::Curb { .. } | _ => {}
    }
    Ok(())
}

/// How large the space `space` lets the body of an app be, as
/// `txn` reads its record: [`Sizes::DEFAULT`] unless the operator said.
///
/// # Errors
///
/// When the medium fails, or the record is no sizes.
pub(crate) fn sizes(txn: &mut impl Transaction, space: SpaceId) -> crate::Result<Sizes> {
    let Some(record) = txn.get(&sizes_key(space))? else {
        return Ok(Sizes::DEFAULT);
    };
    Ok(spelled(&record)?)
}

/// The key of the sizes of the space `space`.
fn sizes_key(space: SpaceId) -> Vec<u8> {
    [SIZES, &space.get().to_be_bytes()].concat()
}

/// The key of the app `app` of the space `space`.
fn app_key(space: SpaceId, app: &AppName) -> Vec<u8> {
    named_key(APPS, space, app)
}

/// The key of the revision of the space `space`.
pub(crate) fn revision_key(space: SpaceId) -> Vec<u8> {
    [REVISIONS, &space.get().to_be_bytes()].concat()
}

/// The revision a record holds.
fn revision_of(record: &[u8]) -> Result<Revision, DecodeError> {
    let changes = record.try_into().map_err(|_| DecodeError::Invalid)?;
    Ok(Revision::new(u64::from_le_bytes(changes)))
}

/// The key of the grants of the app `app` of the space `space`.
fn grants_key(space: SpaceId, app: &AppName) -> Vec<u8> {
    named_key(GRANTS, space, app)
}

/// The key of the limits of the app `app` of the space `space`.
fn limits_key(space: SpaceId, app: &AppName) -> Vec<u8> {
    named_key(LIMITS, space, app)
}

/// The key under `prefix` of the app `app` of the space `space`.
fn named_key(prefix: &[u8], space: SpaceId, app: &AppName) -> Vec<u8> {
    [prefix, &space.get().to_be_bytes(), app.as_str().as_bytes()].concat()
}

/// The space and the app whose key is `key`.
fn app_of(key: &[u8]) -> Result<(SpaceId, AppName), DecodeError> {
    named_in(key, APPS)
}

/// The space and the app whose key under `prefix` is `key`.
fn named_in(key: &[u8], prefix: &[u8]) -> Result<(SpaceId, AppName), DecodeError> {
    let rest = key.strip_prefix(prefix).ok_or(DecodeError::Invalid)?;
    let (id, app) = rest.split_first_chunk::<4>().ok_or(DecodeError::Invalid)?;
    Ok((SpaceId::new(u32::from_be_bytes(*id)), spelled(app)?))
}

/// The grants a record holds: some, since an app granted none keeps no
/// record.
fn granted(bytes: &[u8]) -> Result<Grants, DecodeError> {
    Some(spelled(bytes)?)
        .filter(|grants| *grants != Grants::NONE)
        .ok_or(DecodeError::Invalid)
}

/// The record of an app whose versions are `editions`.
fn versions(editions: &Editions) -> Vec<u8> {
    let mut record = Vec::new();
    editions.encode(&mut record);
    record
}

/// The versions `txn` reads of `app` in `space`, if it is installed.
fn editions(
    txn: &mut impl Transaction,
    space: SpaceId,
    app: &AppName,
) -> crate::Result<Option<Editions>> {
    let Some(record) = txn.get(&app_key(space, app))? else {
        return Ok(None);
    };
    let mut reader = Reader::new(&record);
    let editions = Editions::decode(&mut reader)?;
    reader.finish()?;
    Ok(Some(editions))
}

/// The key of who may write the space `space`.
fn writers_key(space: SpaceId) -> Vec<u8> {
    [WRITERS, &space.get().to_be_bytes()].concat()
}

/// The key of the fuel of the space `space`.
fn fuel_key(space: SpaceId) -> Vec<u8> {
    [FUELS, &space.get().to_be_bytes()].concat()
}

/// The key of the fuel of a call that only reads in the space
/// `space`.
fn read_fuel_key(space: SpaceId) -> Vec<u8> {
    [READ_FUELS, &space.get().to_be_bytes()].concat()
}

/// The key of the heap of the space `space`.
fn heap_key(space: SpaceId) -> Vec<u8> {
    [HEAPS, &space.get().to_be_bytes()].concat()
}

/// The key of the bounds on bodies of the space `space`.
fn bodies_key(space: SpaceId) -> Vec<u8> {
    [BODIES, &space.get().to_be_bytes()].concat()
}

/// The limits of each app that has any, and the window of its day.
type Limited = BTreeMap<AppName, (Limits, Window)>;

/// The limits of each app of the spaces that `installs` lets have any, with
/// the window of its day, as `kv` has them.
fn limits_in<M: Medium>(
    kv: &KvStateOn<M>,
    installs: impl Fn(SpaceId) -> Result<SpaceId, DecodeError>,
) -> Result<BTreeMap<SpaceId, Limited>, Unread<M::Error>> {
    let mut all: BTreeMap<_, Limited> = BTreeMap::new();
    for entry in kv.range(Bound::Included(LIMITS), Bound::Excluded(LIMITS_END)) {
        let (key, value) = entry.map_err(Unread::Medium)?;
        let (id, app) = named_in(&key, LIMITS)?;
        let limits = all.entry(installs(id)?).or_default();
        let _earlier = limits.insert(app, (spelled(&value)?, Window::default()));
    }
    for entry in kv.range(Bound::Included(WINDOWS), Bound::Excluded(WINDOWS_END)) {
        let (key, value) = entry.map_err(Unread::Medium)?;
        let (id, app) = named_in(&key, WINDOWS)?;
        // A window outlives no limits: it is of an app limited since.
        if let Some((_, window)) = all.get_mut(&id).and_then(|limits| limits.get_mut(&app)) {
            *window = Window::decode(&value)?;
        }
    }
    Ok(all)
}

/// What each space that `installs` lets apps be installed in has written
/// under `prefix`, before `end`, as text.
fn spelled_of<M: Medium, T: FromStr>(
    kv: &KvStateOn<M>,
    (prefix, end): (&[u8], &[u8]),
    installs: impl Fn(SpaceId) -> Result<SpaceId, DecodeError>,
) -> Result<BTreeMap<SpaceId, T>, Unread<M::Error>> {
    let mut spelled_out = BTreeMap::new();
    for entry in kv.range(Bound::Included(prefix), Bound::Excluded(end)) {
        let (key, value) = entry.map_err(Unread::Medium)?;
        let _earlier = spelled_out.insert(installs(id_of(&key, prefix)?)?, spelled(&value)?);
    }
    Ok(spelled_out)
}

/// What there is of each app, by its space.
type BySpace<T> = BTreeMap<SpaceId, BTreeMap<AppName, T>>;

/// What each app of each space that `installs` lets apps be installed in has
/// written under `prefix`, before `end`, as `value` reads it.
fn named_of<M: Medium, T>(
    kv: &KvStateOn<M>,
    (prefix, end): (&[u8], &[u8]),
    installs: impl Fn(SpaceId) -> Result<SpaceId, DecodeError>,
    value: impl Fn(&[u8]) -> Result<T, DecodeError>,
) -> Result<BySpace<T>, Unread<M::Error>> {
    let mut named = BySpace::new();
    for entry in kv.range(Bound::Included(prefix), Bound::Excluded(end)) {
        let (key, bytes) = entry.map_err(Unread::Medium)?;
        let (id, app) = named_in(&key, prefix)?;
        let apps = named.entry(installs(id)?).or_default();
        let _earlier = apps.insert(app, value(&bytes)?);
    }
    Ok(named)
}

/// The most bytes that are kept of why an app could not do something.
const MOST_TOLD: usize = 4096;

/// As much of `reason`, why an app could not do something, as is kept.
fn beginning(mut reason: String) -> String {
    let ends = |at: &usize| reason.is_char_boundary(*at);
    let end = (0..=MOST_TOLD).rev().find(ends);
    reason.truncate(end.unwrap_or(0));
    reason
}

/// What a record spells as text.
fn spelled<T: FromStr>(bytes: &[u8]) -> Result<T, DecodeError> {
    std::str::from_utf8(bytes)
        .ok()
        .and_then(|text| text.parse().ok())
        .ok_or(DecodeError::Invalid)
}

/// The key of where the apps of the space `space` may call out
/// to.
fn outcalls_key(space: SpaceId) -> Vec<u8> {
    [OUTCALLS, &space.get().to_be_bytes()].concat()
}

/// How the space whose searchable record holds `record` is searched.
const fn searchable_of(record: u8) -> Result<Searchable, DecodeError> {
    match record {
        TEXT => Ok(Searchable::Text),
        RERANKED => Ok(Searchable::Reranked),
        JUDGED => Ok(Searchable::Judged),
        _ => Err(DecodeError::Invalid),
    }
}

/// The searchable record of a space searched as `searchable` says;
/// [`Searchable::Not`] has none, so is never recorded.
const fn record_of(searchable: Searchable) -> u8 {
    match searchable {
        Searchable::Reranked => RERANKED,
        Searchable::Judged => JUDGED,
        Searchable::Text | Searchable::Not | _ => TEXT,
    }
}

/// The key of whose sign-ins the space `space` takes.
fn sign_ins_key(space: SpaceId) -> Vec<u8> {
    [SIGN_INS, &space.get().to_be_bytes()].concat()
}

/// The key of whether the space `space` is indexed for search.
fn searchable_key(space: SpaceId) -> Vec<u8> {
    [SEARCHABLE, &space.get().to_be_bytes()].concat()
}

/// The key of whether the space `space` keeps what writes changed.
fn recording_key(space: SpaceId) -> Vec<u8> {
    [RECORDING, &space.get().to_be_bytes()].concat()
}

/// The destinations a record spells: some place, since a space that
/// names none keeps no record.
fn destinations(bytes: &[u8]) -> Result<Destinations, DecodeError> {
    Some(spelled(bytes)?)
        .filter(|named| *named != Destinations::NONE)
        .ok_or(DecodeError::Invalid)
}

/// The apps a record of whose sign-ins a space takes spells: some, since a
/// space that takes none keeps no record.
fn sign_ins(bytes: &[u8]) -> Result<SignIns, DecodeError> {
    Some(spelled(bytes)?)
        .filter(|apps| *apps != SignIns::default())
        .ok_or(DecodeError::Invalid)
}

/// The space whose key under `prefix` is `key`.
fn id_of(key: &[u8], prefix: &[u8]) -> Result<SpaceId, DecodeError> {
    let id = key.strip_prefix(prefix).ok_or(DecodeError::Invalid)?;
    let id: [u8; 4] = id.try_into().map_err(|_| DecodeError::Invalid)?;
    Ok(SpaceId::new(u32::from_be_bytes(id)))
}

/// Appends `count` as a `u32`.
fn put_count(out: &mut Vec<u8>, count: usize) -> io::Result<()> {
    let count = u32::try_from(count).map_err(io::Error::other)?;
    out.extend_from_slice(&count.to_le_bytes());
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests;
