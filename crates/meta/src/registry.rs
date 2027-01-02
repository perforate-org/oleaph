//! The records of the meta shard, and the registry they make.

use oleaph_levels::{Course, Heading};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::future::Future;
use std::io;
use std::ops::Bound;
use std::time::SystemTime;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::NodeId;
use oleaph_consensus::Transaction;
use oleaph_shard::{Shard, ShardId, ShardMap, SpaceId};
use oleaph_storage::{
    Allowance, AppName, Config, Curb, Destinations, Editions, Grants, KvStateOn, Limits, Medium,
    Pauses, Recording, Revision, Searchable, SignIns, Spent, WriteBatch, Writers,
};
use oleaph_wal::Protection;

use crate::MetaError;
use crate::Unread;
use crate::apps::data::stand_ins::Leaving;
use crate::apps::{Apps, Day, publications, revision_key};

use crate::nodes::absence::{Absence, Absences};
use crate::nodes::announcement::{JUDGES, JUDGES_END, JudgeNode};
use crate::nodes::gateways::{GATEWAYS, GATEWAYS_END, Gateway};
use crate::nodes::keepers::layout::Layout;
use crate::nodes::keepers::{self, Keeper, LAYOUTS, Layouts};
use crate::nodes::levels::{self, COURSE, Known, Lacking, Levels, Ready};
use crate::nodes::placement::Placement;
use crate::space::durability::{DURABILITIES, DURABILITIES_END, Durability};
use crate::space::mix::{MIXES, MIXES_END, Mix};
use crate::space::signing::{self, SIGNED, SIGNED_END};
use crate::space::{Assurance, Space, SpaceName};

/// The key of the next id.
pub(crate) const NEXT: &[u8] = b"next";
/// The key of the next space's id.
pub(crate) const NEXT_SPACE: &[u8] = b"next-space";
/// The prefix of every placement's key.
const SHARDS: &[u8] = b"shard/";
/// The first key after every placement's.
const SHARDS_END: &[u8] = b"shard0";
/// The prefix of every space's key.
const SPACES: &[u8] = b"space/";
/// The first key after every space's.
const SPACES_END: &[u8] = b"space0";

/// The key of the space called `name`, so that no two share one.
pub(crate) fn space_key(name: &SpaceName) -> Vec<u8> {
    [SPACES, name.as_str().as_bytes()].concat()
}

/// Every space, by name: the default and those the records hold. No
/// two share a name or an id.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Spaces(BTreeMap<SpaceName, Space>);

impl Spaces {
    /// The default space alone.
    fn founding() -> Self {
        Self(BTreeMap::from([(
            SpaceName::default_name(),
            Space::founding(),
        )]))
    }

    /// Adds `space`, called `name`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Invalid`] when a space has that name or that id
    /// already.
    fn add(&mut self, name: SpaceName, space: Space) -> Result<(), DecodeError> {
        let taken =
            self.0.contains_key(&name) || self.0.values().any(|other| other.id() == space.id());
        if taken {
            return Err(DecodeError::Invalid);
        }
        let _new: Option<Space> = self.0.insert(name, space);
        Ok(())
    }

    /// `mix`, when both its spaces are here.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Invalid`] when one is not.
    fn mix(&self, mix: Mix) -> Result<Mix, DecodeError> {
        let (low, high) = mix.spaces();
        let has = |id| self.0.values().any(|space: &Space| space.id() == id);
        if has(low) && has(high) {
            Ok(mix)
        } else {
            Err(DecodeError::Invalid)
        }
    }

    /// `durability` for the space `id`, when it is here and may be
    /// kept so: only a crash fault tolerant one may sync only so often.
    /// [`Durability::Sync`] has no record, so it is not taken either.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Invalid`] when it may not.
    fn keeps(
        &self,
        id: SpaceId,
        durability: Durability,
    ) -> Result<(SpaceId, Durability), DecodeError> {
        let crash_tolerant = self
            .0
            .values()
            .any(|space| space.id() == id && space.assurance() == Assurance::Cft);
        if crash_tolerant && durability != Durability::Sync {
            Ok((id, durability))
        } else {
            Err(DecodeError::Invalid)
        }
    }

    /// The space `id`, when it is here and its replicas may sign:
    /// only a crash fault tolerant one's choose to.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Invalid`] when they may not.
    fn signs(&self, id: SpaceId) -> Result<SpaceId, DecodeError> {
        self.crash_tolerant(id)
    }

    /// The space `id`, when it is here and the operator installs its
    /// apps: only a crash fault tolerant one's.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Invalid`] when the operator does not.
    fn installs(&self, id: SpaceId) -> Result<SpaceId, DecodeError> {
        self.crash_tolerant(id)
    }

    /// The space `id`, when it is here and crash fault tolerant.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Invalid`] when it is not.
    fn crash_tolerant(&self, id: SpaceId) -> Result<SpaceId, DecodeError> {
        let crash_tolerant = self
            .0
            .values()
            .any(|space| space.id() == id && space.assurance() == Assurance::Cft);
        if crash_tolerant {
            Ok(id)
        } else {
            Err(DecodeError::Invalid)
        }
    }

    /// Every space a cluster makes, which every registry does not
    /// hold from the start: all but the default.
    fn made(&self) -> impl Iterator<Item = (&SpaceName, &Space)> {
        self.0
            .iter()
            .filter(|(_, space)| space.id() != SpaceId::DEFAULT)
    }
}

/// The id stored as `next-space`, or the first id after
/// [`SpaceId::DEFAULT`] when none is.
pub(crate) fn next_space(stored: Option<&[u8]>) -> Result<SpaceId, DecodeError> {
    let Some(bytes) = stored else {
        return Ok(SpaceId::new(SpaceId::DEFAULT.get().saturating_add(1)));
    };
    let raw: [u8; 4] = bytes.try_into().map_err(|_| DecodeError::Invalid)?;
    Ok(SpaceId::new(u32::from_le_bytes(raw)))
}

/// The key of the placement of `id`. Big-endian, so placements sort by id.
pub(crate) fn shard_key(id: ShardId) -> Vec<u8> {
    [SHARDS, &id.get().to_be_bytes()].concat()
}

/// The bounds of every placement's key.
pub(crate) const fn shard_keys() -> (Bound<&'static [u8]>, Bound<&'static [u8]>) {
    (Bound::Included(SHARDS), Bound::Excluded(SHARDS_END))
}

/// The id stored as `next`, or the first id after [`ShardId::FIRST`] when
/// none is.
pub(crate) fn next_id(stored: Option<&[u8]>) -> Result<ShardId, DecodeError> {
    let Some(bytes) = stored else {
        return Ok(first_free());
    };
    let raw: [u8; 8] = bytes.try_into().map_err(|_| DecodeError::Invalid)?;
    Ok(ShardId::new(u64::from_le_bytes(raw)))
}

/// The id after the shards a cluster is founded with.
const fn first_free() -> ShardId {
    ShardId::new(ShardId::FIRST.get().saturating_add(1))
}

/// What the meta shard records: every space, every shard but itself,
/// where its replicas are, and the id the next split gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registry {
    spaces: Spaces,
    mixes: BTreeSet<Mix>,
    /// The durability of each space not kept [`Durability::Sync`].
    durabilities: BTreeMap<SpaceId, Durability>,
    /// The crash fault tolerant spaces whose replicas sign their logs.
    signed: BTreeSet<SpaceId>,
    /// The apps installed in each space, and who may write it: boxed,
    /// as most spaces have none.
    apps: Box<Apps>,
    placements: BTreeMap<ShardId, Placement>,
    /// Where each node that serves Redis clients serves them.
    gateways: BTreeMap<NodeId, Gateway>,
    /// Each node that runs a judge, and its model.
    judges: BTreeMap<NodeId, JudgeNode>,
    /// Each node that keeps pieces of chunks.
    keepers: BTreeMap<NodeId, Keeper>,
    /// Which each of them keeps.
    layouts: Layouts,
    /// The nodes that are to hold no replicas.
    absences: Absences,
    /// Which course the shards are to take, and which release each node runs.
    levels: Levels,
    next: ShardId,
}

