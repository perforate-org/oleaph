//! What the directory of spaces asks of a shard that many share: to open
//! one there, to give it to another shard or to expect it from one, or to
//! erase it.
//!
//! The directory numbers the errands of each shard from zero, and the shard
//! runs them in that order, each once: all it keeps of them is how many it
//! ran.

use std::io::{self, Write};
use std::ops::{Bound, ControlFlow};

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_shard::ShardId;
use oleaph_storage::{Command, FieldedState, WriteBatch};

use super::tenant::{ERRANDS_RAN, Tenant};
use super::{Bygone, Disallowed, Leaving, Move, Proofs, Residence, Roll, Tenancy, residence};
use crate::rejection::{Faulty as _, Undone};

/// What the directory's keys of errands start with.
const ERRANDS: &[u8] = b"tenants/errand/";

const OPEN: u8 = 1;
const ERASE: u8 = 2;
const GIVE: u8 = 3;
const EXPECT: u8 = 4;
const RECALL: u8 = 5;

/// The most keys a step of an errand erases: more would keep the shard from
/// the writes of its other tenants for too long.
const MOST_ERASED: usize = 1024;

/// What the directory asks of a shard that many spaces share.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Errand {
    /// To hold this tenant, which no shard did before, from now on. It goes by
    /// this name, which requests to its apps are signed for.
    Open(Tenant, Tenancy, Box<str>),
    /// To drop all it holds of this tenant.
    Erase(Tenant),
    /// To give this tenant to the other shard of the move: to let no one
    /// write to it any more, and keep it as it is. One that it gives by that
    /// move already goes to this shard, in place of another.
    Give(Tenant, Move),
    /// To hold this tenant once all of it came from the other shard of the
    /// move, unless that move brought it already. What the shard has of it by
    /// another move is older, and goes first.
    Expect(Tenant, Move),
    /// The same, but that what it holds is to be what a shard held of it at a
    /// moment gone by, not what the other shard of the move does, which has it
    /// until then.
    Recall(Tenant, Move, Bygone),
}

impl Errand {
    /// The key a shard holds how many errands it ran under.
    pub const COUNT: &[u8] = ERRANDS_RAN;

    /// The space it is about.
    #[must_use]
    pub const fn tenant(&self) -> Tenant {
        match self {
            Self::Open(tenant, ..)
            | Self::Erase(tenant)
            | Self::Give(tenant, _)
            | Self::Expect(tenant, _)
            | Self::Recall(tenant, ..) => *tenant,
        }
    }

    /// How many errands the shard whose state is `kv` ran.
    ///
    /// # Errors
    ///
    /// When `kv` cannot be read, or holds something else in its place.
    pub fn ran(kv: &FieldedState) -> Result<u64, Undone<Disallowed>> {
        let count = kv.get(ERRANDS_RAN).faulty()?;
        Self::ran_by(count.as_deref())
            .ok_or_else(|| Disallowed::new("the count of errands is garbled").into())
    }

    /// How many errands a shard ran that holds `count` under
    /// [`Errand::COUNT`]; `None` when that is no count.
    #[must_use]
    pub fn ran_by(count: Option<&[u8]>) -> Option<u64> {
        count.map_or(Some(0), counted)
    }

    /// How many errands `proofs` show that `shard` ran at least; `None`
    /// when they show it ran none.
    #[must_use]
    pub fn shown_run(proofs: &Proofs<'_>, shard: ShardId) -> Option<u64> {
        counted(&proofs.value(shard, ERRANDS_RAN)?)
    }

    /// Whether `proofs` show that `shard` runs: a state of its own that its
    /// committee certified, whatever errands it ran by then.
    #[must_use]
    pub fn shows_running(proofs: &Proofs<'_>, shard: ShardId) -> bool {
        proofs.held(shard, ERRANDS_RAN).is_some()
    }

