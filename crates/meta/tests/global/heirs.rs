//! A shard goes on in place of one that is gone, and the directory leads the
//! spaces that were there on to it.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_bft::{Heir, reunite};
use oleaph_meta::tenants::founding::{self, Purpose, Stage};
use oleaph_meta::tenants::heirs;
use proptest::prelude::*;

use super::founding::{born, found, founded};
use super::*;

/// The shards in place of `EAST` and `WEST`, once those are gone.
const NEAR: ShardId = ShardId::new(6);
const FAR: ShardId = ShardId::new(7);
/// Every shard that shares spaces at some time.
const ALL: [ShardId; 5] = [EAST, WEST, NORTH, NEAR, FAR];

/// The most spaces that a test of a world opens, one after another.
const MOST: u64 = 5;

/// The terms of a shard that believes the directory and every other.
fn believing() -> Terms {
    let peers = ALL.into_iter().chain([DIRECTORY]);
    peers.fold(Terms::first().with(Setting::Prove), |terms, peer| {
        terms.with(Setting::Peer(peer, SpaceId::DEFAULT, vouchers(peer)))
    })
}

/// A shard that the directory places spaces on.
fn sharer(here: ShardId) -> Side {
    under(
        Side::new(here, &[DIRECTORY], Arc::new(Shared::new(DIRECTORY))),
        believing(),
    )
}

/// The shard `heir`, which goes on from `past` as it is.
fn restored(past: &Side, heir: ShardId) -> Side {
    let parted = reunite([past.ledger.clone()]).unwrap();
    let whole = Shard::whole(SpaceId::DEFAULT, heir);
    let ledger = Ledger::born(parted.renamed(whole, believing()).unwrap()).unwrap();
    Side {
        ledger: ledger.ruled(Arc::new(Shared::new(DIRECTORY))),
        ..past.clone()
    }
}

/// `side` under `terms`.
fn under(mut side: Side, terms: Terms) -> Side {
    side.ledger = side.ledger.on(terms);
    side
}

/// What `side` has of `tenant`.
fn residence(side: &Side, tenant: Tenant) -> Option<Residence> {
    Residence::of(side.ledger.kv(), tenant).unwrap()
}

/// What a proof is of that tells what a new shard has.
#[derive(Debug, Clone, Copy)]
enum Told {
    /// What it has now.
    Now,
    /// What it had at first.
    First,
}

/// A directory and the shards it places spaces on, of which some are gone.
struct World {
    directory: Side,
    /// Those that are there.
    shards: BTreeMap<ShardId, Side>,
    /// The new ones, as they were at first.
    first: BTreeMap<ShardId, Side>,
    /// The second of every clock.
    clock: u64,
    /// What members recorded of every shard, also of those that are gone.
    record: Vec<(ShardId, u64, Side)>,
}

impl World {
    /// One whose directory places spaces on `shards`.
    fn of(shards: &[ShardId]) -> Self {
        let rules = Tenants::new([Principal::of(&steward().verifying_key())]);
        let directory = under(Side::new(DIRECTORY, &[], Arc::new(rules)), believing());
        let mut world = Self {
            directory,
            shards: BTreeMap::new(),
            first: BTreeMap::new(),
            clock: 0,
            record: Vec::new(),
        };
        for shard in shards {
            done(&share(&mut world.directory, *shard));
            let _new = world.shards.insert(*shard, sharer(*shard));
        }
        world
    }

    /// The shard `shard`, which is there.
    fn side(&self, shard: ShardId) -> &Side {
        let mut all = self.shards.iter();
        all.find(|(one, _)| **one == shard).unwrap().1
    }

    fn entry(&self, tenant: Tenant) -> Option<Listed> {
        Tenants::listed(self.directory.ledger.kv(), tenant).unwrap()
    }

    /// Has the directory do as the owner asks, or a steward for them.
    fn asks(&mut self, asked: &Ask) -> Settled {
        let bytes = asked.to_bytes().unwrap();
        let is_stewards = matches!(asked, Ask::Move(..) | Ask::Remove(_) | Ask::Empty(_));
        let signer = if is_stewards { steward() } else { owner() };
        self.directory.settle(&signer, bytes, None)
    }

    /// The next errand of `shard`, if the directory asks one.
    fn errand(&self, shard: ShardId) -> Option<(u64, Errand)> {
        let ran = Errand::ran(self.shards.get(&shard)?.ledger.kv()).unwrap();
        let errand = Tenants::errand(self.directory.ledger.kv(), shard, ran);
        errand.unwrap().map(|errand| (ran, errand))
    }

    /// Has `shard` run its next errand: whether it was asked one.
    fn run(&mut self, shard: ShardId) -> bool {
        let Some((place, _)) = self.errand(shard) else {
            return false;
        };
        run(&self.directory, self.shards.get_mut(&shard).unwrap(), place);
        true
    }

    /// A second later, once what every shard is by now was recorded.
    fn tick(&mut self) {
        let clock = self.clock;
        let now = self.shards.iter();
        self.record
            .extend(now.map(|(shard, side)| (*shard, clock, side.clone())));
        self.clock = clock.checked_add(1).unwrap();
        let time = seconds(self.clock);
        for side in self.shards.values_mut().chain([&mut self.directory]) {
            side.clock = time;
            let _none = side.height(time, &[]);
        }
    }

    /// Brings `shard` more of what `tenant` once held, if it is to come from a
    /// record: whether something came of it.
    fn recall(&mut self, (tenant, awaited): (Tenant, &Awaited), shard: ShardId) -> bool {
        let Some((from, state, window)) = awaited.recalled(tenant) else {
            return false;
        };
        let at = from.at().millis().checked_div(1000).unwrap();
        let mut then = self.record.iter().rev();
        let Some((_, _, then)) = then.find(|(one, clock, _)| *one == from.shard() && *clock < at)
        else {
            return false;
        };
        let then = then.recollected(from.at());
        assert!(state.is_none_or(|state| state == then.root()), "all of one");
        let (command, proofs) = brings(&then, tenant, state.map(|_| window));
        let taker = self.shards.get_mut(&shard).unwrap();
        let came = taker.takes(command, proofs);
        matches!(came, Settled::Applied(_))
    }