impl Registry {
    /// What to write to the meta shard of a cluster restored with the
    /// shards `planted`, for it to record them and no other, whose records
    /// may be of a little earlier or later: where they are, and an id for
    /// the next split that none of them has. The records of spaces kept
    /// otherwise than crash fault tolerant stay as they are.
    ///
    /// The shards of a space may be `ahead` of its records: the latest
    /// revision that any of them is at. The records then go past it, so that
    /// the shards take what they say. So may they be on a later course than it
    /// records, which it then goes on from.
    ///
    /// # Errors
    ///
    /// When a placement is too long to encode.
    pub fn reconcile(
        &self,
        planted: &[Placement],
        ahead: &BTreeMap<SpaceId, Revision>,
    ) -> io::Result<WriteBatch> {
        let kept: BTreeSet<ShardId> = planted.iter().map(Placement::id).collect();
        let crash_tolerant = self.crash_tolerant();
        let gone = self.placements().filter(|placement| {
            placement.is_among(&crash_tolerant) && !kept.contains(&placement.id())
        });
        let mut batch = gone.fold(WriteBatch::new(), |batch, placement| {
            batch.delete(shard_key(placement.id()))
        });
        for placement in planted {
            let mut value = Vec::new();
            placement.encode(&mut value)?;
            batch = batch.put(shard_key(placement.id()), value);
        }
        for (space, revision) in ahead {
            if *revision > self.revision(*space) {
                let past = revision.next().get().to_le_bytes();
                batch = batch.put(revision_key(*space), past);
            }
        }
        let courses = planted.iter().filter_map(Placement::course);
        let recorded = self.heading().map(|heading| heading.course().turn());
        if let Some(course) = courses.max_by_key(|course| course.turn())
            && recorded.is_some_and(|turn| turn < course.turn())
        {
            batch = batch.put(COURSE, levels::record(Heading::new(course)));
        }
        let after = kept.last().map_or(0, |id| id.get().saturating_add(1));
        let next = self.next().get().max(after);
        Ok(batch.put(NEXT, next.to_le_bytes()))
    }

    /// The registry the meta shard's state `kv` holds. The default
    /// space is there from the start, and so is its first shard, at
    /// its first epoch, until a report replaces it; its replicas are not
    /// known until then.
    ///
    /// # Errors
    ///
    /// When a record does not decode, is stored under another shard's
    /// key, or a space's key names no space, or the default, or
    /// two spaces share an id, or a leave to mix names a space
    /// there is not.
    pub fn read<M: Medium>(kv: &KvStateOn<M>) -> Result<Self, Unread<M::Error>> {
        let mut spaces = Spaces::founding();
        for entry in kv.range(Bound::Included(SPACES), Bound::Excluded(SPACES_END)) {
            let (key, value) = entry.map_err(Unread::Medium)?;
            let name = key.strip_prefix(SPACES).ok_or(DecodeError::Invalid)?;
            let name = SpaceName::from_bytes(name)?;
            spaces.add(name, Space::decode(&value)?)?;
        }
        let mut mixes = BTreeSet::new();
        for entry in kv.range(Bound::Included(MIXES), Bound::Excluded(MIXES_END)) {
            let (key, _) = entry.map_err(Unread::Medium)?;
            let _new: bool = mixes.insert(spaces.mix(Mix::from_key(&key)?)?);
        }
        let mut durabilities = BTreeMap::new();
        let kept = (
            Bound::Included(DURABILITIES),
            Bound::Excluded(DURABILITIES_END),
        );
        for entry in kv.range(kept.0, kept.1) {
            let (key, value) = entry.map_err(Unread::Medium)?;
            let durability = Durability::from_record(&value)?;
            let (id, durability) = spaces.keeps(Durability::space(&key)?, durability)?;
            let _earlier: Option<Durability> = durabilities.insert(id, durability);
        }
        let mut signed = BTreeSet::new();
        for entry in kv.range(Bound::Included(SIGNED), Bound::Excluded(SIGNED_END)) {
            let (key, value) = entry.map_err(Unread::Medium)?;
            signing::check(&value)?;
            let _new: bool = signed.insert(spaces.signs(signing::space(&key)?)?);
        }
        let apps = Box::new(Apps::read(kv, |id| spaces.installs(id))?);
        let (start, end) = shard_keys();
        let mut placements = BTreeMap::new();
        for entry in kv.range(start, end) {
            let (key, value) = entry.map_err(Unread::Medium)?;
            let placement = Placement::decode(&value)?;
            let id = placement.id();
            if key != shard_key(id) {
                return Err(DecodeError::Invalid.into());
            }
            drop(placements.insert(id, placement));
        }
        let _founding: &mut Placement = placements
            .entry(ShardId::FIRST)
            .or_insert_with(|| Placement::new(Shard::first(), BTreeSet::new(), 0));
        let mut gateways = BTreeMap::new();
        for entry in kv.range(Bound::Included(GATEWAYS), Bound::Excluded(GATEWAYS_END)) {
            let (key, value) = entry.map_err(Unread::Medium)?;
            let gateway = Gateway::from_record(&key, &value)?;
            let _earlier: Option<Gateway> = gateways.insert(gateway.node(), gateway);
        }
        let mut judges = BTreeMap::new();
        for entry in kv.range(Bound::Included(JUDGES), Bound::Excluded(JUDGES_END)) {
            let (key, value) = entry.map_err(Unread::Medium)?;
            let judge = JudgeNode::from_record(&key, &value)?;
            let _earlier: Option<JudgeNode> = judges.insert(judge.node(), judge);
        }
        Ok(Self {
            spaces,
            mixes,
            durabilities,
            signed,
            apps,
            placements,
            gateways,
            judges,
            keepers: keepers::read(kv)?,
            layouts: Layouts::from_record(kv.get(LAYOUTS).map_err(Unread::Medium)?.as_deref())?,
            absences: Absences::from_kv(kv)?,
            levels: Levels::read(kv)?,
            next: next_id(kv.get(NEXT).map_err(Unread::Medium)?.as_deref())?,
        })
    }

    /// Whether one transaction may span `one` and `other`, spaces of
    /// different assurances: whether the operator gave the pair leave.
    #[must_use]
    pub fn mixes(&self, one: SpaceId, other: SpaceId) -> bool {
        Mix::new(one, other).is_some_and(|mix| self.mixes.contains(&mix))
    }

    /// Every pair given leave to mix.
    pub fn mixed(&self) -> impl Iterator<Item = &Mix> {
        self.mixes.iter()
    }

    /// How durably the replicas of the space `id` keep its writes:
    /// [`Durability::Sync`] unless the operator said otherwise.
    #[must_use]
    pub fn durability(&self, id: SpaceId) -> Durability {
        self.durabilities.get(&id).copied().unwrap_or_default()
    }

    /// How the replicas of the space `id` protect the entries their
    /// logs hold: those of a crash fault tolerant one
    /// [`Protection::Checksum`] unless the operator said otherwise, and
    /// those of a Byzantine fault tolerant one always
    /// [`Protection::Signature`].
    #[must_use]
    pub fn protection(&self, id: SpaceId) -> Protection {
        // @ael-label bft-spaces-sign
        let byzantine = self
            .spaces
            .0
            .values()
            .any(|space| space.id() == id && space.assurance() == Assurance::Bft);
        if byzantine || self.signed.contains(&id) {
            Protection::Signature
        } else {
            Protection::Checksum
        }
    }

