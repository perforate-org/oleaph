//! The directory of the namespaces that share shards: which shard holds
//! which, and the errands it asks of each.
//!
//! It is a shard of its own, apart from the registry, which would otherwise
//! take a mutation for every namespace. Anyone opens a namespace there,
//! under a name none goes by, and it is theirs to erase. The directory
//! gives it a number none had before and places it where the fewest are.
//! It tells the shard by an [`Errand`], which it keeps under a key of its
//! own, so that a proof of that key alone shows the shard what to do.
//!
//! ```text
//! tenants/opened                   how many it ever opened, u64: the
//!                                  number of the last
//! tenants/entry/<number>           a namespace's name, owner, shard and
//!                                  stage
//! tenants/name/<name>              the number of the one that goes by it
//! tenants/shared/<shard>           a shard that takes some: how many
//!                                  errands it was asked, and how many
//!                                  namespaces it was given
//! tenants/errand/<shard><place>    an errand of a shard, in its order
//! ```
//!
//! Numbers, shards and places in keys are big-endian, so that they sort in
//! order. `specs/tenants` models it: moves, and freeing the name of a
//! namespace once it is gone, are not here yet.

use std::collections::BTreeSet;
use std::io::{self, Write};
use std::ops::Bound;

use oleaph_bft::{Disallowed, Errand, Fault, Rules, Tenancy, Undone};
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::Principal;
use oleaph_shard::ShardId;
use oleaph_storage::tenant::Tenant;
use oleaph_storage::{Command, FieldedState, PagedError, WriteBatch};

use super::whole;
use crate::NamespaceName;

const OPENED: &[u8] = b"tenants/opened";
const ENTRIES: &[u8] = b"tenants/entry/";
const NAMES: &[u8] = b"tenants/name/";
const SHARED: &[u8] = b"tenants/shared/";
const ERRANDS: &[u8] = b"tenants/errand/";

const SHARE: u8 = 1;
const OPEN: u8 = 2;
const ERASE: u8 = 3;

/// The key of `number` under `prefix`.
fn numbered(prefix: &[u8], number: u64) -> Vec<u8> {
    [prefix, &number.to_be_bytes()].concat()
}

/// What its sender asks of the directory.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Ask {
    /// To place namespaces on this shard from now on: a steward's to ask.
    Share(ShardId),
    /// To open a namespace by this name, which is then the sender's.
    Open(NamespaceName),
    /// To erase this namespace, for good: its owner's to ask.
    Erase(Tenant),
}

impl Ask {
    /// The command that asks it: a tag, 1 share, 2 open or 3 erase, then
    /// the shard's id, `u64`, the name with its length, or the number,
    /// `u64`.
    ///
    /// # Errors
    ///
    /// When the name is longer than a `u32` counts, as none is.
    pub fn to_bytes(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        match self {
            Self::Share(shard) => {
                out.push(SHARE);
                out.extend_from_slice(&shard.get().to_le_bytes());
            }
            Self::Open(name) => {
                out.push(OPEN);
                put_bytes(&mut out, name.as_str().as_bytes())?;
            }
            Self::Erase(tenant) => {
                out.push(ERASE);
                out.extend_from_slice(&tenant.get().to_le_bytes());
            }
        }
        Ok(out)
    }

    /// Reads what [`Ask::to_bytes`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            SHARE => Ok(Self::Share(ShardId::new(reader.read()?))),
            OPEN => NamespaceName::from_bytes(reader.bytes()?).map(Self::Open),
            ERASE => Ok(Self::Erase(Tenant::new(reader.read()?))),
            tag => Err(DecodeError::Tag(tag)),
        }
    }
}

/// How far a namespace that shares a shard is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Phase {
    /// Its shard holds it, or is to open it.
    Open,
    /// Its shard is to erase it.
    Erasing,
}

/// A namespace that shares a shard, as the directory records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    name: NamespaceName,
    owner: Principal,
    shard: ShardId,
    phase: Phase,
}

impl Listed {
    /// The name it goes by.
    #[must_use]
    pub const fn name(&self) -> &NamespaceName {
        &self.name
    }