    /// Brings `shard` more of `tenant`, or has the giver let that go: whether
    /// something came of it.
    fn bring(&mut self, tenant: Tenant, shard: ShardId) -> bool {
        let Some(Residence::Awaited(awaited)) = self
            .shards
            .get(&shard)
            .and_then(|side| residence(side, tenant))
        else {
            return false;
        };
        if awaited.recalled(tenant).is_some() {
            return self.recall((tenant, &awaited), shard);
        }
        let Some(giver) = self.shards.get(&awaited.by().other()).cloned() else {
            return false;
        };
        let chunk = giver.proof_of(&awaited.chunk(tenant).unwrap());
        let landing = tenant.landing();
        let taker = self.shards.get_mut(&shard).unwrap();
        let landed = taker.settle(&owner(), landing.clone(), Some(chunk));
        if matches!(landed, Settled::Applied(_)) {
            return true;
        }
        let near = taker.proof(&tenant.record());
        let gave = self.shards.get_mut(&awaited.by().other()).unwrap();
        let let_go = gave.settle(&owner(), landing, Some(near));
        matches!(let_go, Settled::Applied(_))
    }

    /// Shows the directory what it waits for of `tenant`: whether it does.
    fn learn(&mut self, tenant: Tenant) -> bool {
        let Some((shard, key)) = self.entry(tenant).and_then(|entry| entry.awaits(tenant)) else {
            return false;
        };
        let Some(proof) = self.shards.get(&shard).map(|side| side.proof(&key)) else {
            return false;
        };
        let learned = ask(&mut self.directory, &Ask::Learn(tenant), Some(proof));
        matches!(learned, Settled::Applied(_))
    }

    /// Has the shard `heir` go on in place of `shard`, which was as `past` then.
    fn replace(&mut self, shard: ShardId, heir: ShardId, past: &Side) -> Settled {
        let mut side = restored(past, heir);
        side.clock = seconds(self.clock);
        done(&stand(
            &mut self.directory,
            heir,
            &standing(heir, 0, &MEMBERS),
        ));
        self.name(shard, heir);
        let proof = side.proof(Errand::COUNT);
        let replaced = ask(&mut self.directory, &Ask::Replace(shard), Some(proof));
        let _gone = self.shards.remove(&shard);
        self.shards.extend([(heir, side.clone())]);
        self.first.extend([(heir, side)]);
        replaced
    }

    /// Has the committee of the directory say that `heir` goes on in place of
    /// `shard`.
    fn name(&mut self, shard: ShardId, heir: ShardId) {
        let named = Setting::Replace(shard, Heir::new(heir, vouchers(heir).domain()));
        let terms = self.directory.ledger.terms().clone().with(named);
        self.directory = under(self.directory.clone(), terms);
    }

    /// The spaces that are to be led on.
    fn behind(&self) -> BTreeMap<Tenant, ShardId> {
        heirs::behind(self.directory.ledger.kv(), 99).unwrap()
    }

    /// Leads `tenant` on, on a proof of what the new shard has of it, as
    /// `told`.
    fn adopt(&mut self, tenant: Tenant, told: Told) -> Settled {
        let heir = self.behind().remove(&tenant).unwrap();
        let sides = match told {
            Told::First => &self.first,
            Told::Now => &self.shards,
        };
        let proof = sides.get(&heir).unwrap().proof(&tenant.record());
        ask(&mut self.directory, &Ask::Adopt(tenant), Some(proof))
    }

    /// Has `shard` erase what it has of `tenant`, if it is not to have any.
    fn clear(&mut self, shard: ShardId, tenant: Tenant) -> Settled {
        let side = self.side(shard);
        let proofs = [Errand::COUNT.to_vec(), tenant.record()].map(|key| side.proof(&key));
        let clear = Ask::Clear(shard, tenant).to_bytes().unwrap();
        self.directory.settle(&owner(), clear, proofs)
    }

    /// Has `shard` erase what it has of `tenant` once it goes on in place of
    /// another, if it is not to have any: whether it is to.
    fn sweep(&mut self, shard: ShardId, tenant: Tenant) -> bool {
        let there = self.shards.get(&shard);
        there.is_some_and(|side| residence(side, tenant).is_some())
            && matches!(self.clear(shard, tenant), Settled::Applied(_))
    }

    /// Does all that is to be done, but what only an owner or a steward asks.
    fn settle(&mut self) {
        for tenant in self.behind().into_keys() {
            while self.behind().contains_key(&tenant) {
                done(&self.adopt(tenant, Told::Now));
            }
        }
        let is_done = (0..200).any(|_| {
            self.tick();
            !self.goes_on()
        });
        assert!(is_done, "something goes on for ever");
    }

    /// Does what is to be done next everywhere: whether there was anything.
    fn goes_on(&mut self) -> bool {
        let ran = ALL.map(|shard| (0..200).take_while(|_| self.run(shard)).count());
        let mut did = ran.iter().any(|ran| *ran > 0);
        for tenant in (1..=MOST).map(Tenant::new) {
            did |= ALL.map(|shard| self.bring(tenant, shard)).contains(&true);
            did |= self.learn(tenant);
            did |= [NEAR, FAR]
                .map(|heir| self.sweep(heir, tenant))
                .contains(&true);
        }
        did
    }

    /// Writes `key` to `tenant` on `shard`: whether that took it.
    fn write(&mut self, (tenant, shard): (Tenant, ShardId), key: &str) -> bool {
        let Some(side) = self.shards.get_mut(&shard) else {
            return false;
        };
        let written = write(side, WriteBatch::new().put(tenant.key(key.as_bytes()), "v"));
        matches!(written, Settled::Applied(_))
    }

    /// How many errands of `shard` the directory keeps.
    fn errands(&self, shard: ShardId) -> usize {
        let first = Errand::key(shard, 0);
        let last = Errand::key(shard, u64::MAX);
        let all = self.directory.ledger.kv().iter().map(Result::unwrap);
        all.filter(|(key, _)| (&*first..=&*last).contains(&&**key))
            .count()
    }
}

/// What the test of a world does next.
#[derive(Debug, Clone, Copy)]
enum Step {
    Open,
    Move(Tenant, ShardId),
    Erase(Tenant),
    Run(ShardId),
    Bring(Tenant),
    Learn(Tenant),
    Write(Tenant, ShardId),
    /// Its owner wants it as it was so many seconds ago.
    Recall(Tenant, u64),
    Keep(Tenant),
    /// Another goes on in place of the shard, from what the archive held of it
    /// so many times ago.
    Replace(ShardId, usize),
    Adopt(Tenant, Told),
    Clear(Tenant),
}

