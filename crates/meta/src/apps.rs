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
//! searchable/<id u32 BE>  1 when its replicas index values' text, 2
//!                         when they also judge searches unless asked
//! grants/<id u32 BE><name> the keys outside its area the app may
//!                         reach, and the graph, as text, such as
//!                         `read:users/ write:orders/ read-graph`
//! limits/<id u32 BE><name> what the app may spend, as text, such as
//!                         `stores 1000000 burns none`
//! ```
//!
//! and the bodies of the versions as [`bodies`] does, what apps spent as
//! [`spending`] keeps it, and who else may install
//! apps as [`controllers`], [`publishers`] and [`publications`] do.
//!
//! A space without a `writers` record lets anyone write it, one
//! without a `fuel` record gives each call [`Fuel::DEFAULT`], one
//! without a `readfuel` record each that only reads [`ReadFuel::DEFAULT`], one
//! without an `outcalls` record lets its apps call nowhere, and one
//! without a `searchable` record is not indexed for search, and an app
//! without a `grants` record reaches nothing outside its area, one
//! without a `limits` record may spend without limit. Each node
//! has the shards it leads install what their space's records say,
//! one [`Install`] command at a time: the records are what the operator
//! asked for, and the shards follow.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::ops::Bound;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::Transaction;
use oleaph_shard::SpaceId;
use oleaph_storage::{
    Allowance, AppName, Bodies, Curb, Debut, Destinations, Editions, Fuel, Grants, Heap, Install,
    KvStateOn, Lacked, Limits, Manifest, Medium, ReadFuel, Searchable, Sizes, Spent, Unadmitted,
    Writers,
};

use self::spending::{
    SPENT, SPENT_END, WINDOWS, WINDOWS_END, Window, spent_by, spent_of, window_key,
};
use self::stand_ins::{Leaving, STANDS, STANDS_END};
use crate::Unread;
use crate::space::{Space, SpaceName};

pub(crate) mod bodies;
pub(crate) mod controllers;
pub(crate) mod publications;
pub(crate) mod publishers;
pub(crate) mod spending;
pub(crate) mod stand_ins;

pub(crate) use spending::spend;
pub use spending::{Day, Spending};