    /// Whose it is.
    #[must_use]
    pub const fn owner(&self) -> Principal {
        self.owner
    }

    /// The shard that holds it.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.shard
    }

    /// How far it is.
    #[must_use]
    pub const fn phase(&self) -> Phase {
        self.phase
    }

    /// The name and the owner with their lengths, the shard, `u64`, and the
    /// phase: 0 open, 1 erasing.
    fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_bytes(out, self.name.as_str().as_bytes())?;
        put_bytes(out, self.owner.as_bytes())?;
        out.write_all(&self.shard.get().to_le_bytes())?;
        out.write_all(&[match self.phase {
            Phase::Open => 0,
            Phase::Erasing => 1,
        }])
    }

    /// Reads what [`Listed::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            name: NamespaceName::from_bytes(reader.bytes()?)?,
            owner: Principal::from_bytes(reader.bytes()?).ok_or(DecodeError::Invalid)?,
            shard: ShardId::new(reader.read()?),
            phase: match reader.read::<u8>()? {
                0 => Phase::Open,
                1 => Phase::Erasing,
                tag => return Err(DecodeError::Tag(tag)),
            },
        })
    }
}

/// A shard that takes namespaces: how many errands it was asked, and how
/// many namespaces it was given.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Load {
    asked: u64,
    given: u64,
}

impl Load {
    fn to_bytes(self) -> Vec<u8> {
        [self.asked.to_le_bytes(), self.given.to_le_bytes()].concat()
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            asked: reader.read()?,
            given: reader.read()?,
        })
    }

    /// What asks the errand after those `shard` was asked.
    fn ask(self, shard: ShardId, errand: &Errand) -> Result<WriteBatch, Unlistable> {
        let given = if matches!(errand, Errand::Open(..)) {
            next(self.given)?
        } else {
            self.given
        };
        let after = Self {
            asked: next(self.asked)?,
            given,
        };
        let mut bytes = Vec::new();
        errand
            .encode(&mut bytes)
            .map_err(|_| Unlistable::Exhausted)?;
        Ok(WriteBatch::new()
            .put(numbered(SHARED, shard.get()), after.to_bytes())
            .put(Tenants::errand_key(shard, self.asked), bytes))
    }
}

/// The number after `count`.
fn next(count: u64) -> Result<u64, Unlistable> {
    count.checked_add(1).ok_or(Unlistable::Exhausted)
}

/// Why the directory does not do what it is asked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unlistable {
    /// The command asks nothing.
    #[error("not an ask of the directory: {0}")]
    Garbled(DecodeError),
    /// What the directory records could not be read: this replica failed.
    #[error(transparent)]
    Fault(#[from] Fault),
    /// What the directory holds does not read.
    #[error("the directory does not read: {0}")]
    Unreadable(DecodeError),
    /// A shard shared at the word of someone who is no steward.
    #[error("{0} is no steward of the directory")]
    Unentrusted(Principal),
    /// A shard shared before.
    #[error("{0} is shared already")]
    Shared(ShardId),
    /// A namespace opened while no shard takes any.
    #[error("no shard takes namespaces")]
    Homeless,
    /// A name a namespace goes by already.
    #[error("the name {0} is taken")]
    Taken(NamespaceName),
    /// A namespace the directory does not list.
    #[error("{0} is not listed")]
    Unlisted(Tenant),
    /// A namespace that is another's.
    #[error("{0} is not the owner")]
    Foreign(Principal),
    /// A namespace erased before.
    #[error("{0} is being erased already")]
    Erasing(Tenant),
    /// More namespaces or errands than it counts.
    #[error("the directory's numbers are exhausted")]
    Exhausted,
}

impl From<PagedError> for Unlistable {
    fn from(error: PagedError) -> Self {
        Self::Fault(error.into())
    }
}

/// The rules of the shard that keeps the directory of the namespaces that
/// share shards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tenants {
    stewards: BTreeSet<Principal>,
}

impl Tenants {
    /// The directory whose `stewards` say which shards take namespaces.
    #[must_use]
    pub fn new(stewards: impl IntoIterator<Item = Principal>) -> Self {
        Self {
            stewards: stewards.into_iter().collect(),
        }
    }