/// The writes that a space is to hold, by their place among all.
type Held = BTreeSet<usize>;

/// A world with what its owners saw of it.
struct Seen {
    world: World,
    /// How many spaces were opened.
    opened: u64,
    /// What the archive holds of `EAST` and `WEST`, as each was after each
    /// step, with how many writes were taken by then.
    past: BTreeMap<ShardId, Vec<(Side, usize)>>,
    /// The writes that were taken, each of which space, and by which shard.
    taken: Vec<(Tenant, ShardId)>,
    /// From which on those that a shard took which is gone are lost.
    late: BTreeMap<ShardId, usize>,
    /// Which shards the directory ever led the owner of a space to.
    led: BTreeSet<(Tenant, ShardId)>,
    /// What each space held at the end of each second.
    held: BTreeMap<Tenant, BTreeMap<u64, Held>>,
    /// The spaces that are to be as they were in this second once this shard
    /// holds them since this move.
    recalls: Vec<(Tenant, ShardId, Move, u64)>,
}

impl Seen {
    fn new() -> Self {
        let world = World::of(&[EAST, WEST, NORTH]);
        Self {
            world,
            opened: 0,
            past: [EAST, WEST].map(|shard| (shard, Vec::new())).into(),
            taken: Vec::new(),
            late: BTreeMap::new(),
            led: BTreeSet::new(),
            held: BTreeMap::new(),
            recalls: Vec::new(),
        }
    }

    /// What can be done next, some of it more likely than the rest.
    fn steps(&self) -> Vec<Step> {
        let world = &self.world;
        let mut steps = Vec::new();
        let listed = Tenants::first(world.directory.ledger.kv(), 9).unwrap();
        if listed.len() < 2 && self.opened < MOST {
            steps.push(Step::Open);
        }
        let there = || world.shards.keys().copied();
        for shard in there().filter(|shard| world.errand(*shard).is_some()) {
            steps.extend([Step::Run(shard); 3]);
        }
        // Not at once: what happened since the moment is what matters.
        for (shard, past) in &self.past {
            if past.len() > 16 && world.shards.contains_key(shard) {
                steps.push(Step::Replace(*shard, past.len() % 13));
            }
        }
        let behind = world.behind();
        for (tenant, entry) in listed {
            let awaits =
                |side: &Side| matches!(residence(side, tenant), Some(Residence::Awaited(_)));
            if world.shards.values().any(awaits) {
                steps.extend([Step::Bring(tenant); 3]);
            }
            let led = self.led.iter().filter(|(led, _)| *led == tenant);
            steps.extend(led.map(|(_, shard)| Step::Write(tenant, *shard)));
            if behind.contains_key(&tenant) {
                steps.extend([Told::First, Told::Now].map(|told| Step::Adopt(tenant, told)));
                continue;
            }
            if entry.awaits(tenant).is_some() {
                steps.extend([Step::Learn(tenant); 3]);
            } else if entry.phase() == Phase::Open {
                steps.extend(there().map(|to| Step::Move(tenant, to)));
                let ago = [1, 4, 9].map(|ago| ago.min(world.clock));
                steps.extend(ago.map(|ago| Step::Recall(tenant, ago)));
            }
            if matches!(entry.phase(), Phase::Recalling(_)) {
                steps.push(Step::Keep(tenant));
            }
            steps.push(Step::Erase(tenant));
        }
        steps.extend((1..=MOST).map(|number| Step::Clear(Tenant::new(number))));
        steps
    }

    /// Takes `step`, if it is one to take.
    fn take(&mut self, step: Step) {
        let world = &mut self.world;
        match step {
            Step::Open => {
                self.opened = self.opened.checked_add(1).unwrap();
                let name = format!("s{}", self.opened);
                done(&world.asks(&Ask::Open(name.parse().unwrap())));
            }
            Step::Move(tenant, to) => drop(world.asks(&Ask::Move(tenant, to))),
            Step::Erase(tenant) => drop(world.asks(&Ask::Erase(tenant))),
            Step::Run(shard) => drop(world.run(shard)),
            Step::Bring(tenant) => {
                let _came = ALL.map(|shard| world.bring(tenant, shard));
            }
            Step::Learn(tenant) => drop(world.learn(tenant)),
            Step::Write(tenant, shard) => {
                let key = format!("w{}", self.taken.len());
                if self.led.contains(&(tenant, shard)) && world.write((tenant, shard), &key) {
                    let write = self.taken.len();
                    let _new = self.now(tenant).insert(write);
                    self.taken.push((tenant, shard));
                }
            }
            Step::Recall(tenant, ago) => self.recall(tenant, ago),
            Step::Keep(tenant) => drop(world.asks(&Ask::Keep(tenant))),
            Step::Replace(shard, ago) => {
                let (_, past) = self.past.iter().find(|(one, _)| **one == shard).unwrap();
                let (past, writes) = past.iter().rev().nth(ago).unwrap();
                let heir = if shard == EAST { NEAR } else { FAR };
                if world.shards.contains_key(&shard) {
                    done(&world.replace(shard, heir, past));
                    let _new = self.late.insert(shard, *writes);
                }
            }
            Step::Adopt(tenant, told) => {
                if world.behind().contains_key(&tenant) {
                    done(&world.adopt(tenant, told));
                }
            }
            Step::Clear(tenant) => {
                let _swept = [NEAR, FAR].map(|heir| world.sweep(heir, tenant));
            }
        }
        self.look();
        self.archive();
        self.world.tick();
    }

    /// Has the owner of `tenant` ask for it as it was `ago` seconds ago.
    fn recall(&mut self, tenant: Tenant, ago: u64) {
        let then = self.world.clock.checked_sub(ago).unwrap();
        // At the end of the second, which is as the next begins.
        let at = Deadline::from_nanos(seconds(then.checked_add(1).unwrap()).get());
        if !matches!(
            self.world.asks(&Ask::Recall(tenant, at)),
            Settled::Applied(_)
        ) {
            return;
        }
        let (to, errand) = recalled(&self.world.directory, tenant).unwrap();
        let (_, by, _) = errand;
        self.recalls.push((tenant, to, by, then));
    }