    /// How often the versions that the apps of `space` keep changed.
    #[must_use]
    pub fn revision(&self, space: SpaceId) -> Revision {
        self.apps.revision(space)
    }

    /// The apps installed in `space`, each with the versions of it
    /// kept, in order of their names.
    pub fn apps(&self, space: SpaceId) -> impl Iterator<Item = (&AppName, &Editions)> {
        self.apps.of(space)
    }

    /// The apps of `space` that stood in for another one for a pull request and
    /// are to leave its shards at `now`, in order of their names.
    pub fn leaving(
        &self,
        space: SpaceId,
        now: SystemTime,
    ) -> impl Iterator<Item = (&AppName, Leaving)> {
        self.apps.leaving(space, publications::seconds(now))
    }

    /// Who may write `space`'s keys.
    #[must_use]
    pub fn writers(&self, space: SpaceId) -> Writers {
        self.apps.writers(space)
    }

    /// What a call in `space` may use: what [`Allowance::DEFAULT`] says
    /// but for what the operator said.
    #[must_use]
    pub fn allowance(&self, space: SpaceId) -> Allowance {
        self.apps.allowance(space)
    }

    /// Where the apps of `space` may call out to: nowhere unless the
    /// operator said where.
    #[must_use]
    pub fn destinations(&self, space: SpaceId) -> Destinations {
        self.apps.destinations(space)
    }

    /// The apps whose word the nodes take for who signed in to the apps of
    /// `space`: none unless the operator said which.
    #[must_use]
    pub fn sign_ins(&self, space: SpaceId) -> SignIns {
        self.apps.sign_ins(space)
    }

    /// Whether the replicas of `space` index its values for search:
    /// not unless the operator said so.
    #[must_use]
    pub fn searchable(&self, space: SpaceId) -> Searchable {
        self.apps.searchable(space)
    }

    /// Whether the replicas of `space` keep what each write changed.
    #[must_use]
    pub fn recording(&self, space: SpaceId) -> Recording {
        self.apps.recording(space)
    }

    /// What each app of `space` granted any keys outside its area
    /// may reach, by name: nothing unless the operator granted it.
    pub fn grants(&self, space: SpaceId) -> impl Iterator<Item = (&AppName, &Grants)> {
        self.apps.grants(space)
    }

    /// What the setup of each app of `space` is told that is told anything,
    /// by name.
    pub fn configs(&self, space: SpaceId) -> impl Iterator<Item = (&AppName, &Config)> {
        self.apps.configs(space)
    }

    /// Why each app of `space` is not installed whose setup failed, by name.
    pub fn failed(&self, space: SpaceId) -> impl Iterator<Item = (&AppName, &str)> {
        self.apps.failed(space)
    }

    /// Each app of `space` whose shards are to say how far they are with a
    /// change of the format of its data, by name.
    pub fn changing(&self, space: SpaceId) -> impl Iterator<Item = &AppName> {
        self.apps.changing(space)
    }

    /// What each app of `space` that spent anything spent on all its
    /// shards together, as their leaders last reported, by name.
    pub fn spent(&self, space: SpaceId) -> impl Iterator<Item = (&AppName, Spent)> {
        self.apps.spent(space)
    }

    /// What nobody may ask each app of `space` for a while that has any such,
    /// by name.
    pub fn pauses(&self, space: SpaceId) -> impl Iterator<Item = (&AppName, &Pauses)> {
        self.apps.pauses(space)
    }

    /// What each app of `space` with limits may spend, by name.
    pub fn limits(&self, space: SpaceId) -> impl Iterator<Item = (&AppName, Limits)> {
        self.apps.limits(space)
    }

    /// What curbs each app of `space` that spent more than its
    /// limits let it, its fuel counted from the start of `today`, by
    /// name: the leader of each of the space's shards installs it.
    pub fn curbs(&self, space: SpaceId, today: Day) -> impl Iterator<Item = (&AppName, Curb)> {
        self.apps.curbs(space, today)
    }

    /// The space called `name`, if there is one.
    #[must_use]
    pub fn space(&self, name: &SpaceName) -> Option<&Space> {
        self.spaces.0.get(name)
    }

    /// Every space, by name.
    pub fn spaces(&self) -> impl Iterator<Item = (&SpaceName, &Space)> {
        self.spaces.0.iter()
    }

    /// The placement of `id`, if the registry records it.
    #[must_use]
    pub fn placement(&self, id: ShardId) -> Option<&Placement> {
        self.placements.get(&id)
    }

    /// The replicas of each shard of the spaces that `chosen` picks.
    pub fn replicas(&self, chosen: impl Fn(&Space) -> bool) -> BTreeMap<ShardId, BTreeSet<NodeId>> {
        self.spaces()
            .filter(|(_, space)| chosen(space))
            .filter_map(|(_, space)| self.map(space.id()))
            .flat_map(|map| map.iter().map(Shard::id).collect::<Vec<_>>())
            .filter_map(|shard| Some((shard, self.placement(shard)?.replicas().clone())))
            .collect()
    }

    /// Every placement, by id.
    pub fn placements(&self) -> impl Iterator<Item = &Placement> {
        self.placements.values()
    }

    /// Where `node` serves Redis clients, if it does.
    #[must_use]
    pub fn gateway(&self, node: NodeId) -> Option<&Gateway> {
        self.gateways.get(&node)
    }

    /// Every node that serves Redis clients, by id.
    pub fn gateways(&self) -> impl Iterator<Item = &Gateway> {
        self.gateways.values()
    }

    /// Every node that runs a judge, by id.
    pub fn judges(&self) -> impl Iterator<Item = &JudgeNode> {
        self.judges.values()
    }

    /// Every node that keeps pieces of chunks, by id.
    pub fn keepers(&self) -> impl Iterator<Item = &Keeper> {
        self.keepers.values()
    }

    /// Each of them with how many seats it has in the layout there is.
    pub fn seated(&self) -> impl Iterator<Item = (&Keeper, usize)> {
        let shares = self.layouts.now().map(Layout::shares).unwrap_or_default();
        self.keepers().map(move |keeper| {
            let seats = shares.get(&keeper.node()).copied().unwrap_or(0);
            (keeper, seats)
        })
    }

    /// The code the chunks are kept in, and how many layouts there have
    /// been, for an operator to read.
    #[must_use]
    pub const fn coding(&self) -> &(impl fmt::Display + use<>) {
        &self.layouts
    }

    /// Why nodes are to hold no replicas, by the node.
    pub fn away(&self) -> impl Iterator<Item = &Absence> {
        self.absences.iter()
    }

    /// The course the shards are to take, and how it goes on: `None` until the
    /// meta shard's leader recorded the first.
    #[must_use]
    pub const fn heading(&self) -> Option<Heading> {
        self.levels.heading()
    }

    /// Which release `node` runs, if it told.
    #[must_use]
    pub fn known(&self, node: NodeId) -> Option<&Known> {
        self.levels.known(node)
    }

    /// Whether the shards may go on to the next level, where the cluster has
    /// `nodes` besides those that hold replicas, and the meta shard is on
    /// `course`.
    ///
    /// # Errors
    ///
    /// What it lacks.
    pub fn ready(&self, nodes: &BTreeSet<NodeId>, course: Course) -> Result<Ready, Lacking> {
        let crash_tolerant = self.crash_tolerant();
        let placed = || {
            let placements = self.placements();
            placements.filter(|placement| placement.is_among(&crash_tolerant))
        };
        let holding = placed().flat_map(Placement::replicas);
        let nodes = nodes.iter().chain(holding).copied().collect();
        let shards = placed().map(|placement| (placement.id(), placement.course()));
        self.levels
            .lacking(&nodes, shards.chain([(ShardId::META, Some(course))]))
    }