    /// The key the directory holds the errand of `shard` at `place` under,
    /// counted from zero.
    #[must_use]
    pub fn key(shard: ShardId, place: u64) -> Vec<u8> {
        let (shard, place) = (shard.get().to_be_bytes(), place.to_be_bytes());
        [ERRANDS, &shard, &place].concat()
    }

    /// The next step on `kv` of this errand, the shard's next.
    ///
    /// One step opens a space, gives it away, or expects it: how far it
    /// came by then holds up no other errand. Erasing one, or what is there of
    /// one to expect, takes as many as its keys need: the first drops its
    /// record, so that no one writes to it any more, and the last counts the
    /// errand as run. An errand that finds
    /// its work done is only counted, so that those after it go on.
    ///
    /// # Errors
    ///
    /// When the shard ran as many errands as it counts, or `kv` cannot be
    /// read.
    pub(super) fn step(&self, kv: &FieldedState) -> Result<Command, Undone<Disallowed>> {
        let done = Self::ran(kv)?
            .checked_add(1)
            .ok_or_else(|| Disallowed::new("the shard runs no more errands"))?;
        let ran = |batch: WriteBatch| batch.put(ERRANDS_RAN, done.to_le_bytes());
        let batch = match self {
            Self::Open(tenant, tenancy, name) => ran(opened(kv, *tenant, (tenancy, name))?),
            Self::Give(tenant, to) => ran(given(kv, *tenant, *to)?),
            Self::Expect(tenant, by) => match expected(kv, (*tenant, *by), None)? {
                ControlFlow::Continue(some) => some,
                ControlFlow::Break(all) => ran(all),
            },
            Self::Recall(tenant, by, bygone) => match expected(kv, (*tenant, *by), Some(bygone))? {
                ControlFlow::Continue(some) => some,
                ControlFlow::Break(all) => ran(all),
            },
            Self::Erase(tenant) => match erased(kv, *tenant)? {
                ControlFlow::Continue(some) => some,
                ControlFlow::Break(all) => ran(all),
            },
        };
        Ok(Command::Kv(batch))
    }

    /// Writes a tag, 1 open, 2 erase, 3 give, 4 expect or 5 recall, the
    /// tenant's number, `u64`, and of one to open its tenancy and its name, of
    /// one that moves the move, and of one to recall after that where from.
    ///
    /// # Errors
    ///
    /// When `out` fails, or as [`Tenancy::encode`].
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        match self {
            Self::Open(tenant, tenancy, name) => {
                out.write_all(&[OPEN])?;
                out.write_all(&tenant.get().to_le_bytes())?;
                tenancy.encode(out)?;
                put_bytes(out, name.as_bytes())
            }
            Self::Erase(tenant) => {
                out.write_all(&[ERASE])?;
                out.write_all(&tenant.get().to_le_bytes())
            }
            Self::Give(tenant, to) => {
                out.write_all(&[GIVE])?;
                out.write_all(&tenant.get().to_le_bytes())?;
                to.encode(out)
            }
            Self::Expect(tenant, by) => {
                out.write_all(&[EXPECT])?;
                out.write_all(&tenant.get().to_le_bytes())?;
                by.encode(out)
            }
            Self::Recall(tenant, by, bygone) => {
                out.write_all(&[RECALL])?;
                out.write_all(&tenant.get().to_le_bytes())?;
                by.encode(out)?;
                bygone.encode(out)
            }
        }
    }

    /// Reads what [`Errand::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When the bytes end early, or are no errand.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let tag = reader.read::<u8>()?;
        let tenant = Tenant::new(reader.read::<u64>()?);
        match tag {
            OPEN => {
                let tenancy = Tenancy::decode(reader)?;
                let name = str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
                Ok(Self::Open(tenant, tenancy, name.into()))
            }
            ERASE => Ok(Self::Erase(tenant)),
            GIVE => Move::decode(reader).map(|to| Self::Give(tenant, to)),
            EXPECT => Move::decode(reader).map(|by| Self::Expect(tenant, by)),
            RECALL => {
                let by = Move::decode(reader)?;
                Bygone::decode(reader).map(|bygone| Self::Recall(tenant, by, bygone))
            }
            _ => Err(DecodeError::Invalid),
        }
    }
}