    /// Namespace `tenant`, if `kv` lists it.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of it does not read.
    pub fn listed(kv: &FieldedState, tenant: Tenant) -> Result<Option<Listed>, Unlistable> {
        held(kv, &numbered(ENTRIES, tenant.get()), Listed::decode)
    }

    /// The namespace that goes by `name`, if `kv` lists one.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of it does not read.
    pub fn named(kv: &FieldedState, name: &NamespaceName) -> Result<Option<Tenant>, Unlistable> {
        held(kv, &Self::name_key(name), tenant)
    }

    /// The key of the errand of `shard` at `place`, counted from zero.
    #[must_use]
    pub fn errand_key(shard: ShardId, place: u64) -> Vec<u8> {
        numbered(&numbered(ERRANDS, shard.get()), place)
    }

    /// The errand of `shard` at `place`, if `kv` holds one.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of it does not read.
    pub fn errand(
        kv: &FieldedState,
        shard: ShardId,
        place: u64,
    ) -> Result<Option<Errand>, Unlistable> {
        held(kv, &Self::errand_key(shard, place), Errand::decode)
    }

    fn name_key(name: &NamespaceName) -> Vec<u8> {
        [NAMES, name.as_str().as_bytes()].concat()
    }

    /// How loaded `shard` is, if it takes namespaces.
    fn load(kv: &FieldedState, shard: ShardId) -> Result<Option<Load>, Unlistable> {
        held(kv, &numbered(SHARED, shard.get()), Load::decode)
    }

    /// The shard that was given the fewest namespaces, the first of them.
    fn emptiest(kv: &FieldedState) -> Result<(ShardId, Load), Unlistable> {
        let past = numbered(SHARED, u64::MAX);
        let mut least: Option<(ShardId, Load)> = None;
        for record in kv.range(Bound::Included(SHARED), Bound::Included(&past)) {
            let (key, bytes) = record?;
            let shard = key
                .strip_prefix(SHARED)
                .and_then(|id| <[u8; 8]>::try_from(id).ok())
                .map(|id| ShardId::new(u64::from_be_bytes(id)))
                .ok_or(Unlistable::Unreadable(DecodeError::Invalid))?;
            let load = whole(&bytes, Load::decode).map_err(Unlistable::Unreadable)?;
            if least.is_none_or(|(_, held)| load.given < held.given) {
                least = Some((shard, load));
            }
        }
        least.ok_or(Unlistable::Homeless)
    }

    /// What `ask`, which `sender` signed, changes in `kv`.
    fn answer(
        &self,
        kv: &FieldedState,
        sender: Principal,
        ask: Ask,
    ) -> Result<WriteBatch, Unlistable> {
        match ask {
            Ask::Share(shard) => self.share(kv, sender, shard),
            Ask::Open(name) => Self::open(kv, sender, name),
            Ask::Erase(tenant) => Self::erase(kv, sender, tenant),
        }
    }

    fn share(
        &self,
        kv: &FieldedState,
        sender: Principal,
        shard: ShardId,
    ) -> Result<WriteBatch, Unlistable> {
        if !self.stewards.contains(&sender) {
            return Err(Unlistable::Unentrusted(sender));
        }
        if Self::load(kv, shard)?.is_some() {
            return Err(Unlistable::Shared(shard));
        }
        let load = Load::default().to_bytes();
        Ok(WriteBatch::new().put(numbered(SHARED, shard.get()), load))
    }

    fn open(
        kv: &FieldedState,
        owner: Principal,
        name: NamespaceName,
    ) -> Result<WriteBatch, Unlistable> {
        if Self::named(kv, &name)?.is_some() {
            return Err(Unlistable::Taken(name));
        }
        let (shard, load) = Self::emptiest(kv)?;
        let opened = held(kv, OPENED, tenant)?.map_or(0, Tenant::get);
        let tenant = Tenant::new(next(opened)?);
        let number = tenant.get().to_le_bytes();
        let errand = Errand::Open(tenant, Tenancy::new([owner]));
        let batch = load
            .ask(shard, &errand)?
            .put(OPENED, number)
            .put(Self::name_key(&name), number);
        let phase = Phase::Open;
        let entry = Listed {
            name,
            owner,
            shard,
            phase,
        };
        listing(batch, tenant, &entry)
    }