/// The prefix of every app's key.
const APPS: &[u8] = b"app/";
/// The first key after every app's.
const APPS_END: &[u8] = b"app0";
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
/// The prefix of every space's searchable record's key.
const SEARCHABLE: &[u8] = b"searchable/";
/// The first key after every space's searchable record's.
const SEARCHABLE_END: &[u8] = b"searchable0";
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
    searchable: BTreeMap<SpaceId, Searchable>,
    grants: BTreeMap<SpaceId, BTreeMap<AppName, Grants>>,
    /// What each app spent on all the space's shards together.
    spent: BTreeMap<SpaceId, BTreeMap<AppName, Spent>>,
    /// What each app with limits may spend, and the window of its day.
    limits: BTreeMap<SpaceId, BTreeMap<AppName, (Limits, Window)>>,
    /// Until when each stand-in for a pull request lasts, in seconds since
    /// 1970.
    stands: BTreeMap<SpaceId, BTreeMap<AppName, u64>>,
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

    /// What each app of `space` granted any keys outside its area
    /// may reach, by name.
    pub(crate) fn grants(&self, space: SpaceId) -> impl Iterator<Item = (&AppName, &Grants)> {
        self.grants.get(&space).into_iter().flatten()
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
        for entry in kv.range(Bound::Included(SEARCHABLE), Bound::Excluded(SEARCHABLE_END)) {
            let (key, value) = entry.map_err(Unread::Medium)?;
            let [record] = value.as_ref() else {
                return Err(DecodeError::Invalid.into());
            };
            let _new = apps
                .searchable
                .insert(installs(id_of(&key, SEARCHABLE)?)?, searchable_of(*record)?);
        }
        for entry in kv.range(Bound::Included(GRANTS), Bound::Excluded(GRANTS_END)) {
            let (key, value) = entry.map_err(Unread::Medium)?;
            let (id, app) = named_in(&key, GRANTS)?;
            let _earlier = apps
                .grants
                .entry(installs(id)?)
                .or_default()
                .insert(app, granted(&value)?);
        }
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
        for entry in kv.range(Bound::Included(LIMITS), Bound::Excluded(LIMITS_END)) {
            let (key, value) = entry.map_err(Unread::Medium)?;
            let (id, app) = named_in(&key, LIMITS)?;
            let limits: Limits = spelled(&value)?;
            let _earlier = apps
                .limits
                .entry(installs(id)?)
                .or_default()
                .insert(app, (limits, Window::default()));
        }
        for entry in kv.range(Bound::Included(WINDOWS), Bound::Excluded(WINDOWS_END)) {
            let (key, value) = entry.map_err(Unread::Medium)?;
            let (id, app) = named_in(&key, WINDOWS)?;
            let limited = apps
                .limits
                .get_mut(&id)
                .and_then(|limits| limits.get_mut(&app));
            // A window outlives no limits: it is of an app limited since.
            if let Some((_, window)) = limited {
                *window = Window::decode(&value)?;
            }
        }
        for entry in kv.range(Bound::Included(STANDS), Bound::Excluded(STANDS_END)) {
            let (key, until) = entry.map_err(Unread::Medium)?;
            let (id, app) = named_in(&key, STANDS)?;
            let stands = apps.stands.entry(installs(id)?).or_default();
            let _earlier = stands.insert(app, stand_ins::read(&until)?);
        }
        Ok(apps)
    }

    /// Writes `count u32 | (space u32 | count u32 | (name |
    /// versions)*)* | count u32 | space u32* | count u32 | (space u32 |
    /// fuel u64)* | (count u32 | (space u32 | record)*){3} | count u32 |
    /// (space u32 | destinations)* | count u32 | (space u32 | record
    /// u8)* | count u32 | (space u32 | count u32 | (name | grants)*)* |
    /// count u32 | (space u32 | count u32 | (name | fuel u64 | stored
    /// u64)*)* | count u32 | (space u32 | count u32 | (name | limits |
    /// day u64 | fuel u64)*)* | count u32 | (space u32 | count u32 | (name |
    /// until u64)*)*`: the apps of each space that has any, then
    /// the spaces only apps write, then the fuel, the fuel of reads, the
    /// memory, the bodies and the destinations of each space that records
    /// them, then the spaces indexed for search, then the grants of each
    /// app granted any, what each app that spent anything spent, the
    /// limits and the window of each app with limits, and until when each
    /// stand-in for a pull request lasts, all in order, the
    /// records of reads, memory and bodies, the destinations, the grants and
    /// the limits as text, length prefixed.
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
        put_count(out, self.read_fuels.len())?;
        for (id, fuel) in &self.read_fuels {
            out.extend_from_slice(&id.get().to_le_bytes());
            put_bytes(out, fuel.to_string().as_bytes())?;
        }
        put_count(out, self.heaps.len())?;
        for (id, heap) in &self.heaps {
            out.extend_from_slice(&id.get().to_le_bytes());
            put_bytes(out, heap.to_string().as_bytes())?;
        }
        put_count(out, self.bodies.len())?;
        for (id, bodies) in &self.bodies {
            out.extend_from_slice(&id.get().to_le_bytes());
            put_bytes(out, bodies.to_string().as_bytes())?;
        }
        put_count(out, self.destinations.len())?;
        for (id, destinations) in &self.destinations {
            out.extend_from_slice(&id.get().to_le_bytes());
            put_bytes(out, destinations.to_string().as_bytes())?;
        }
        put_count(out, self.searchable.len())?;
        for (id, searchable) in &self.searchable {
            out.extend_from_slice(&id.get().to_le_bytes());
            out.push(record_of(*searchable));
        }
        put_count(out, self.grants.len())?;
        for (id, apps) in &self.grants {
            out.extend_from_slice(&id.get().to_le_bytes());
            put_count(out, apps.len())?;
            for (app, grants) in apps {
                put_bytes(out, app.as_str().as_bytes())?;
                put_bytes(out, grants.to_string().as_bytes())?;
            }
        }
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
            searchable: by_space(reader, &installs, |reader| searchable_of(reader.read()?))?,
            grants: by_space(reader, &installs, |reader| filled(decode_grants(reader)?))?,
            spent: by_space(reader, &installs, |reader| filled(decode_spent(reader)?))?,
            limits: by_space(reader, &installs, |reader| filled(decode_limits(reader)?))?,
            stands: by_space(reader, &installs, |reader| filled(decode_stands(reader)?))?,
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
    let mut apps: BTreeMap<AppName, (Limits, Window)> = BTreeMap::new();
    for _ in 0..reader.read::<u32>()? {
        let app = spelled(reader.bytes()?)?;
        if apps.last_key_value().is_some_and(|(last, _)| *last >= app) {
            return Err(DecodeError::Invalid);
        }
        let limits: Limits = spelled(reader.bytes()?)?;
        let window = Window::decode(reader.take(16)?)?;
        let _new = apps.insert(app, (limits, window));
    }
    Ok(apps)
}