/// The count of errands a shard holds as `bytes`.
fn counted(bytes: &[u8]) -> Option<u64> {
    <[u8; 8]>::try_from(bytes).ok().map(u64::from_le_bytes)
}

/// What opens `tenant`, which goes by `name`, on `kv`; nothing if it is there.
fn opened(
    kv: &FieldedState,
    tenant: Tenant,
    (tenancy, name): (&Tenancy, &str),
) -> Result<WriteBatch, Undone<Disallowed>> {
    if kv.get(&tenant.record()).faulty()?.is_some() {
        return Ok(WriteBatch::new());
    }
    let batch = Residence::opened(tenancy.clone()).put(tenant, WriteBatch::new())?;
    Ok(batch
        .put(tenant.fence(), Vec::new())
        .put(tenant.name(), name))
}

/// What has `tenant` begin to leave `kv` by the move `to`, or go on to leave
/// it for another shard than it did by that move; nothing if it is not there,
/// or leaves by another.
fn given(kv: &FieldedState, tenant: Tenant, to: Move) -> Result<WriteBatch, Undone<Disallowed>> {
    let batch = WriteBatch::new();
    match Residence::of(kv, tenant)? {
        Some(Residence::Here { tenancy, .. }) => {
            let batch = Roll::LEAVING.with(kv, tenant, batch)?;
            Residence::Leaving(Leaving::new(to), tenancy).put(tenant, batch)
        }
        Some(Residence::Leaving(leaving, tenancy)) if leaving.to().number() == to.number() => {
            Residence::Leaving(leaving.on_to(to), tenancy).put(tenant, batch)
        }
        Some(Residence::Given(by, tenancy)) if by.number() == to.number() => {
            Residence::Given(to, tenancy).put(tenant, batch)
        }
        _ => Ok(batch),
    }
}

/// What a step of an errand does that may take several: the last, or one that
/// others go on from.
type Step = ControlFlow<WriteBatch, WriteBatch>;

/// What has `kv` expect `tenant` by the move `by`, as it was if it is brought
/// back, once all it holds of it is erased; nothing if it does, or that move
/// brought it.
fn expected(
    kv: &FieldedState,
    (tenant, by): (Tenant, Move),
    bygone: Option<&Bygone>,
) -> Result<Step, Undone<Disallowed>> {
    let is_known = match Residence::of(kv, tenant)? {
        Some(Residence::Here { since, .. }) => since == by.number(),
        Some(Residence::Awaited(awaited)) => {
            if let Some(same) = bygone.and_then(|bygone| awaited.given_by(by, bygone)) {
                let put = Residence::Awaited(same).put(tenant, WriteBatch::new())?;
                return Ok(ControlFlow::Break(put));
            }
            awaited.by() == by
        }
        Some(Residence::Leaving(..) | Residence::Given(..)) | None => false,
    };
    if is_known {
        return Ok(ControlFlow::Break(WriteBatch::new()));
    }
    Ok(match erased(kv, tenant)? {
        ControlFlow::Break(all) => {
            ControlFlow::Break(residence::expect(kv, (tenant, by, bygone), all)?)
        }
        some @ ControlFlow::Continue(_) => some,
    })
}