    /// The crash fault tolerant spaces.
    fn crash_tolerant(&self) -> BTreeSet<SpaceId> {
        self.spaces()
            .filter(|(_, space)| space.assurance() == Assurance::Cft)
            .map(|(_, space)| space.id())
            .collect()
    }

    /// The nodes their operator drains.
    #[must_use]
    pub fn draining(&self) -> BTreeSet<NodeId> {
        self.absences.draining()
    }

    /// Which piece of which chunk each of the keepers keeps, for whoever
    /// goes by that alone.
    #[must_use]
    pub fn into_layouts(self) -> Layouts {
        self.layouts
    }

    /// The id the next split will get.
    #[must_use]
    pub const fn next(&self) -> ShardId {
        self.next
    }

    /// The map clients route by in `space`, or `None` while the shards
    /// recorded there do not hold every key of it exactly once: a split
    /// reported by one half, or a space there is not.
    #[must_use]
    pub fn map(&self, space: SpaceId) -> Option<ShardMap> {
        let shards = self.placements().map(|placement| placement.shard().clone());
        ShardMap::from_shards(space, shards)
    }

    /// The same, where those of `known` that a node knows of its own shards go
    /// before older records of them: a shard that split is found by its halves
    /// before either is recorded. A space goes by them only if its shards
    /// then hold every key of it exactly once.
    #[must_use]
    pub fn knowing(mut self, known: impl IntoIterator<Item = Placement>) -> Self {
        let mut newer: BTreeMap<SpaceId, Vec<Placement>> = BTreeMap::new();
        for placement in known {
            let recorded = self.placements.get(&placement.id());
            if recorded.is_none_or(|recorded| placement.supersedes(recorded)) {
                let space = placement.shard().space();
                newer.entry(space).or_default().push(placement);
            }
        }
        for (space, placements) in newer {
            let mut together = self.placements.clone();
            together.extend(placements.into_iter().map(|one| (one.id(), one)));
            let shards = together.values().map(|one| one.shard().clone());
            if self.spaces.0.values().any(|one| one.id() == space)
                && ShardMap::from_shards(space, shards).is_some()
            {
                self.placements = together;
            }
        }
        self
    }

    /// Writes the registry as `next u64 | count u32 | bytes(placement)*
    /// | count u32 (bytes(name) bytes(space))* | count u32 (low u32
    /// high u32)* | count u32 (space u32 durability)* | count u32
    /// space u32* | apps | count u32 (node u64 addr)* | count u32 (node u64
    /// model [u8; 32])* | keepers | layouts | absences | levels`, placements by
    /// id, spaces by name, pairs given leave to mix, durabilities and
    /// the spaces that sign by space in order, the apps as
    /// the apps module encodes them, the keepers, layouts, absences and levels as theirs do, and
    /// gateways and judges by node,
    /// each as [`Placement::encode`],
    /// [`Space::encode`] and a durability's record write it. The
    /// default space is left out, since every registry holds it, and
    /// so is every durability that is [`Durability::Sync`].
    ///
    /// # Errors
    ///
    /// When `out` fails, or something is too long for its prefix.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.next.get().to_le_bytes());
        let count = u32::try_from(self.placements.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        for placement in self.placements.values() {
            let mut encoded = Vec::new();
            placement.encode(&mut encoded)?;
            put_bytes(out, &encoded)?;
        }
        let made_count = u32::try_from(self.spaces.made().count()).map_err(io::Error::other)?;
        out.extend_from_slice(&made_count.to_le_bytes());
        for (name, space) in self.spaces.made() {
            put_bytes(out, name.as_str().as_bytes())?;
            let mut encoded = Vec::new();
            space.encode(&mut encoded)?;
            put_bytes(out, &encoded)?;
        }
        let mix_count = u32::try_from(self.mixes.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&mix_count.to_le_bytes());
        for mix in &self.mixes {
            mix.encode(out);
        }
        let kept_count = u32::try_from(self.durabilities.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&kept_count.to_le_bytes());
        for (id, durability) in &self.durabilities {
            out.extend_from_slice(&id.get().to_le_bytes());
            durability.encode(out);
        }
        let signed_count = u32::try_from(self.signed.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&signed_count.to_le_bytes());
        for id in &self.signed {
            out.extend_from_slice(&id.get().to_le_bytes());
        }
        self.apps.encode(out)?;
        let gateway_count = u32::try_from(self.gateways.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&gateway_count.to_le_bytes());
        for gateway in self.gateways.values() {
            gateway.encode(out)?;
        }
        let judge_count = u32::try_from(self.judges.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&judge_count.to_le_bytes());
        for judge in self.judges.values() {
            judge.encode(out);
        }
        keepers::encode(&self.keepers, out)?;
        self.layouts.encode(out)?;
        self.absences.encode(out)?;
        self.levels.encode(out)
    }

    /// Reads a registry written by [`Registry::encode`] off the front of
    /// `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode, or names a shard, a space or a pair
    /// twice or out of order, or names the meta shard, or the default
    /// space or its id, or pairs a space there is not.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let next = ShardId::new(reader.read()?);
        let mut placements = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let placement = Placement::decode(reader.bytes()?)?;
            let id = placement.id();
            let ascending = placements
                .last_key_value()
                .is_none_or(|(last, _)| *last < id);
            if !ascending || id == ShardId::META {
                return Err(DecodeError::Invalid);
            }
            drop(placements.insert(id, placement));
        }
        let mut spaces = Spaces::founding();
        for _ in 0..reader.read::<u32>()? {
            let name = SpaceName::from_bytes(reader.bytes()?)?;
            // Above the last, so in order and once.
            if spaces.made().last().is_some_and(|(last, _)| *last >= name) {
                return Err(DecodeError::Invalid);
            }
            spaces.add(name, Space::decode(reader.bytes()?)?)?;
        }
        let mut mixes = BTreeSet::new();
        for _ in 0..reader.read::<u32>()? {
            let mix = spaces.mix(Mix::decode(reader)?)?;
            // Above the last, so in order and once.
            if mixes.last().is_some_and(|last| *last >= mix) {
                return Err(DecodeError::Invalid);
            }
            let _new: bool = mixes.insert(mix);
        }
        let mut durabilities = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let id = SpaceId::new(reader.read()?);
            let (id, durability) = spaces.keeps(id, Durability::decode(reader)?)?;
            // Above the last, so in order and once.
            if durabilities
                .last_key_value()
                .is_some_and(|(last, _)| *last >= id)
            {
                return Err(DecodeError::Invalid);
            }
            let _earlier: Option<Durability> = durabilities.insert(id, durability);
        }
        let mut signed = BTreeSet::new();
        for _ in 0..reader.read::<u32>()? {
            let id = spaces.signs(SpaceId::new(reader.read()?))?;
            // Above the last, so in order and once.
            if signed.last().is_some_and(|last| *last >= id) {
                return Err(DecodeError::Invalid);
            }
            let _new: bool = signed.insert(id);
        }
        let apps = Box::new(Apps::decode(reader, |id| spaces.installs(id))?);
        let mut gateways = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let gateway = Gateway::decode(reader)?;
            // Above the last, so in order and once.
            if gateways
                .last_key_value()
                .is_some_and(|(last, _)| *last >= gateway.node())
            {
                return Err(DecodeError::Invalid);
            }
            let _earlier: Option<Gateway> = gateways.insert(gateway.node(), gateway);
        }
        let mut judges = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let judge = JudgeNode::decode(reader)?;
            // Above the last, so in order and once.
            if judges
                .last_key_value()
                .is_some_and(|(last, _)| *last >= judge.node())
            {
                return Err(DecodeError::Invalid);
            }
            let _earlier: Option<JudgeNode> = judges.insert(judge.node(), judge);
        }
        let keepers = keepers::decode(reader)?;
        let layouts = Layouts::decode(reader)?;
        let absences = Absences::decode(reader)?;
        let levels = Levels::decode(reader)?;
        Ok(Self {
            spaces,
            mixes,
            durabilities,
            signed,
            apps,
            placements,
            gateways,
            judges,
            keepers,
            layouts,
            absences,
            levels,
            next,
        })
    }
}