    /// What `tenant` is to hold by now.
    fn now(&mut self, tenant: Tenant) -> &mut Held {
        let held = self.held.entry(tenant).or_default();
        let last = held.values().next_back().cloned().unwrap_or_default();
        held.entry(self.world.clock).or_insert(last)
    }

    /// Has each space hold what it did then that came back.
    fn came_back(&mut self) {
        for (tenant, _, by, then) in self.recalls.clone() {
            let is_back = self.world.shards.values().any(|side| {
                let there = residence(side, tenant);
                matches!(there, Some(Residence::Here { since, .. }) if since == by.number())
            });
            if is_back {
                let held = self.held.get(&tenant);
                let past = held.and_then(|held| held.range(..=then).next_back());
                let past = past.map(|(_, past)| past.clone()).unwrap_or_default();
                *self.now(tenant) = past;
                self.recalls.retain(|(_, _, one, _)| *one != by);
            }
        }
    }

    /// Has the archive keep what `EAST` and `WEST` are, while they are there.
    fn archive(&mut self) {
        for (shard, past) in &mut self.past {
            let side = self.world.shards.get(shard).cloned();
            past.extend(side.map(|side| (side, self.taken.len())));
        }
    }

    /// Notes where the directory leads the owners of its spaces.
    fn look(&mut self) {
        self.came_back();
        for (tenant, entry) in Tenants::first(self.world.directory.ledger.kv(), 9).unwrap() {
            if matches!(entry.phase(), Phase::Open | Phase::Moving(_)) {
                let _new = self.led.insert((tenant, entry.shard()));
            }
            let there = |shard: &ShardId| {
                let side = self.world.shards.get(shard);
                let residence = side.and_then(|side| residence(side, tenant));
                residence.is_some_and(|residence| residence.there().is_some())
            };
            let led = self.led.iter().filter(|(led, _)| *led == tenant);
            let takes = led.filter(|(_, shard)| there(shard)).count();
            assert!(takes <= 1, "{tenant} is written to on {takes} shards");
        }
    }