/// What erases the first of what `kv` holds of `tenant`: its record comes
/// first.
fn erased(kv: &FieldedState, tenant: Tenant) -> Result<Step, Undone<Disallowed>> {
    let (record, end) = (tenant.record(), tenant.end());
    let mut batch = WriteBatch::new();
    for entry in kv
        .range(Bound::Included(&record), end.bound())
        .take(MOST_ERASED)
    {
        let (key, _value) = entry.faulty()?;
        batch = batch.delete(key);
    }
    let is_last = batch.ops().len() < MOST_ERASED;
    for roll in [Roll::ENDED, Roll::LEAVING, Roll::AWAITED] {
        batch = roll.without(kv, tenant, batch)?;
    }
    Ok(if is_last {
        ControlFlow::Break(batch)
    } else {
        ControlFlow::Continue(batch)
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use oleaph_codec::Reader;
    use oleaph_crypto::Principal;
    use oleaph_crypto::merkle::Digest;
    use oleaph_shard::ShardId;
    use oleaph_storage::{Command, Deadline, FieldedState, Version, WriteBatch};
    use proptest::prelude::*;

    use super::{
        Bygone, ERRANDS_RAN, Errand, Leaving, MOST_ERASED, Move, Residence, Roll, Tenancy, Tenant,
    };
    use crate::rejection::Undone;

    const SHOP: Tenant = Tenant::new(7);
    const GAME: Tenant = Tenant::new(8);

    fn tenancy(name: &str) -> Tenancy {
        Tenancy::new([Principal::from_bytes(name.as_bytes()).unwrap()])
    }

    fn apply(kv: &mut FieldedState, command: Command) {
        let version = Version::new(kv.version().get().strict_add(1));
        let _outcome = kv.apply(version, command).unwrap();
    }

    /// Runs `errand`, the shard's errand `place`, to its end, and returns
    /// in how many steps.
    fn run(kv: &mut FieldedState, place: u64, errand: &Errand) -> usize {
        let steps = std::iter::from_fn(|| {
            (Errand::ran(kv).unwrap() == place).then(|| {
                let step = errand.step(kv).unwrap();
                apply(kv, step);
            })
        });
        steps.count()
    }

    /// A shard that ran two errands, which opened `SHOP` and `GAME`.
    fn shard() -> FieldedState {
        let mut kv = FieldedState::default();
        for (place, (tenant, name)) in (0..).zip([(SHOP, "ann"), (GAME, "bob")]) {
            let steps = run(
                &mut kv,
                place,
                &Errand::Open(tenant, tenancy(name), "shop".into()),
            );
            assert_eq!(steps, 1, "opened at once");
        }
        kv
    }

    /// The keys `kv` holds.
    fn keys(kv: &FieldedState) -> Vec<Vec<u8>> {
        kv.iter()
            .map(|entry| entry.unwrap().0.into_owned())
            .collect()
    }

    fn refusal(kv: &FieldedState, errand: &Errand) -> String {
        match errand.step(kv) {
            Err(Undone::Refused(why)) => why.to_string(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn an_opened_space_has_its_record_and_its_fence() {
        let kv = shard();
        assert_eq!(Residence::tenancy(&kv, SHOP).unwrap(), Some(tenancy("ann")));
        let held = [
            ERRANDS_RAN.to_vec(),
            SHOP.record(),
            SHOP.name(),
            SHOP.fence(),
            GAME.record(),
            GAME.name(),
            GAME.fence(),
        ];
        assert_eq!(keys(&kv), held);
        assert_eq!(kv.get(&SHOP.name()).unwrap().unwrap(), b"shop".as_slice());
    }

    #[test]
    fn a_space_is_erased_a_batch_at_a_time_and_its_neighbour_is_left() {
        let mut kv = shard();
        let own = (0..MOST_ERASED).map(|n| SHOP.key(&n.to_be_bytes()));
        let batch = own
            .chain([GAME.key(b"a")])
            .fold(WriteBatch::new(), |batch, key| batch.put(key, "v"));
        apply(&mut kv, Command::Kv(batch));

        let first = Errand::Erase(SHOP).step(&kv).unwrap();
        apply(&mut kv, first);
        assert_eq!(
            Residence::tenancy(&kv, SHOP).unwrap(),
            None,
            "none may write"
        );
        assert_eq!(Errand::ran(&kv).unwrap(), 2, "not done");

        assert_eq!(run(&mut kv, 2, &Errand::Erase(SHOP)), 1, "the rest");
        let left = [
            ERRANDS_RAN.to_vec(),
            GAME.record(),
            GAME.name(),
            GAME.key(b"a"),
            GAME.fence(),
        ];
        assert_eq!(keys(&kv), left);
    }

    #[test]
    fn an_errand_already_done_is_only_counted() {
        let mut kv = shard();
        let again = Errand::Open(SHOP, tenancy("eve"), "other".into());
        assert_eq!(run(&mut kv, 2, &again), 1);
        assert_eq!(Residence::tenancy(&kv, SHOP).unwrap(), Some(tenancy("ann")));
        assert_eq!(run(&mut kv, 3, &Errand::Erase(Tenant::new(9))), 1);
        assert_eq!(keys(&kv), keys(&shard()));
    }

    #[test]
    fn only_what_is_there_is_given_and_what_is_not_expected() {
        let by = Move::new(3, ShardId::new(5));
        let mut kv = shard();
        // What a move brought is not expected by it again.
        assert_eq!(
            run(&mut kv, 2, &Errand::Expect(SHOP, Move::new(0, by.other()))),
            1
        );
        assert_eq!(Residence::tenancy(&kv, SHOP).unwrap(), Some(tenancy("ann")));
        assert_eq!(run(&mut kv, 3, &Errand::Give(SHOP, by)), 1);
        let leaving = Residence::Leaving(Leaving::new(by), tenancy("ann"));
        assert_eq!(Residence::of(&kv, SHOP).unwrap(), Some(leaving.clone()));
        let kept = Residence::tenancy(&kv, SHOP).unwrap();
        assert_eq!(kept, Some(tenancy("ann")), "written to as before");

        let again = Move::new(4, ShardId::new(6));
        assert_eq!(run(&mut kv, 4, &Errand::Give(SHOP, again)), 1);
        assert_eq!(Residence::of(&kv, SHOP).unwrap(), Some(leaving), "once");
        let away = Tenant::new(9);
        assert_eq!(run(&mut kv, 5, &Errand::Give(away, by)), 1);
        assert_eq!(Residence::of(&kv, away).unwrap(), None);
        assert_eq!(run(&mut kv, 6, &Errand::Expect(away, by)), 1);
        let Some(Residence::Awaited(awaited)) = Residence::of(&kv, away).unwrap() else {
            panic!("not expected");
        };
        assert_eq!(awaited.by(), by);
    }

    #[test]
    fn what_a_shard_has_by_another_move_goes_before_it_expects_a_space() {
        let mut kv = shard();
        let own = (0..MOST_ERASED).map(|n| SHOP.key(&n.to_be_bytes()));
        let batch = own.fold(WriteBatch::new(), |batch, key| batch.put(key, "old"));
        apply(&mut kv, Command::Kv(batch));
        assert_eq!(
            run(
                &mut kv,
                2,
                &Errand::Give(SHOP, Move::new(3, ShardId::new(5)))
            ),
            1
        );
        assert_eq!(Roll::LEAVING.of(&kv).unwrap(), [SHOP].into());

        for (place, steps, giver) in [(3, 2, 5), (4, 1, 6), (5, 1, 6)] {
            let by = Move::new(4, ShardId::new(giver));
            assert_eq!(
                run(&mut kv, place, &Errand::Expect(SHOP, by)),
                steps,
                "{place}"
            );
            let Some(Residence::Awaited(awaited)) = Residence::of(&kv, SHOP).unwrap() else {
                panic!("not expected");
            };
            assert_eq!(awaited.by(), by);
            assert_eq!(Roll::LEAVING.of(&kv).unwrap(), [].into());
            assert_eq!(Roll::AWAITED.of(&kv).unwrap(), [SHOP].into());
            let left = [ERRANDS_RAN.to_vec(), Roll::AWAITED.key().to_vec()]
                .into_iter()
                .chain([SHOP.record(), GAME.record(), GAME.name(), GAME.fence()]);
            assert_eq!(BTreeSet::from_iter(keys(&kv)), left.collect());
        }
        assert_eq!(run(&mut kv, 6, &Errand::Erase(SHOP)), 1);
        assert_eq!(Roll::AWAITED.of(&kv).unwrap(), [].into(), "not awaited");
    }

    #[test]
    fn a_space_given_away_goes_to_another_shard_by_the_same_move() {
        let [first, second] = [5, 6].map(|other| Move::new(3, ShardId::new(other)));
        let mut kv = shard();
        assert_eq!(run(&mut kv, 2, &Errand::Give(SHOP, first)), 1);
        assert_eq!(run(&mut kv, 3, &Errand::Give(SHOP, second)), 1);
        let leaving = Residence::Leaving(Leaving::new(second), tenancy("ann"));
        assert_eq!(Residence::of(&kv, SHOP).unwrap(), Some(leaving));

        let given = Residence::Given(second, tenancy("ann"));
        let batch = given.put(SHOP, WriteBatch::new()).unwrap();
        apply(&mut kv, Command::Kv(batch));
        assert_eq!(
            run(&mut kv, 4, &Errand::Give(SHOP, Move::new(4, first.other()))),
            1
        );
        assert_eq!(Residence::of(&kv, SHOP).unwrap(), Some(given), "by another");
        assert_eq!(run(&mut kv, 5, &Errand::Give(SHOP, first)), 1);
        let anew = Residence::Given(first, tenancy("ann"));
        assert_eq!(Residence::of(&kv, SHOP).unwrap(), Some(anew));
    }

    #[test]
    fn a_garbled_count_or_the_last_one_runs_nothing() {
        for (count, why) in [
            (vec![1], "garbled"),
            (u64::MAX.to_le_bytes().to_vec(), "no more errands"),
        ] {
            let mut kv = FieldedState::default();
            apply(
                &mut kv,
                Command::Kv(WriteBatch::new().put(ERRANDS_RAN, count)),
            );
            let refused = refusal(&kv, &Errand::Erase(SHOP));
            assert!(refused.contains(why), "{refused}");
        }
    }

    #[test]
    fn what_is_no_errand_does_not_decode() {
        let mut bytes = Vec::new();
        Errand::Erase(SHOP).encode(&mut bytes).unwrap();
        for tag in [0, 5] {
            bytes[0] = tag;
            assert!(Errand::decode(&mut Reader::new(&bytes)).is_err(), "{tag}");
        }
    }

    proptest! {
        #[test]
        fn an_errand_round_trips(number: u64, by: (u64, u64), names in prop::collection::vec("[a-z]{1,8}", 0..4)) {
            let writers = names.iter().map(|name| Principal::from_bytes(name.as_bytes()).unwrap());
            let tenant = Tenant::new(number);
            let by = Move::new(by.0, ShardId::new(by.1));
            let vouchers = [Digest::new([1; 32])].into();
            let bygone = Bygone::new(by.other(), Deadline::from_nanos(number), vouchers);
            let errands = [
                Errand::Open(tenant, Tenancy::new(writers), "shop".into()),
                Errand::Erase(tenant),
                Errand::Give(tenant, by),
                Errand::Expect(tenant, by),
                Errand::Recall(tenant, by, bygone),
            ];
            for errand in errands {
                let mut bytes = Vec::new();
                errand.encode(&mut bytes).unwrap();
                let mut reader = Reader::new(&bytes);
                prop_assert_eq!(Errand::decode(&mut reader).unwrap(), errand);
                prop_assert!(reader.finish().is_ok());
            }
        }
    }
}