/// How many times a transaction that another one overtook is run again.
pub(crate) const ATTEMPTS: usize = 8;

/// Runs `attempt` until it does not abort, [`ATTEMPTS`] times at most:
/// an abort means another transaction overtook it, and a write a leader
/// change lost never took effect, so running it again may succeed.
pub(crate) async fn retried<T, F>(mut attempt: impl FnMut() -> F) -> crate::Result<T>
where
    F: Future<Output = crate::Result<T>>,
{
    for _ in 0..ATTEMPTS {
        match attempt().await {
            Err(MetaError::Consensus(error)) if error.may_run_again() => {}
            outcome => return outcome,
        }
    }
    Err(MetaError::Contended)
}

/// The space called `name`, as `txn` reads its record.
pub(crate) fn recorded(
    txn: &mut impl Transaction,
    name: &SpaceName,
) -> crate::Result<Option<Space>> {
    if *name == SpaceName::default_name() {
        return Ok(Some(Space::founding()));
    }
    let record = txn.get(&space_key(name))?;
    Ok(record.map(|bytes| Space::decode(&bytes)).transpose()?)
}

#[cfg(test)]
mod tests {
    use oleaph_levels::{Course, Heading, Release, Step};
    use std::collections::{BTreeMap, BTreeSet};

    use oleaph_codec::DecodeError;
    use oleaph_consensus::NodeId;
    use oleaph_shard::{Epoch, Shard, ShardId, ShardMap, SpaceId, Split};
    use oleaph_storage::{Allowance, Command, Heap, KvState, Revision, Version, WriteBatch};

    use oleaph_codec::{Reader, put_bytes};

    use super::{
        COURSE, Known, Lacking, NEXT, Registry, next_space, revision_key, shard_key, space_key,
    };
    use crate::Unread;
    use crate::nodes::announcement::{JudgeNode, Model, judge_key};
    use crate::nodes::gateways::Gateway;
    use crate::nodes::placement::Placement;
    use crate::space::durability::{Durability, Period};
    use crate::space::mix::Mix;
    use crate::space::signing;
    use crate::space::{Assurance, Space, SpaceName};
    use oleaph_wal::Protection;

    fn record(state: &mut KvState, version: u64, key: Vec<u8>, value: Vec<u8>) {
        let write = WriteBatch::new().put(key, value);
        let _outcome = state.apply(Version::new(version), Command::Kv(write));
    }

    fn placed(shard: &Shard) -> Placement {
        Placement::new(shard.clone(), BTreeSet::from([NodeId::new(1)]), 1)
    }

    fn encoded(placement: &Placement) -> Vec<u8> {
        let mut out = Vec::new();
        placement.encode(&mut out).unwrap();
        out
    }

    #[test]
    fn an_empty_meta_shard_holds_the_first_shard() {
        let registry = Registry::read(&KvState::default()).unwrap();
        assert_eq!(
            registry.map(SpaceId::DEFAULT),
            Some(ShardMap::new()),
            "the first shard"
        );
        assert_eq!(registry.next(), ShardId::new(2), "the next id");
        let first = registry.placement(ShardId::FIRST).unwrap();
        assert!(first.replicas().is_empty(), "no replicas known");
        let alone = BTreeMap::from([(ShardId::FIRST, BTreeSet::new())]);
        assert_eq!(registry.replicas(|_| true), alone);
        assert_eq!(registry.replicas(|_| false), BTreeMap::new());
        assert_eq!(registry.placement(ShardId::new(2)), None, "nothing else");
    }

    #[test]
    fn the_map_tiles_only_once_both_halves_are_recorded() {
        let halves = Shard::first()
            .split(&Split::new("m", ShardId::new(2), Epoch::ZERO))
            .unwrap();
        let mut state = KvState::default();
        let left = placed(halves.left());
        record(&mut state, 1, shard_key(ShardId::FIRST), encoded(&left));
        assert_eq!(
            Registry::read(&state).unwrap().map(SpaceId::DEFAULT),
            None,
            "a gap"
        );
        let right = placed(halves.right());
        record(&mut state, 2, shard_key(ShardId::new(2)), encoded(&right));
        record(&mut state, 3, NEXT.to_vec(), 3_u64.to_le_bytes().to_vec());
        let registry = Registry::read(&state).unwrap();
        let mut expected = ShardMap::new();
        expected.split(&halves).unwrap();
        assert_eq!(
            registry.map(SpaceId::DEFAULT),
            Some(expected),
            "both halves"
        );
        assert_eq!(registry.next(), ShardId::new(3), "next");
        assert_eq!(registry.placements().count(), 2, "two");
        assert_eq!(registry.placement(ShardId::new(2)), Some(&right), "by id");
    }

    #[test]
    fn a_registry_tells_what_each_app_is_granted() {
        let name: SpaceName = "games".parse().unwrap();
        let games = SpaceId::new(1);
        let space = Space::new(games, Assurance::Cft);
        let mut bytes = Vec::new();
        space.encode(&mut bytes).unwrap();
        let mut state = KvState::default();
        record(&mut state, 1, space_key(&name), bytes);
        let key = [&b"grants/"[..], &games.get().to_be_bytes(), b"shop"].concat();
        record(&mut state, 2, key, b"read:users/".to_vec());
        let registry = Registry::read(&state).unwrap();
        let granted: Vec<(String, String)> = registry
            .grants(games)
            .map(|(app, grants)| (app.to_string(), grants.to_string()))
            .collect();
        assert_eq!(granted, [("shop".to_owned(), "read:users/".to_owned())]);
        assert_eq!(registry.grants(SpaceId::DEFAULT).count(), 0, "none");
    }

    #[test]
    fn a_registry_tells_what_a_call_may_use() {
        let name: SpaceName = "games".parse().unwrap();
        let games = SpaceId::new(1);
        let space = Space::new(games, Assurance::Cft);
        let mut bytes = Vec::new();
        space.encode(&mut bytes).unwrap();
        let mut state = KvState::default();
        record(&mut state, 1, space_key(&name), bytes);
        let key = [&b"heap/"[..], &games.get().to_be_bytes()].concat();
        record(&mut state, 2, key, b"256MiB".to_vec());
        let registry = Registry::read(&state).unwrap();
        assert_eq!(
            registry.allowance(games),
            Allowance::DEFAULT.holding(Heap::new(256).unwrap()),
            "as the operator said"
        );
        assert_eq!(registry.allowance(SpaceId::DEFAULT), Allowance::DEFAULT);
    }

    #[test]
    fn spaces_route_by_their_own_shards() {
        let name: SpaceName = "payments".parse().unwrap();
        let other = SpaceId::new(1);
        let space = Space::new(other, Assurance::Cft);
        let mut bytes = Vec::new();
        space.encode(&mut bytes).unwrap();
        let mut state = KvState::default();
        record(&mut state, 1, space_key(&name), bytes);
        let own = Shard::whole(other, ShardId::new(2));
        record(&mut state, 2, shard_key(own.id()), encoded(&placed(&own)));
        let registry = Registry::read(&state).unwrap();
        assert_eq!(registry.space(&name), Some(&space), "by name");
        let default = registry.space(&SpaceName::default_name());
        assert_eq!(default, Some(&Space::founding()), "the default");
        let names: Vec<&str> = registry
            .spaces()
            .map(|(called, _)| called.as_str())
            .collect();
        assert_eq!(names, ["default", "payments"], "both, by name");
        assert_eq!(
            registry.map(SpaceId::DEFAULT),
            Some(ShardMap::new()),
            "default"
        );
        let own_map = registry.map(other).unwrap();
        assert_eq!(own_map.locate(b"k"), &own, "its own shard");
        assert_eq!(registry.map(SpaceId::new(9)), None, "no such space");
        let mut out = Vec::new();
        registry.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        assert_eq!(Registry::decode(&mut reader), Ok(registry), "roundtrip");
        assert!(reader.finish().is_ok(), "nothing left");
    }