    fn erase(
        kv: &FieldedState,
        sender: Principal,
        tenant: Tenant,
    ) -> Result<WriteBatch, Unlistable> {
        let entry = Self::listed(kv, tenant)?.ok_or(Unlistable::Unlisted(tenant))?;
        if entry.owner != sender {
            return Err(Unlistable::Foreign(sender));
        }
        if entry.phase == Phase::Erasing {
            return Err(Unlistable::Erasing(tenant));
        }
        let load =
            Self::load(kv, entry.shard)?.ok_or(Unlistable::Unreadable(DecodeError::Invalid))?;
        let batch = load.ask(entry.shard, &Errand::Erase(tenant))?;
        let phase = Phase::Erasing;
        listing(batch, tenant, &Listed { phase, ..entry })
    }
}

/// `batch`, which also records `entry` of `tenant`.
fn listing(batch: WriteBatch, tenant: Tenant, entry: &Listed) -> Result<WriteBatch, Unlistable> {
    let mut bytes = Vec::new();
    entry
        .encode(&mut bytes)
        .map_err(|_| Unlistable::Exhausted)?;
    Ok(batch.put(numbered(ENTRIES, tenant.get()), bytes))
}

/// Reads a namespace's number, `u64`.
fn tenant(reader: &mut Reader<'_>) -> Result<Tenant, DecodeError> {
    reader.read().map(Tenant::new)
}