/// Reads `count u32 | (name | until u64)*` off the front of `reader`, the
/// names in order.
fn decode_stands(reader: &mut Reader<'_>) -> Result<BTreeMap<AppName, u64>, DecodeError> {
    let mut apps: BTreeMap<AppName, u64> = BTreeMap::new();
    for _ in 0..reader.read::<u32>()? {
        let app = spelled(reader.bytes()?)?;
        if apps.last_key_value().is_some_and(|(last, _)| *last >= app) {
            return Err(DecodeError::Invalid);
        }
        let _new = apps.insert(app, reader.read()?);
    }
    Ok(apps)
}

/// Reads `count u32 | (name | grants)*` off the front of `reader`, the
/// names in order.
fn decode_grants(reader: &mut Reader<'_>) -> Result<BTreeMap<AppName, Grants>, DecodeError> {
    let mut apps: BTreeMap<AppName, Grants> = BTreeMap::new();
    for _ in 0..reader.read::<u32>()? {
        let app = spelled(reader.bytes()?)?;
        if apps.last_key_value().is_some_and(|(last, _)| *last >= app) {
            return Err(DecodeError::Invalid);
        }
        let _new = apps.insert(app, granted(reader.bytes()?)?);
    }
    Ok(apps)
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

impl Installing {
    /// Appends
    ///
    /// ```text
    /// 1 installed bytes(space) | 2 uninstalled bytes(space)
    /// 3 unknown bytes(name) | 4 unadmitted bytes(space) unadmitted
    /// 5 uncontrolled bytes(space) | 6 reserved bytes(space)
    /// 7 lacking count u32 lacked* | 8 unkept bytes(space)
    /// 9 lent bytes(space)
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
        };
        out.push(tag);
        let mut encoded = Vec::new();
        space.encode(&mut encoded)?;
        put_bytes(out, &encoded)?;
        if let Self::Unadmitted(_, unadmitted) = self {
            unadmitted.encode(out).map_err(io::Error::other)?;
        }
        Ok(())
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
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

/// Records in `txn` that `app` of the space `space` has the version of
/// `manifest`, whose parts [`bodies::keep_part`] kept, as `debut` says. The
/// body is kept from then on: a replica that starts from a snapshot fetches
/// the body of each app it runs from here, the app's version since replaced
/// or not.
///
/// Whether it is recorded: a version to try of an app that is not installed
/// is not.
///
/// # Errors
///
/// When the versions of the app do not read, and as [`bodies::record`].
pub(crate) fn record_version(
    txn: &mut impl Transaction,
    (space, app): (SpaceId, &AppName),
    manifest: &Manifest,
    debut: Debut,
) -> crate::Result<bool> {
    let kept = editions(txn, space, app)?;
    let before = kept.as_ref().map(Editions::live);
    let taken = match (kept, debut) {
        (Some(mut editions), _) => {
            editions.take(manifest.body(), debut);
            editions
        }
        (None, Debut::Live) => Editions::new(manifest.body()),
        (None, Debut::Trial) => return Ok(false),
    };
    bodies::record(txn, manifest)?;
    publications::count(txn, (space, app), before, taken.live())?;
    txn.put(app_key(space, app), versions(&taken));
    Ok(true)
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

/// Records `install` for the space `space` in `txn`: all but an
/// app's version, which [`record_version`] does.
///
/// Whether it is recorded: a version to switch to that is not kept is not.
///
/// # Errors
///
/// When the versions of the app do not read.
pub(crate) fn record(
    txn: &mut impl Transaction,
    space: SpaceId,
    install: &Install,
) -> crate::Result<bool> {
    match install {
        Install::Switch { app, digest } => {
            let kept = editions(txn, space, app)?;
            let Some(mut editions) = kept else {
                return Ok(false);
            };
            let before = editions.live();
            if !editions.switch(*digest) {
                return Ok(false);
            }
            publications::count(txn, (space, app), Some(before), *digest)?;
            txn.put(app_key(space, app), versions(&editions));
        }
        Install::Removal(app) => {
            let key = app_key(space, app);
            txn.delete(key);
            txn.delete(grants_key(space, app));
            txn.delete(limits_key(space, app));
            txn.delete(window_key(space, app));
            publishers::forget(txn, space, app)?;
            publications::forget(txn, space, app);
        }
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
            if *destinations == Destinations::NONE {
                txn.delete(outcalls_key(space));
            } else {
                txn.put(outcalls_key(space), destinations.to_string());
            }
        }
        Install::Fuel(fuel) => {
            if *fuel == Fuel::DEFAULT {
                txn.delete(fuel_key(space));
            } else {
                txn.put(fuel_key(space), fuel.get().to_le_bytes());
            }
        }
        Install::ReadFuel(fuel) => {
            if *fuel == ReadFuel::DEFAULT {
                txn.delete(read_fuel_key(space));
            } else {
                txn.put(read_fuel_key(space), fuel.to_string().into_bytes());
            }
        }
        Install::Heap(heap) => {
            if *heap == Heap::DEFAULT {
                txn.delete(heap_key(space));
            } else {
                txn.put(heap_key(space), heap.to_string().into_bytes());
            }
        }
        Install::Bodies(bodies) => {
            if *bodies == Bodies::DEFAULT {
                txn.delete(bodies_key(space));
            } else {
                txn.put(bodies_key(space), bodies.to_string().into_bytes());
            }
        }
        Install::Searchable(searchable) => {
            if *searchable == Searchable::Not {
                txn.delete(searchable_key(space));
            } else {
                txn.put(searchable_key(space), [record_of(*searchable)]);
            }
        }
        Install::Grants { app, grants } => {
            if *grants == Grants::NONE {
                txn.delete(grants_key(space, app));
            } else {
                txn.put(grants_key(space, app), grants.to_string().into_bytes());
            }
        }
        Install::Sizes(sizes) => {
            if *sizes == Sizes::DEFAULT {
                txn.delete(sizes_key(space));
            } else {
                txn.put(sizes_key(space), sizes.to_string().into_bytes());
            }
        }
        // What curbs an app is the meta shard's judgement, not the
        // operator's record.
        Install::Curb { .. } | _ => {}
    }
    Ok(true)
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

/// The key of whether the space `space` is indexed for search.
fn searchable_key(space: SpaceId) -> Vec<u8> {
    [SEARCHABLE, &space.get().to_be_bytes()].concat()
}

/// The destinations a record spells: some place, since a space that
/// names none keeps no record.
fn destinations(bytes: &[u8]) -> Result<Destinations, DecodeError> {
    Some(spelled(bytes)?)
        .filter(|named| *named != Destinations::NONE)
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
mod tests {
    use std::ops::Bound;

    use oleaph_codec::{DecodeError, Reader, put_bytes};
    use oleaph_consensus::Transaction;
    use oleaph_shard::{ShardId, SpaceId};
    use oleaph_storage::{
        Allowance, Bodies, Command, Curb, Destinations, Digest, Editions, Fuel, Grants, Heap,
        Install, KeyValue, KvState, Limits, Manifest, Packed, ReadFuel, Searchable, Sizes, Spent,
        Version, WriteBatch, Writers,
    };

    use super::bodies::{Consignment, Module, keep_part, module};
    use super::{
        APPS, Apps, JUDGED, ONLY_APPS, SPENT, TEXT, WRITERS, app_key, app_of, bodies_key, fuel_key,
        grants_key, heap_key, id_of, limits_key, outcalls_key, read_fuel_key, record,
        record_version, searchable_key, sizes, spend, versions, writers_key,
    };
    use crate::apps::spending::{WINDOWS, WINDOWS_END};
    use crate::apps::{Day, Spending};

    /// A transaction that applies each write to the state at once.
    struct Applying<'a>(&'a mut KvState);

    impl Applying<'_> {
        fn apply(&mut self, batch: WriteBatch) {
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
            Some(true)
        );
        assert_eq!(sizes(&mut txn, games).unwrap(), Sizes::DEFAULT);
        assert_eq!(txn.get(b"sizes/\0\0\0\x02").unwrap(), None, "no record");
    }

    /// Has `install` recorded for `space` in `state`, an app's body in
    /// parts: whether it is.
    fn is_recorded(state: &mut KvState, space: SpaceId, install: &Install) -> bool {
        let mut txn = Applying(state);
        let Some((app, body, debut)) = Consignment::version(install) else {
            return record(&mut txn, space, install).unwrap();
        };
        let (manifest, parts) = Manifest::of(body);
        for (digest, part) in manifest.parts().iter().zip(parts) {
            keep_part(&mut txn, *digest, &Packed::new(part)).unwrap();
        }
        record_version(&mut txn, (space, app), &manifest, debut).unwrap()
    }

    /// Has `install` recorded for `space` in `state`.
    fn recording(state: &mut KvState, space: SpaceId, install: &Install) {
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
    fn a_space_that_says_less_or_more_is_recorded_until_the_default() {
        let mut kv = KvState::default();
        let games = SpaceId::new(2);
        let installing = |state: &mut KvState, install: Install| {
            assert!(record(&mut Applying(state), games, &install).unwrap());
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
        let mut kv = KvState::default();
        let install = Install::App {
            app: shop(),
            body: b"one".to_vec(),
        };
        recording(&mut kv, SpaceId::new(2), &install);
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
                apps.iter().map(|(name, fuel, stored)| {
                    (name.parse().unwrap(), Spent::new(*fuel, *stored))
                }),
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
            assert!(record(&mut Applying(state), games, &set).unwrap());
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
            Some(true)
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
            [&[0; 40][..], &ids, &spaces, &[0; 4]].concat()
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
        let unlimited = holding(
            WriteBatch::new().put(limits_key(SpaceId::new(2), &shop()), b"stores".to_vec()),
        );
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
            [&[0; 36][..], &ids, &spaces, &[0; 8]].concat()
        };
        let read = |ids: &[u32], names: &[&str]| {
            Apps::decode(&mut Reader::new(&spent(ids, names)), installs)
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
        let damaged = holding(WriteBatch::new().put([SPENT, b"\0\0\0\x02"].concat(), vec![0; 16]));
        assert!(Apps::read(&damaged, installs).is_err(), "no shard");
        let short = holding(WriteBatch::new().put(
            [SPENT, &[0, 0, 0, 2], &[0; 8], b"shop"].concat(),
            vec![0; 15],
        ));
        assert!(Apps::read(&short, installs).is_err(), "too short");
    }

    fn shop() -> oleaph_storage::AppName {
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
            [&[0; 8][..], &count, &listed, &[0; 36]].concat()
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
            [&[0; 24][..], &count, &listed, &[0; 20]].concat()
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
            [&[0; 28][..], &count, &listed, &[0; 16]].concat()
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
        let heaps = |ids: &[u32], text: &str| listing((4, 7), ids, text);
        let bodies = |ids: &[u32], text: &str| listing((5, 6), ids, text);
        let read_fuels = |ids: &[u32], text: &str| listing((3, 8), ids, text);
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
            [&[0; 32][..], &space, &count, &listed, &[0; 12]].concat()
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
            [&[0; 32][..], &count, &listed, &[0; 12]].concat()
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
            let all = [&[0; 44][..], &counted(ids.len()), &spaces].concat();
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
        let unknown =
            holding(WriteBatch::new().put(app_key(SpaceId::new(9), &shop()), vec![0; 20]));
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
}