    #[test]
    fn a_split_is_known_before_it_is_recorded() {
        let registry = Registry::read(&KvState::default()).unwrap();
        let halves = Shard::first()
            .split(&Split::new("m", ShardId::new(2), Epoch::ZERO))
            .unwrap();
        let [left, right] = [halves.left(), halves.right()].map(placed);
        let known = |placements: &[&Placement]| {
            let placements = placements.iter().map(|one| (*one).clone());
            registry.clone().knowing(placements)
        };
        let both = known(&[&left, &right]);
        let map = both.map(SpaceId::DEFAULT).unwrap();
        assert_eq!(map.locate(b"z").id(), ShardId::new(2));
        assert_eq!(both.placement(ShardId::FIRST), Some(&left));

        assert_eq!(known(&[&left]), registry, "one half leaves keys out");
        assert_eq!(known(&[&right]), registry, "and so does the other");
        let first = placed(&Shard::first());
        assert_eq!(both.clone().knowing([first]), both, "it is older");
        let nowhere = placed(&Shard::whole(SpaceId::new(7), ShardId::new(9)));
        assert_eq!(known(&[&nowhere]), registry, "a space there is not");
    }

    #[test]
    fn a_restored_registry_forgets_the_crash_tolerant_shards_that_are_gone() {
        let name: SpaceName = "ledger".parse().unwrap();
        let ledger = SpaceId::new(1);
        let mut bytes = Vec::new();
        Space::new(ledger, Assurance::Bft)
            .encode(&mut bytes)
            .unwrap();
        let mut state = KvState::default();
        record(&mut state, 1, space_key(&name), bytes);
        let kept = Shard::whole(ledger, ShardId::new(5));
        let gone = Shard::whole(SpaceId::DEFAULT, ShardId::new(3));
        for (version, shard) in [(2, &kept), (3, &gone)] {
            let placement = encoded(&placed(shard));
            record(&mut state, version, shard_key(shard.id()), placement);
        }
        let first = placed(&Shard::first());
        let registry = Registry::read(&state).unwrap();
        let batch = registry
            .reconcile(std::slice::from_ref(&first), &BTreeMap::new())
            .unwrap();
        let _outcome = state.apply(Version::new(4), Command::Kv(batch));
        let righted = Registry::read(&state).unwrap();
        assert_eq!(righted.placement(ShardId::FIRST), Some(&first));
        assert_eq!(righted.placement(kept.id()), Some(&placed(&kept)), "BFT");
        assert_eq!(righted.placement(gone.id()), None, "not restored");
    }

    #[test]
    fn records_older_than_the_shards_restored_with_them_go_past_those() {
        let mut state = KvState::default();
        let three = Revision::new(3).get().to_le_bytes().to_vec();
        record(&mut state, 1, revision_key(SpaceId::DEFAULT), three);
        let righted = |ahead: u64| {
            let registry = Registry::read(&state).unwrap();
            let ahead = BTreeMap::from([(SpaceId::DEFAULT, Revision::new(ahead))]);
            let mut state = state.clone();
            let batch = registry.reconcile(&[], &ahead).unwrap();
            let _outcome = state.apply(Version::new(2), Command::Kv(batch));
            Registry::read(&state).unwrap().revision(SpaceId::DEFAULT)
        };
        assert_eq!(righted(2), Revision::new(3), "the shards follow");
        assert_eq!(righted(3), Revision::new(3), "they agree");
        assert_eq!(righted(5), Revision::new(6), "they would take none before");
    }

    //= docs/cluster.md#transactions-across-spaces
    //# To span a `cft` and a `bft` space, an operator allows that pair first,
    //# with `mix <name> <name>`.
    #[test]
    fn pairs_given_leave_mix_and_name_spaces_there_are() {
        let name: SpaceName = "ledger".parse().unwrap();
        let ledger = SpaceId::new(3);
        let mut bytes = Vec::new();
        Space::new(ledger, Assurance::Bft)
            .encode(&mut bytes)
            .unwrap();
        let mut state = KvState::default();
        record(&mut state, 1, space_key(&name), bytes);
        let mix = Mix::new(ledger, SpaceId::DEFAULT).unwrap();
        record(&mut state, 2, mix.key(), Vec::new());
        let registry = Registry::read(&state).unwrap();
        assert!(registry.mixes(SpaceId::DEFAULT, ledger), "given leave");
        assert!(registry.mixes(ledger, SpaceId::DEFAULT), "either way");
        assert!(!registry.mixes(ledger, ledger), "not with itself");
        assert!(!registry.mixes(ledger, SpaceId::new(4)), "not with another");
        assert_eq!(registry.mixed().collect::<Vec<_>>(), [&mix], "listed");
        let mut out = Vec::new();
        registry.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        assert_eq!(Registry::decode(&mut reader), Ok(registry), "roundtrip");
        let stranger = Mix::new(ledger, SpaceId::new(4)).unwrap();
        record(&mut state, 3, stranger.key(), Vec::new());
        assert_eq!(
            Registry::read(&state),
            Err(Unread::Record(DecodeError::Invalid)),
            "a space there is not"
        );
        let mixed_wire = |pairs: &[Mix]| {
            let mut listed = wire(&[("ledger", 3), ("payments", 4)]);
            let at = listed.len().saturating_sub(119);
            listed.truncate(at);
            listed.extend_from_slice(&u32::try_from(pairs.len()).unwrap().to_le_bytes());
            for pair in pairs {
                pair.encode(&mut listed);
            }
            listed.extend_from_slice(&[0; 115]);
            let mut rest = Reader::new(&listed);
            let decoded = Registry::decode(&mut rest)?;
            rest.finish().map(|()| decoded)
        };
        let later = Mix::new(SpaceId::new(4), SpaceId::DEFAULT).unwrap();
        assert!(mixed_wire(&[mix, later]).is_ok(), "in order");
        for (pairs, why) in [([later, mix], "out of order"), ([mix, mix], "twice")] {
            assert_eq!(mixed_wire(&pairs), Err(DecodeError::Invalid), "{why}");
        }
    }