/// What `kv` holds under `key`, as `decode` reads all of it.
fn held<T>(
    kv: &FieldedState,
    key: &[u8],
    decode: impl FnOnce(&mut Reader<'_>) -> Result<T, DecodeError>,
) -> Result<Option<T>, Unlistable> {
    kv.get(key)?
        .map(|bytes| whole(&bytes, decode))
        .transpose()
        .map_err(Unlistable::Unreadable)
}

impl Rules for Tenants {
    /// What `command`, an [`Ask`] as it encodes, changes.
    fn read(
        &self,
        kv: &FieldedState,
        sender: Principal,
        command: &[u8],
    ) -> Result<Command, Undone<Disallowed>> {
        whole(command, Ask::decode)
            .map_err(Unlistable::Garbled)
            .and_then(|ask| self.answer(kv, sender, ask))
            .map(Command::Kv)
            .map_err(|refusal| {
                if let Unlistable::Fault(fault) = refusal {
                    Undone::Fault(fault)
                } else {
                    Disallowed::new(refusal).into()
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_bft::{Errand, Rules as _, Tenancy, Undone};
    use oleaph_crypto::Principal;
    use oleaph_shard::ShardId;
    use oleaph_storage::tenant::Tenant;
    use oleaph_storage::{FieldedState, Version};

    use super::{Ask, Phase, Tenants};
    use crate::NamespaceName;

    const EAST: ShardId = ShardId::new(3);
    const WEST: ShardId = ShardId::new(5);
    const FIRST: Tenant = Tenant::new(1);
    const SECOND: Tenant = Tenant::new(2);

    fn principal(name: &str) -> Principal {
        Principal::from_bytes(name.as_bytes()).unwrap()
    }

    fn open(name: &str) -> Ask {
        Ask::Open(name.parse().unwrap())
    }

    /// Has the directory `sam` stewards do what `sender` asks, and returns
    /// why it does not; nothing when it does.
    fn ask(kv: &mut FieldedState, sender: &str, ask: &Ask) -> String {
        let bytes = ask.to_bytes().unwrap();
        let rules = Tenants::new([principal("sam")]);
        match rules.read(kv, principal(sender), &bytes) {
            Ok(command) => {
                let version = Version::new(kv.version().get().strict_add(1));
                let _outcome = kv.apply(version, command).unwrap();
                String::new()
            }
            Err(Undone::Refused(why)) => why.to_string(),
            Err(other) => panic!("{other:?}"),
        }
    }

    /// A directory that places namespaces on `EAST` and `WEST`.
    fn directory() -> FieldedState {
        let mut kv = FieldedState::default();
        for shard in [EAST, WEST] {
            assert_eq!(ask(&mut kv, "sam", &Ask::Share(shard)), "");
        }
        kv
    }

    fn refused(kv: &mut FieldedState, sender: &str, asked: &Ask, why: &str) {
        let refusal = ask(kv, sender, asked);
        assert!(refusal.contains(why), "{refusal}");
    }

    #[test]
    fn a_namespace_opens_where_the_fewest_are() {
        let mut kv = directory();
        for (name, owner) in [("shop", "ann"), ("game", "bob"), ("blog", "ann")] {
            assert_eq!(ask(&mut kv, owner, &open(name)), "", "{name}");
        }
        let shop: NamespaceName = "shop".parse().unwrap();
        assert_eq!(Tenants::named(&kv, &shop).unwrap(), Some(FIRST));
        let listed = Tenants::listed(&kv, FIRST).unwrap().unwrap();
        assert_eq!(listed.name(), &shop);
        assert_eq!(listed.owner(), principal("ann"));
        assert_eq!((listed.shard(), listed.phase()), (EAST, Phase::Open));

        let errands = [
            (EAST, 0, FIRST, "ann"),
            (WEST, 0, SECOND, "bob"),
            (EAST, 1, Tenant::new(3), "ann"),
        ];
        for (shard, place, tenant, owner) in errands {
            let wanted = Errand::Open(tenant, Tenancy::new([principal(owner)]));
            let errand = Tenants::errand(&kv, shard, place).unwrap();
            assert_eq!(errand, Some(wanted), "{shard} {place}");
        }
        assert_eq!(Tenants::errand(&kv, WEST, 1).unwrap(), None, "no more");
    }

    #[test]
    fn only_its_owner_erases_a_namespace_and_once() {
        let mut kv = directory();
        assert_eq!(ask(&mut kv, "ann", &open("shop")), "");
        let erase = Ask::Erase(FIRST);
        refused(&mut kv, "bob", &erase, "not the owner");
        assert_eq!(ask(&mut kv, "ann", &erase), "");
        let errand = Tenants::errand(&kv, EAST, 1).unwrap();
        assert_eq!(errand, Some(Errand::Erase(FIRST)), "asked");
        let listed = Tenants::listed(&kv, FIRST).unwrap().unwrap();
        assert_eq!(listed.phase(), Phase::Erasing);
        refused(&mut kv, "ann", &erase, "being erased already");
        refused(&mut kv, "ann", &Ask::Erase(SECOND), "t2 is not listed");
        // Nothing says yet that it is gone.
        refused(&mut kv, "bob", &open("shop"), "is taken");
    }

    #[test]
    fn a_name_is_one_namespaces() {
        let mut kv = directory();
        assert_eq!(ask(&mut kv, "ann", &open("shop")), "");
        refused(&mut kv, "bob", &open("shop"), "the name shop is taken");
        assert_eq!(Tenants::listed(&kv, SECOND).unwrap(), None, "none opened");
    }

    #[test]
    fn a_steward_alone_says_which_shards_are_shared() {
        let mut kv = FieldedState::default();
        refused(&mut kv, "ann", &open("shop"), "no shard takes");
        refused(&mut kv, "ann", &Ask::Share(EAST), "no steward");
        assert_eq!(ask(&mut kv, "sam", &Ask::Share(EAST)), "");
        refused(&mut kv, "sam", &Ask::Share(EAST), "shared already");
    }

    #[test]
    fn what_asks_nothing_is_refused() {
        let rules = Tenants::new([principal("sam")]);
        let mut long = Ask::Erase(FIRST).to_bytes().unwrap();
        long.push(0);
        for bytes in [vec![], vec![9], long] {
            let read = rules.read(&directory(), principal("sam"), &bytes);
            assert!(read.is_err(), "{bytes:?}");
        }
    }
}