    /// That every write to `tenant`, but those that a shard that is gone took
    /// after the moment, is on `side`, and none that came after what it was
    /// brought back to.
    fn is_whole(&mut self, tenant: Tenant, side: &Side) {
        let held = self.now(tenant).clone();
        for (at, (of, shard)) in self.taken.iter().enumerate() {
            if *of != tenant {
                continue;
            }
            let is_late = self.late.get(shard).is_some_and(|late| at >= *late);
            let key = tenant.key(format!("w{at}").as_bytes());
            let is_there = side.ledger.kv().get(&key).unwrap().is_some();
            if !held.contains(&at) {
                assert!(
                    !is_there || !self.late.is_empty(),
                    "{tenant} has {at} still"
                );
            } else if !is_late {
                assert!(is_there, "{tenant} lost what {shard} took: {at}");
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Whenever shards are gone, and from whatever moment others go on, each
    /// space ends where the directory says, with every write that was not
    /// lost with its shard; and once all are erased, nothing of them is left.
    #[test]
    fn whatever_shards_are_gone_nothing_else_is_lost(picks in prop::collection::vec(any::<prop::sample::Index>(), 0..80)) {
        let mut seen = Seen::new();
        seen.archive();
        for pick in picks {
            let step = *pick.get(&seen.steps());
            seen.take(step);
        }
        seen.world.settle();
        seen.look();
        // What no record holds does not come.
        for (tenant, entry) in Tenants::first(seen.world.directory.ledger.kv(), 9).unwrap() {
            if matches!(entry.phase(), Phase::Recalling(_)) {
                done(&seen.world.asks(&Ask::Keep(tenant)));
            }
        }
        seen.world.settle();
        seen.look();
        let listed = Tenants::first(seen.world.directory.ledger.kv(), 9).unwrap();
        for (tenant, entry) in &listed {
            let there = residence(seen.world.side(entry.shard()), *tenant);
            if entry.phase() == Phase::Open {
                prop_assert!(matches!(there, Some(Residence::Here { .. })), "{:?}", there);
                let side = seen.world.side(entry.shard()).clone();
                seen.is_whole(*tenant, &side);
            } else {
                prop_assert_eq!(entry.phase(), Phase::Lost);
            }
            prop_assert_eq!(entry.awaits(*tenant), None);
        }
        for (tenant, _) in listed {
            done(&seen.world.asks(&Ask::Erase(tenant)));
        }
        seen.world.settle();
        for shard in ALL {
            // The last that had it erase a stray.
            let most = usize::from(seen.world.first.contains_key(&shard));
            prop_assert!(seen.world.errands(shard) <= most, "{}", shard);
            let load = seen.world.directory.ledger.kv().get(&shared(shard)).unwrap();
            let held = load.map(|load| u64::from_le_bytes(load[8..16].try_into().unwrap()));
            prop_assert_eq!(held.unwrap_or(0), 0, "{}", shard);
            prop_assert_eq!(held.is_some(), seen.world.shards.contains_key(&shard));
            if let Some(side) = seen.world.shards.get(&shard) {
                for number in 1..=MOST {
                    prop_assert_eq!(residence(side, Tenant::new(number)), None);
                }
            }
        }
    }
}

/// The key of how loaded `shard` is.
fn shared(shard: ShardId) -> Vec<u8> {
    [&b"tenants/shared/"[..], &shard.get().to_be_bytes()].concat()
}

/// A world of `EAST` and `WEST` where `SHOP` is on the first, and that as it
/// was before.
fn shop() -> (World, Side) {
    let mut world = World::of(&[EAST, WEST]);
    let before = world.side(EAST).clone();
    done(&world.asks(&Ask::Open("shop".parse().unwrap())));
    assert!(world.run(EAST), "opened");
    (world, before)
}

/// Where `SHOP` is, and how far.
fn stage(world: &World) -> (ShardId, Phase) {
    let entry = world.entry(SHOP).unwrap();
    (entry.shard(), entry.phase())
}

//= docs/backup.md#replace-a-shared-shard
//# A space that was on shard 91 is as it was at the moment you chose. What
//# was written later is lost.
#[test]
fn a_space_stays_where_the_directory_leads_with_what_the_archive_held() {
    let (mut world, _) = shop();
    assert!(world.write((SHOP, EAST), "kept"));
    let past = world.side(EAST).clone();
    assert!(world.write((SHOP, EAST), "late"));
    done(&world.replace(EAST, NEAR, &past));

    // Nothing is done about it before it is led on.
    assert_eq!(world.behind(), BTreeMap::from([(SHOP, NEAR)]));
    let behind = "t1 is yet to be led to the shard that goes on in place of its own";
    for asked in [Ask::Erase(SHOP), Ask::Move(SHOP, WEST)] {
        assert_eq!(refusal(&world.asks(&asked)), behind, "{asked:?}");
    }
    let unshown = "nothing is to be led on of t1, or no proof shows what";
    assert!(refusal(&world.asks(&Ask::Adopt(SHOP))).contains(unshown));
    done(&world.adopt(SHOP, Told::Now));
    assert_eq!(stage(&world), (NEAR, Phase::Open));
    let again = world.asks(&Ask::Adopt(SHOP));
    assert!(refusal(&again).contains(unshown), "once");
    assert!(world.write((SHOP, NEAR), "on"));
    let held = ["kept", "late", "on"].map(|key| {
        let kv = world.side(NEAR).ledger.kv();
        kv.get(&SHOP.key(key.as_bytes())).unwrap().is_some()
    });
    assert_eq!(held, [true, false, true]);

    // It takes others as the one before did, and gives this one away.
    assert_eq!(opens(&mut world.directory, "game"), WEST, "the emptiest");
    assert_eq!(opens(&mut world.directory, "blog"), WEST, "the first");
    assert_eq!(opens(&mut world.directory, "news"), NEAR);
    done(&world.asks(&Ask::Move(SHOP, WEST)));
    world.settle();
    assert_eq!(stage(&world), (WEST, Phase::Open));
}

//= docs/backup.md#replace-a-shared-shard
//# One that was opened later is there, but empty.
#[test]
fn a_space_opened_since_the_moment_is_opened_again() {
    let (mut world, before) = shop();
    done(&world.replace(EAST, NEAR, &before));
    done(&world.adopt(SHOP, Told::Now));
    assert_eq!(stage(&world), (NEAR, Phase::Open));
    assert!(!world.write((SHOP, NEAR), "early"), "it is yet to run that");
    world.settle();
    assert!(world.write((SHOP, NEAR), "on"));
}

//= docs/backup.md#replace-a-shared-shard
//# One that had moved to shard 91 later is `lost`. Its owner can erase it and
//# open it again.
#[test]
fn a_space_that_came_since_the_moment_is_lost_and_its_owner_erases_it() {
    let (mut world, _) = shop();
    let before = world.side(WEST).clone();
    done(&world.asks(&Ask::Move(SHOP, WEST)));
    world.settle();
    done(&world.replace(WEST, FAR, &before));
    done(&world.adopt(SHOP, Told::Now));
    assert_eq!(stage(&world), (FAR, Phase::Lost));
    assert_eq!(Phase::Lost.to_string(), "lost");
    let lost = "t1 was lost with its shard, and can only be erased";
    assert_eq!(refusal(&world.asks(&Ask::Move(SHOP, EAST))), lost);
    world.settle();
    assert_eq!(stage(&world), (FAR, Phase::Lost), "not opened, empty");
    // It stays so though its new shard is gone too.
    let past = world.side(FAR).clone();
    done(&world.replace(FAR, NORTH, &past));
    done(&world.adopt(SHOP, Told::Now));
    assert_eq!(stage(&world), (NORTH, Phase::Lost));
    done(&world.asks(&Ask::Erase(SHOP)));
    world.settle();
    assert_eq!(world.entry(SHOP), None);
    done(&world.asks(&Ask::Open("shop".parse().unwrap())));
}

#[test]
fn a_space_that_was_leaving_is_asked_for_where_it_goes_first() {
    let (mut world, _) = shop();
    let past = world.side(EAST).clone();
    done(&world.asks(&Ask::Move(SHOP, WEST)));
    done(&world.replace(EAST, NEAR, &past));
    done(&world.adopt(SHOP, Told::Now));
    let (shard, phase) = stage(&world);
    assert!(matches!(phase, Phase::Asking(_)), "{phase:?}");
    assert_eq!(phase.to_string(), "asked for at s4");
    assert_eq!(shard, NEAR);
    assert!(world.run(WEST));
    let unproved = "no proof shows t1 moved or erased";
    let proof = world.side(WEST).proof(&SHOP.record());
    let early = ask(&mut world.directory, &Ask::Learn(SHOP), Some(proof));
    assert_eq!(
        refusal(&early),
        unproved,
        "it awaits it from the one before"
    );
    assert!(world.run(WEST));
    let count = world.side(WEST).proof(Errand::COUNT);
    let other = ask(&mut world.directory, &Ask::Learn(SHOP), Some(count));
    assert_eq!(refusal(&other), unproved);
    assert!(world.learn(SHOP));
    assert!(matches!(stage(&world), (NEAR, Phase::Moving(_))));
    assert_eq!(stage(&world).1.to_string(), "moving to s4");
    world.settle();
    assert_eq!(stage(&world), (WEST, Phase::Open));
    assert_eq!(residence(world.side(NEAR), SHOP), None, "erased");
}

/// A world where `SHOP` came to `WEST` from `EAST`, in place of which `NEAR` goes
/// on, so that `WEST`, which has `GAME`, is asked to take it from there, and did
/// not run that.
fn twice_expected() -> World {
    let mut world = World::of(&[EAST, WEST, NORTH]);
    done(&world.asks(&Ask::Open("shop".parse().unwrap())));
    assert!(world.run(EAST), "opened");
    done(&world.asks(&Ask::Open("game".parse().unwrap())));
    assert!(world.run(WEST), "opened");
    assert!(world.write((SHOP, EAST), "kept"), "it is there");
    let past = world.side(EAST).clone();
    done(&world.asks(&Ask::Move(SHOP, WEST)));
    assert!(world.run(WEST) && world.run(EAST), "expected and given");
    while world.bring(SHOP, WEST) {}
    done(&world.replace(EAST, NEAR, &past));
    done(&world.adopt(SHOP, Told::Now));
    let (_, phase) = stage(&world);
    assert!(matches!(phase, Phase::Asking(_)), "{phase:?}");
    let next = world.errand(WEST);
    assert!(
        matches!(next, Some((2, Errand::Expect(SHOP, _)))),
        "{next:?}"
    );
    world
}

/// Has `FAR` go on in place of `WEST` as that is in `world`, and leads `SHOP` on.
fn west_is_gone(world: &mut World) {
    let past = world.side(WEST).clone();
    done(&world.replace(WEST, FAR, &past));
    done(&world.adopt(SHOP, Told::Now));
}

/// That `SHOP` is whole on `FAR`, and goes on from there.
fn is_kept_and_leaves(mut world: World) {
    world.settle();
    assert_eq!(stage(&world), (FAR, Phase::Open), "kept");
    done(&world.asks(&Ask::Move(SHOP, NORTH)));
    goes_to_north(world);
}

/// That `SHOP` comes to `NORTH`, whole, and leaves nothing behind.
fn goes_to_north(mut world: World) {
    world.settle();
    assert_eq!(stage(&world), (NORTH, Phase::Open), "it came");
    let kept = world.side(NORTH).ledger.kv().get(&SHOP.key(b"kept"));
    assert!(kept.unwrap().is_some(), "whole");
    // `GAME` is there by the first.
    for (shard, errands) in [(NEAR, 0), (FAR, 1)] {
        assert_eq!(residence(world.side(shard), SHOP), None, "{shard}");
        assert_eq!(world.errands(shard), errands, "{shard}");
    }
    let first = Tenants::errand(world.directory.ledger.kv(), FAR, 0).unwrap();
    assert!(matches!(first, Some(Errand::Open(GAME, ..))), "{first:?}");
}

#[test]
fn a_space_is_kept_though_its_shard_is_gone_before_the_directory_learns_that_it_came() {
    let mut world = twice_expected();
    west_is_gone(&mut world);
    is_kept_and_leaves(world);
}

#[test]
fn a_space_is_kept_though_its_shard_is_gone_before_it_ran_what_it_has_it_by() {
    let mut world = twice_expected();
    assert!(world.learn(SHOP), "it came");
    assert_eq!(stage(&world), (WEST, Phase::Open));
    west_is_gone(&mut world);
    assert_eq!(stage(&world), (FAR, Phase::Open), "not lost");
    is_kept_and_leaves(world);
}

#[test]
fn a_space_leaves_though_its_shard_is_gone_before_it_ran_what_it_has_it_by() {
    let mut world = twice_expected();
    assert!(world.learn(SHOP), "it came");
    while world.run(NEAR) {}
    assert!(world.learn(SHOP), "erased where it was");
    done(&world.asks(&Ask::Move(SHOP, NORTH)));
    west_is_gone(&mut world);
    goes_to_north(world);
}

#[test]
fn a_space_is_kept_though_its_shard_is_gone_after_it_was_asked_for_it_twice() {
    let mut world = twice_expected();
    assert!(world.run(WEST), "asked again");
    assert!(world.learn(SHOP), "it came");
    west_is_gone(&mut world);
    is_kept_and_leaves(world);
}

//= docs/backup.md#replace-a-shared-shard
//# A replacement cannot be taken back, and the id 91 cannot be used again.
#[test]
fn another_goes_on_only_as_the_operators_of_the_directory_said() {
    let (mut world, _) = shop();
    let side = restored(world.side(EAST), NEAR);
    let asked = Ask::Replace(EAST);
    let replace = |on: &mut World, shown: Certified| {
        let settled = ask(&mut on.directory, &asked, Some(shown));
        refusal(&settled)
    };
    let proof = || side.proof(Errand::COUNT);
    let unnamed = "the directory's operators named no shard to go on in place of s3";
    assert_eq!(refusal(&world.asks(&asked)), unnamed, "on no proof");
    assert_eq!(replace(&mut world, proof()), unnamed);
    let elsewhere = Heir::new(NEAR, vouchers(FAR).domain());
    let terms = world.directory.ledger.terms().clone();
    let named = terms.with(Setting::Replace(EAST, elsewhere));
    world.directory = under(world.directory, named);
    assert_eq!(replace(&mut world, proof()), "nobody said where s6 stands");
    let stands_so = |shard| standing(shard, 0, &MEMBERS);
    done(&stand(&mut world.directory, NEAR, &stands_so(NEAR)));
    let otherwise = "s6 does not stand as the directory's operators named it";
    assert!(replace(&mut world, proof()).starts_with(otherwise));
    world.name(EAST, NEAR);
    let silent = world.side(WEST).proof(Errand::COUNT);
    assert!(replace(&mut world, silent).starts_with(otherwise));
    world.name(EAST, WEST);
    assert_eq!(replace(&mut world, proof()), "s4 is shared already");

    world.name(EAST, NEAR);
    let _new = world.shards.insert(NEAR, side.clone());
    done(&ask(&mut world.directory, &asked, Some(proof())));
    assert_eq!(replace(&mut world, proof()), "s3 is not shared", "once");
    // No steward says otherwise of where they stand.
    let other = stand(&mut world.directory, NEAR, &stands_so(NEAR));
    assert!(refusal(&other).contains("s6"), "{other:?}");
    let back = stand(&mut world.directory, EAST, &stands_so(EAST));
    assert_eq!(refusal(&back), "another shard goes on in place of s3");
    assert_eq!(stands(&world.directory, EAST), None);

    // None goes on in place of the new one before all is led there.
    let next = restored(world.side(NEAR), FAR);
    done(&stand(&mut world.directory, FAR, &stands_so(FAR)));
    world.name(NEAR, FAR);
    let again = |on: &mut World| {
        let shown = next.proof(Errand::COUNT);
        ask(&mut on.directory, &Ask::Replace(NEAR), Some(shown))
    };
    assert!(refusal(&again(&mut world)).contains("s6"));
    done(&world.adopt(SHOP, Told::Now));
    done(&again(&mut world));
}

#[test]
fn only_what_is_not_to_be_there_is_cleared_and_once() {
    let (mut world, _) = shop();
    let past = world.side(EAST).clone();
    done(&world.asks(&Ask::Move(SHOP, WEST)));
    world.settle();
    done(&world.replace(EAST, NEAR, &past));
    let clean = |settled: &Settled, shard| {
        let clean = format!("no proof shows that {shard} holds anything of t1 that is not");
        assert!(refusal(settled).contains(&clean), "{settled:?}");
    };
    clean(&world.clear(WEST, SHOP), WEST);
    let unproved = Ask::Clear(NEAR, SHOP);
    clean(&world.asks(&unproved), NEAR);
    let record = world.side(NEAR).proof(&SHOP.record());
    clean(&ask(&mut world.directory, &unproved, Some(record)), NEAR);
    done(&world.clear(NEAR, SHOP));
    clean(&world.clear(NEAR, SHOP), NEAR);
    assert_eq!(world.errands(NEAR), 1);
    assert!(world.run(NEAR));
    assert_eq!(residence(world.side(NEAR), SHOP), None);
    clean(&world.clear(NEAR, SHOP), NEAR);

    // It may come back, and is to be there from when it is asked for.
    done(&world.asks(&Ask::Move(SHOP, NEAR)));
    assert!(world.run(NEAR));
    clean(&world.clear(NEAR, SHOP), NEAR);
    world.settle();
    clean(&world.clear(NEAR, SHOP), NEAR);
    assert_eq!(stage(&world), (NEAR, Phase::Open));
}

#[test]
fn the_directory_tells_some_of_those_that_are_to_be_led_on() {
    let mut world = World::of(&[EAST]);
    for name in ["shop", "game", "blog"] {
        assert_eq!(opens(&mut world.directory, name), EAST);
    }
    let past = world.side(EAST).clone();
    done(&world.replace(EAST, NEAR, &past));
    let kv = world.directory.ledger.kv();
    let some = heirs::behind(kv, 2).unwrap();
    assert_eq!(some, [(SHOP, NEAR), (GAME, NEAR)].into());
    assert_eq!(world.behind().len(), 3);
    assert_eq!(heirs::of(kv, EAST).unwrap().unwrap().shard(), NEAR);
    assert_eq!(heirs::of(kv, NEAR).unwrap(), None);
}

#[test]
fn the_directory_tells_what_is_not_to_be_on_a_shard_that_goes_on() {
    let mut world = World::of(&[EAST]);
    for name in ["shop", "game", "blog"] {
        done(&world.asks(&Ask::Open(name.parse().unwrap())));
    }
    while world.run(EAST) {}
    let past = world.side(EAST).clone();
    done(&share(&mut world.directory, WEST));
    let _new = world.shards.insert(WEST, sharer(WEST));
    let [shop, game, blog] = [1, 2, 3].map(Tenant::new);
    done(&world.asks(&Ask::Move(shop, WEST)));
    done(&world.asks(&Ask::Erase(blog)));
    world.settle();
    let settling = |of: &World| heirs::settling(of.directory.ledger.kv()).unwrap();
    assert_eq!(settling(&world), []);
    done(&world.replace(EAST, NEAR, &past));
    assert_eq!(settling(&world), [], "one is yet to be led on");
    done(&world.adopt(game, Told::Now));
    assert_eq!(settling(&world), [NEAR]);

    let absent = |of: &World, shard, after: (Tenant, usize)| {
        heirs::absent(of.directory.ledger.kv(), shard, after).unwrap()
    };
    let first = Tenant::new(0);
    assert_eq!(absent(&world, NEAR, (first, 9)), [shop, blog]);
    assert_eq!(absent(&world, NEAR, (first, 1)), [shop], "some of them");
    assert_eq!(absent(&world, NEAR, (shop, 9)), [blog], "those after it");
    assert_eq!(absent(&world, NEAR, (blog, 9)), [], "none was opened");
    assert_eq!(absent(&world, WEST, (first, 9)), [game, blog]);
    // One that comes is to be there, and so is what is left of one that went.
    done(&world.asks(&Ask::Move(shop, NEAR)));
    assert_eq!(absent(&world, NEAR, (first, 9)), [blog]);
    assert_eq!(absent(&world, WEST, (first, 9)), [game, blog]);
    world.settle();
    assert_eq!(absent(&world, WEST, (first, 9)), [shop, game, blog]);
}

#[test]
fn a_copy_that_was_to_be_erased_is_erased_where_there_is_one() {
    for has_copy in [false, true] {
        let (mut world, before) = shop();
        let past = if has_copy {
            world.side(EAST).clone()
        } else {
            before
        };
        done(&world.asks(&Ask::Move(SHOP, WEST)));
        while stage(&world) != (WEST, Phase::Open) {
            let _ran = [WEST, EAST].map(|shard| world.errand(shard).is_some() && world.run(shard));
            let _came = world.bring(SHOP, WEST);
            let _knows = world.learn(SHOP);
        }
        assert!(world.errand(EAST).is_some(), "to erase the copy");
        done(&world.replace(EAST, NEAR, &past));
        done(&world.adopt(SHOP, Told::Now));
        assert_eq!(world.errands(EAST), 0);
        assert_eq!(world.errands(NEAR), usize::from(has_copy));
        assert_eq!(world.run(NEAR), has_copy);
        assert_eq!(residence(world.side(NEAR), SHOP), None);
        assert_eq!(world.learn(SHOP), has_copy);
        assert_eq!(world.errands(NEAR), 0);
        assert_eq!(world.entry(SHOP).unwrap().awaits(SHOP), None);
        assert_eq!(stage(&world), (WEST, Phase::Open));
    }
}

/// A world where `SHOP`, as the archive held it, was on its way from `EAST`,
/// and that then.
fn leaving() -> (World, Side) {
    let (mut world, _) = shop();
    assert!(world.write((SHOP, EAST), "kept"), "written");
    done(&world.asks(&Ask::Move(SHOP, WEST)));
    assert!(world.run(EAST), "it is to give it");
    let past = world.side(EAST).clone();
    assert!(
        matches!(residence(&past, SHOP), Some(Residence::Leaving(..))),
        "it leaves"
    );
    (world, past)
}

/// The same, where it was on its way to `EAST`, as a write to it was taken there
/// since.
fn coming() -> (World, Side) {
    let (mut world, _) = shop();
    done(&world.asks(&Ask::Move(SHOP, WEST)));
    world.settle();
    done(&world.asks(&Ask::Move(SHOP, EAST)));
    while world.run(EAST) {}
    let past = world.side(EAST).clone();
    assert!(
        matches!(residence(&past, SHOP), Some(Residence::Awaited(_))),
        "it is to come"
    );
    world.settle();
    assert_eq!(stage(&world), (EAST, Phase::Open), "it came");
    assert!(world.write((SHOP, EAST), "late"), "written");
    (world, past)
}

/// The same, where it was on `EAST`, and has been elsewhere since.
fn been_away() -> (World, Side) {
    let (mut world, _) = shop();
    let past = world.side(EAST).clone();
    comes_back(&mut world);
    (world, past)
}

/// The same, where it was leaving `EAST`, and came back since.
fn been_leaving() -> (World, Side) {
    let (mut world, past) = leaving();
    comes_back(&mut world);
    (world, past)
}

/// Has `SHOP` go to `WEST`, if it does not yet, be written to there, and come
/// back.
fn comes_back(world: &mut World) {
    if stage(world) == (EAST, Phase::Open) {
        done(&world.asks(&Ask::Move(SHOP, WEST)));
    }
    world.settle();
    assert_eq!(stage(world), (WEST, Phase::Open), "it went");
    assert!(world.write((SHOP, WEST), "away"), "written");
    done(&world.asks(&Ask::Move(SHOP, EAST)));
    world.settle();
    assert_eq!(stage(world), (EAST, Phase::Open), "it is back");
}

#[test]
fn a_space_that_was_leaving_by_then_is_given_by_the_new_shard() {
    let (mut world, past) = leaving();
    done(&world.replace(EAST, NEAR, &past));
    world.settle();
    assert_eq!(stage(&world), (WEST, Phase::Open));
    let kept = world.side(WEST).ledger.kv().get(&SHOP.key(b"kept"));
    assert!(kept.unwrap().is_some());
}

#[test]
fn an_older_copy_of_a_space_is_given_to_nobody() {
    for started in [coming, been_away, been_leaving] {
        for leaves_again in [false, true] {
            let (mut world, past) = started();
            if leaves_again {
                done(&world.asks(&Ask::Move(SHOP, WEST)));
            }
            done(&world.replace(EAST, NEAR, &past));
            world.settle();
            let shard = if leaves_again { WEST } else { NEAR };
            assert_eq!(stage(&world), (shard, Phase::Lost));
            assert_eq!(residence(world.side(NEAR), SHOP), None);
            assert!(!world.write((SHOP, WEST), "on"));
        }
    }
}

#[test]
fn a_shard_that_is_gone_founds_nothing_that_it_did_not_yet() {
    for is_born in [false, true] {
        let (mut world, _) = shop();
        let past = world.side(EAST).clone();
        done(&found(&mut world.directory, (EAST, NORTH), Purpose::Shared));
        if is_born {
            let _vouchers = born(&mut world.directory, &founded(NORTH, 1));
        }
        done(&world.replace(EAST, NEAR, &past));
        let wanted = founding::of(world.directory.ledger.kv(), EAST).unwrap();
        let stage = wanted.map(founding::Wanted::stage);
        assert_eq!(stage, is_born.then_some(Stage::Born), "it may run");
    }
}

#[test]
fn one_that_came_is_erased_once_where_an_older_copy_is() {
    let (mut world, past) = been_away();
    done(&world.asks(&Ask::Move(SHOP, WEST)));
    while !matches!(
        residence(world.side(WEST), SHOP),
        Some(Residence::Here { .. })
    ) {
        let _ran = [EAST, WEST].map(|shard| world.run(shard));
        let _came = world.bring(SHOP, WEST);
    }
    done(&world.replace(EAST, NEAR, &past));
    done(&world.adopt(SHOP, Told::Now));
    assert_eq!(world.errands(NEAR), 1, "to erase what it has");
    while world.run(WEST) {}
    assert!(world.learn(SHOP));
    assert_eq!(stage(&world), (WEST, Phase::Open));
    assert_eq!(world.errands(NEAR), 1, "the same");
    world.settle();
    assert_eq!(residence(world.side(NEAR), SHOP), None);
    assert_eq!(world.errands(NEAR), 0);
}

#[test]
fn a_shard_is_had_erase_one_stray_after_another() {
    let mut world = World::of(&[EAST]);
    for name in ["shop", "game"] {
        done(&world.asks(&Ask::Open(name.parse().unwrap())));
    }
    while world.run(EAST) {}
    let past = world.side(EAST).clone();
    for tenant in [SHOP, GAME] {
        done(&world.asks(&Ask::Erase(tenant)));
    }
    world.settle();
    done(&world.replace(EAST, NEAR, &past));
    let clearing = [&b"tenants/clearing/"[..], &NEAR.get().to_be_bytes()].concat();
    for tenant in [SHOP, GAME] {
        done(&world.clear(NEAR, tenant));
        assert_eq!(world.errands(NEAR), 1, "the one before is forgotten");
        let place = world.directory.ledger.kv().get(&clearing).unwrap();
        assert!(place.is_some(), "which one that is");
        assert!(world.run(NEAR));
        assert_eq!(residence(world.side(NEAR), tenant), None);
    }
}

/// The shard that it is on is gone once all that it once held is where it goes:
/// the one in its place lets it go, and nothing has to come again.
#[test]
fn what_came_of_a_space_as_it_was_is_good_whoever_lets_it_go() {
    let (mut world, _) = shop();
    assert!(world.write((SHOP, EAST), "old"));
    world.tick();
    assert!(world.write((SHOP, EAST), "new"));
    world.tick();
    let then = Deadline::from_nanos(seconds(1).get());
    done(&world.asks(&Ask::Recall(SHOP, then)));
    assert!(world.run(WEST), "expected there");
    let awaited = |all: &World| match residence(all.side(WEST), SHOP) {
        Some(Residence::Awaited(awaited)) => awaited,
        other => panic!("not on its way: {other:?}"),
    };
    while awaited(&world).recalled(SHOP).is_some() {
        assert!(world.bring(SHOP, WEST), "it comes");
    }
    assert!(world.learn(SHOP), "all came");
    let past = world.side(EAST).clone();
    done(&world.replace(EAST, NEAR, &past));
    done(&world.adopt(SHOP, Told::Now));
    while world.run(WEST) {}
    let now = awaited(&world);
    assert_eq!(now.by().other(), NEAR);
    assert!(now.recalled(SHOP).is_none(), "nothing comes again");
    world.settle();
    assert_eq!(stage(&world), (WEST, Phase::Open));
    let held = |key: &str| {
        let kv = world.side(WEST).ledger.kv();
        kv.get(&SHOP.key(key.as_bytes())).unwrap().is_some()
    };
    assert_eq!(["old", "new"].map(held), [true, false]);
}