    #[test]
    fn a_crash_fault_tolerant_space_syncs_as_its_record_says() {
        let interval = Durability::Interval(Period::from_millis(100).unwrap());
        let mut state = KvState::default();
        let payments: SpaceName = "payments".parse().unwrap();
        record(&mut state, 1, space_key(&payments), space(2));
        let kept = Durability::key(SpaceId::new(2));
        record(&mut state, 2, kept.clone(), interval.record().unwrap());
        let default = Durability::key(SpaceId::DEFAULT);
        record(&mut state, 3, default, interval.record().unwrap());
        let registry = Registry::read(&state).unwrap();
        assert_eq!(registry.durability(SpaceId::new(2)), interval, "kept");
        assert_eq!(
            registry.durability(SpaceId::DEFAULT),
            interval,
            "the default"
        );
        assert_eq!(
            registry.durability(SpaceId::new(9)),
            Durability::Sync,
            "no record"
        );
        let mut out = Vec::new();
        registry.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        assert_eq!(Registry::decode(&mut reader), Ok(registry), "roundtrip");

        for (key, value, why) in [
            (kept.clone(), vec![0], "sync has no record"),
            (
                Durability::key(SpaceId::new(9)),
                interval.record().unwrap(),
                "no such space",
            ),
            (kept.clone(), vec![1, 0], "damaged"),
            (
                b"durability/\0\0\x02".to_vec(),
                interval.record().unwrap(),
                "a short key",
            ),
        ] {
            let mut bad = state.clone();
            record(&mut bad, 4, key, value);
            assert!(Registry::read(&bad).is_err(), "{why}");
        }
        let mut ledger = KvState::default();
        let name: SpaceName = "ledger".parse().unwrap();
        let mut bytes = Vec::new();
        Space::new(SpaceId::new(2), Assurance::Bft)
            .encode(&mut bytes)
            .unwrap();
        record(&mut ledger, 1, space_key(&name), bytes);
        record(&mut ledger, 2, kept, interval.record().unwrap());
        assert_eq!(
            Registry::read(&ledger),
            Err(Unread::Record(DecodeError::Invalid)),
            "a bft space syncs each write"
        );

        let kept_wire = |ids: &[u32]| {
            let mut listed = wire(&[("ledger", 1), ("payments", 2)]);
            let at = listed.len().saturating_sub(115);
            listed.truncate(at);
            listed.extend_from_slice(&u32::try_from(ids.len()).unwrap().to_le_bytes());
            for id in ids {
                listed.extend_from_slice(&id.to_le_bytes());
                interval.encode(&mut listed);
            }
            listed.extend_from_slice(&[0; 111]);
            Registry::decode(&mut Reader::new(&listed))
        };
        assert!(kept_wire(&[1, 2]).is_ok(), "in order");
        for (ids, why) in [
            (&[2, 1][..], "out of order"),
            (&[1, 1][..], "twice"),
            (&[3][..], "no such space"),
        ] {
            assert_eq!(kept_wire(ids), Err(DecodeError::Invalid), "{why}");
        }
    }

    #[test]
    fn a_crash_fault_tolerant_space_signs_as_its_record_says() {
        let mut state = KvState::default();
        let payments: SpaceName = "payments".parse().unwrap();
        record(&mut state, 1, space_key(&payments), space(2));
        let signed = signing::key(SpaceId::new(2));
        record(&mut state, 2, signed.clone(), vec![1]);
        let registry = Registry::read(&state).unwrap();
        assert_eq!(
            registry.protection(SpaceId::new(2)),
            Protection::Signature,
            "signed"
        );
        assert_eq!(
            registry.protection(SpaceId::DEFAULT),
            Protection::Checksum,
            "no record"
        );
        let mut out = Vec::new();
        registry.encode(&mut out).unwrap();
        assert_eq!(
            Registry::decode(&mut Reader::new(&out)),
            Ok(registry),
            "roundtrip"
        );
        for (key, value, why) in [
            (signed.clone(), Vec::new(), "nothing"),
            (signed.clone(), vec![0], "a checksum"),
            (signed.clone(), vec![1, 1], "more"),
            (signing::key(SpaceId::new(9)), vec![1], "no such space"),
            (b"signed/\0\0\x02".to_vec(), vec![1], "a short key"),
        ] {
            let mut bad = state.clone();
            record(&mut bad, 3, key, value);
            assert!(Registry::read(&bad).is_err(), "{why}");
        }
        let mut ledger = KvState::default();
        let name: SpaceName = "ledger".parse().unwrap();
        let mut bytes = Vec::new();
        Space::new(SpaceId::new(2), Assurance::Bft)
            .encode(&mut bytes)
            .unwrap();
        record(&mut ledger, 1, space_key(&name), bytes);
        assert_eq!(
            Registry::read(&ledger).unwrap().protection(SpaceId::new(2)),
            Protection::Signature,
            "a bft space signs without a record"
        );
        record(&mut ledger, 2, signed, vec![1]);
        assert_eq!(
            Registry::read(&ledger),
            Err(Unread::Record(DecodeError::Invalid)),
            "a bft space always signs"
        );

        let signed_wire = |ids: &[u32]| {
            let mut listed = wire(&[("ledger", 1), ("payments", 2)]);
            let at = listed.len().saturating_sub(111);
            listed.truncate(at);
            listed.extend_from_slice(&u32::try_from(ids.len()).unwrap().to_le_bytes());
            for id in ids {
                listed.extend_from_slice(&id.to_le_bytes());
            }
            listed.extend_from_slice(&[0; 107]);
            Registry::decode(&mut Reader::new(&listed))
        };
        assert!(signed_wire(&[1, 2]).is_ok(), "in order");
        for (ids, why) in [
            (&[2, 1][..], "out of order"),
            (&[1, 1][..], "twice"),
            (&[3][..], "no such space"),
        ] {
            assert_eq!(signed_wire(ids), Err(DecodeError::Invalid), "{why}");
        }
    }

    #[test]
    fn nodes_serve_redis_clients_where_their_records_say() {
        let mut state = KvState::default();
        let two = Gateway::new(NodeId::new(2), "127.0.0.1:6380".parse().unwrap());
        let one = Gateway::new(NodeId::new(1), "[::1]:6379".parse().unwrap());
        record(&mut state, 1, two.key(), two.value().unwrap());
        record(&mut state, 2, one.key(), one.value().unwrap());
        let registry = Registry::read(&state).unwrap();
        assert_eq!(registry.gateway(NodeId::new(2)), Some(&two));
        assert_eq!(registry.gateway(NodeId::new(3)), None, "no record");
        assert_eq!(
            registry.gateways().collect::<Vec<_>>(),
            [&one, &two],
            "by node"
        );
        let mut out = Vec::new();
        registry.encode(&mut out).unwrap();
        assert_eq!(
            Registry::decode(&mut Reader::new(&out)),
            Ok(registry),
            "roundtrip"
        );
        let mut bad = state.clone();
        record(&mut bad, 3, b"gateway/\x01".to_vec(), one.value().unwrap());
        assert!(Registry::read(&bad).is_err(), "a short key");
        let listed = |gateways: &[Gateway]| {
            let mut listed = wire(&[]);
            let at = listed.len().saturating_sub(31);
            listed.truncate(at);
            listed.extend_from_slice(&u32::try_from(gateways.len()).unwrap().to_le_bytes());
            for gateway in gateways {
                gateway.encode(&mut listed).unwrap();
            }
            listed.extend_from_slice(&[0; 31]);
            Registry::decode(&mut Reader::new(&listed))
        };
        assert!(listed(&[one.clone(), two.clone()]).is_ok(), "in order");
        assert_eq!(
            listed(&[two, one.clone()]),
            Err(DecodeError::Invalid),
            "out of order"
        );
        assert_eq!(
            listed(&[one.clone(), one]),
            Err(DecodeError::Invalid),
            "twice"
        );
    }

    #[test]
    fn nodes_run_judges_as_their_records_say() {
        let mut state = KvState::default();
        let two = JudgeNode::new(NodeId::new(2), Model::new([2; 32]));
        let one = JudgeNode::new(NodeId::new(1), Model::new([1; 32]));
        for (version, judge) in [(1, two), (2, one)] {
            record(
                &mut state,
                version,
                judge_key(judge.node()),
                judge.model().digest().to_vec(),
            );
        }
        let registry = Registry::read(&state).unwrap();
        assert_eq!(
            registry.judges().collect::<Vec<_>>(),
            [&one, &two],
            "by node"
        );
        let mut out = Vec::new();
        registry.encode(&mut out).unwrap();
        assert_eq!(
            Registry::decode(&mut Reader::new(&out)),
            Ok(registry),
            "roundtrip"
        );
        let mut bad = state.clone();
        record(&mut bad, 3, b"judge/\x01".to_vec(), vec![1; 32]);
        assert!(Registry::read(&bad).is_err(), "a short key");
        let listed = |judges: &[JudgeNode]| {
            let mut listed = wire(&[]);
            let at = listed.len().saturating_sub(27);
            listed.truncate(at);
            listed.extend_from_slice(&u32::try_from(judges.len()).unwrap().to_le_bytes());
            for judge in judges {
                judge.encode(&mut listed);
            }
            listed.extend_from_slice(&[0; 27]);
            Registry::decode(&mut Reader::new(&listed))
        };
        assert!(listed(&[one, two]).is_ok(), "in order");
        assert_eq!(
            listed(&[two, one]),
            Err(DecodeError::Invalid),
            "out of order"
        );
        assert_eq!(listed(&[one, one]), Err(DecodeError::Invalid), "twice");
    }

    /// A space's record.
    fn space(id: u32) -> Vec<u8> {
        let mut out = Vec::new();
        Space::new(SpaceId::new(id), Assurance::Cft)
            .encode(&mut out)
            .unwrap();
        out
    }

    /// The bytes of a registry with no placements and `spaces`, each
    /// a name and its record, in the order given.
    fn wire(spaces: &[(&str, u32)]) -> Vec<u8> {
        let mut out = 2_u64.to_le_bytes().to_vec();
        out.extend_from_slice(&0_u32.to_le_bytes());
        out.extend_from_slice(&u32::try_from(spaces.len()).unwrap().to_le_bytes());
        for (name, id) in spaces {
            put_bytes(&mut out, name.as_bytes()).unwrap();
            put_bytes(&mut out, &space(*id)).unwrap();
        }
        // No pairs mix, every space syncs, none signs, none has apps,
        // anyone writes each, every call may use the default allowance, no
        // app calls out, none is searchable or keeps changes, no app is granted keys outside its
        // area or spent anything or stands in for another, no app ever changed,
        // no node serves Redis clients, none runs a judge, none keeps pieces,
        // nor ever did, none is away, no course was recorded, and no node told
        // its release.
        out.extend_from_slice(&[0; 119]);
        out
    }

    #[test]
    fn misnamed_or_twice_numbered_spaces_are_rejected() {
        let payments: SpaceName = "payments".parse().unwrap();
        let ledger: SpaceName = "ledger".parse().unwrap();
        let mut misnamed = KvState::default();
        record(&mut misnamed, 1, b"space/Bad".to_vec(), space(1));
        assert_eq!(
            Registry::read(&misnamed),
            Err(Unread::Record(DecodeError::Invalid)),
            "misnamed"
        );
        let mut twice = KvState::default();
        record(&mut twice, 1, space_key(&payments), space(1));
        record(&mut twice, 2, space_key(&ledger), space(1));
        assert_eq!(
            Registry::read(&twice),
            Err(Unread::Record(DecodeError::Invalid)),
            "an id twice"
        );
        let mut default_id = KvState::default();
        record(&mut default_id, 1, space_key(&ledger), space(0));
        assert_eq!(
            Registry::read(&default_id),
            Err(Unread::Record(DecodeError::Invalid)),
            "the default's id"
        );
        let mut default_name = KvState::default();
        let default = SpaceName::default_name();
        record(&mut default_name, 1, space_key(&default), space(3));
        assert_eq!(
            Registry::read(&default_name),
            Err(Unread::Record(DecodeError::Invalid)),
            "the default's name"
        );
        let decode = |spaces: &[(&str, u32)]| Registry::decode(&mut Reader::new(&wire(spaces)));
        assert!(
            decode(&[("ledger", 2), ("payments", 1)]).is_ok(),
            "in order"
        );
        for (bad, why) in [
            (&[("payments", 1), ("ledger", 2)][..], "out of order"),
            (&[("ledger", 1), ("ledger", 2)][..], "a name twice"),
            (&[("ledger", 1), ("payments", 1)][..], "an id twice"),
            (&[("default", 1)][..], "the default's name"),
            (&[("ledger", 0)][..], "the default's id"),
            (&[("Ledger", 1)][..], "a bad name"),
        ] {
            assert_eq!(decode(bad), Err(DecodeError::Invalid), "{why}");
        }
    }

    #[test]
    fn next_space_ids_follow_the_default() {
        assert_eq!(next_space(None), Ok(SpaceId::new(1)), "first");
        let stored = 5_u32.to_le_bytes();
        assert_eq!(next_space(Some(&stored)), Ok(SpaceId::new(5)), "stored");
        assert_eq!(next_space(Some(&[1])), Err(DecodeError::Invalid), "short");
    }

    #[test]
    fn misfiled_or_damaged_records_are_rejected() {
        let mut misfiled = KvState::default();
        let first = encoded(&placed(&Shard::first()));
        record(&mut misfiled, 1, shard_key(ShardId::new(7)), first);
        assert_eq!(
            Registry::read(&misfiled),
            Err(Unread::Record(DecodeError::Invalid)),
            "misfiled"
        );
        let mut damaged = KvState::default();
        record(&mut damaged, 1, shard_key(ShardId::FIRST), vec![1]);
        assert_eq!(
            Registry::read(&damaged),
            Err(Unread::Record(DecodeError::Truncated)),
            "damaged"
        );
        let mut short = KvState::default();
        record(&mut short, 1, NEXT.to_vec(), vec![1, 2]);
        assert_eq!(
            Registry::read(&short),
            Err(Unread::Record(DecodeError::Invalid)),
            "a short next"
        );
    }

    #[test]
    fn a_registry_restored_goes_on_from_the_latest_course_of_its_shards() {
        let first = Course::first(Release::OURS);
        let raised = Heading::new(first).then(Step::Raise).unwrap();
        let held = raised.then(Step::Lower).unwrap();
        let mut state = KvState::default();
        record(
            &mut state,
            1,
            COURSE.to_vec(),
            crate::nodes::levels::record(held),
        );
        let registry = Registry::read(&state).unwrap();
        let heading = |course| {
            let planted = [placed(&Shard::first()).on(course)];
            let batch = registry.reconcile(&planted, &BTreeMap::new()).unwrap();
            let mut state = state.clone();
            let _applied = state.apply(Version::new(2), Command::Kv(batch));
            Registry::read(&state).unwrap().heading().unwrap()
        };
        let later = held.course().then(Step::Raise).unwrap();
        assert_eq!(heading(later), Heading::new(later));
        assert_eq!(heading(held.course()), held, "nor does it go on by itself");
        assert_eq!(heading(raised.course()), held);
    }

    #[test]
    fn every_node_and_shard_of_crash_fault_tolerant_spaces_has_to_be_ready() {
        let first = Course::first(Release::OURS);
        let next = Release::of(first.level().next());
        let known = |node| Known::new(NodeId::new(node), next, std::time::UNIX_EPOCH);
        let mut state = KvState::default();
        record(
            &mut state,
            1,
            COURSE.to_vec(),
            crate::nodes::levels::record(Heading::new(first)),
        );
        let on_one = encoded(&placed(&Shard::first()).on(first));
        record(&mut state, 2, shard_key(ShardId::FIRST), on_one);
        record(&mut state, 3, known(2).key(), known(2).value());
        let ready = |kv: &KvState, course| {
            let registry = Registry::read(kv).unwrap();
            registry.ready(&BTreeSet::from([NodeId::new(2)]), course)
        };
        let silent = Lacking::Nodes([NodeId::new(1)].into());
        assert_eq!(ready(&state, first), Err(silent), "it holds a replica");
        record(&mut state, 4, known(1).key(), known(1).value());
        assert!(ready(&state, first).is_ok());
        let meta = Lacking::Shards([ShardId::META].into());
        assert_eq!(ready(&state, first.then(Step::Raise).unwrap()), Err(meta));
    }
}
