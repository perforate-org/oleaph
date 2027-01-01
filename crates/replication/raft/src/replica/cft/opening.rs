//! What a replica finds on its disk as it opens, and what it makes of it.

use std::collections::BTreeSet;
use std::path::PathBuf;

use oleaph_cft::{
    Config, Hard, Incarnation, Index, Journal, Keeping, Left, Payload, Recall, Recovered, Sprout,
    Start, recover_journal,
};
use oleaph_crypto::KeyPurpose;
use oleaph_shard::ShardId;
use oleaph_wal::Integrity;

use super::machine::{Birth, Ground, ShardMachine};
use super::order::Order;
use crate::error::{Error, Result};
use crate::layout::Home;
use crate::replica::Member;
use crate::types::{NodeId, Peer};

/// What is said of a replica that lost what nothing left tells of.
const GONE: &str = "records it had written are gone";

/// A replica read from its home, that nothing runs yet, as far as its disk
/// still has it: what that lost, the others hold. Reading it takes as long as
/// its state is large, and any thread may.
#[derive(Debug)]
pub(crate) struct Loaded {
    ground: Ground,
    shard: ShardId,
    journal: (Journal, Recovered),
    machine: ShardMachine,
    /// Whether the members had left it out.
    left: Left,
    /// Why its state was set aside, if it was.
    unread: Option<String>,
}

impl Loaded {
    /// Reads `member`'s replica of `shard` on `ground`.
    ///
    /// # Errors
    ///
    /// When it cannot be read now, or the state is lost and it is the shard's
    /// only member.
    pub(crate) fn read<C: crate::Config>(
        member: &Member,
        shard: ShardId,
        ground: Ground,
    ) -> Result<Self> {
        let home = ground.home();
        // The journal first: opening it makes the home.
        let mut options = oleaph_wal::Options::default();
        // Checksummed until its space asks for signatures (see
        // `Replica::protect`); a log signed before goes on signed till then.
        options.integrity = Integrity::Keyed(member.secret().signing_key(KeyPurpose::WalSigning));
        // No incarnation it was in before began now, whatever its disk lost.
        let incarnation = Incarnation::new(C::now().nanos());
        let mut journal = recover_journal(home.log(), options, incarnation).map_err(failed)?;
        let left = journal.1.left();
        match (left, &journal.1.damage) {
            // A crash may have come between its log and its state.
            (Left::Now, None) => home.clear()?,
            // Its log may have gone on, had the disk not lost what followed.
            (Left::Now, Some(_)) => home.set_aside()?,
            _ => {}
        }
        home.enter()?;
        let (machine, unread) = opened(member.id(), shard, &ground, &mut journal)?;
        Ok(Self {
            ground,
            shard,
            journal,
            machine,
            left,
            unread,
        })
    }

    /// Which shard it is of.
    pub(crate) const fn shard(&self) -> ShardId {
        self.shard
    }

    /// How it goes on if it never ran before.
    pub(super) fn sprout(&self) -> Sprout {
        self.ground.sprout(self.shard)
    }

    /// What it starts from. If it starts a shard that a split made, `first`
    /// tells whether this node applies that split, of the shard and at the
    /// index named, for the first time.
    ///
    /// # Errors
    ///
    /// When its journal cannot be written now.
    pub(super) fn restored(self, first: impl FnOnce(ShardId, Index) -> bool) -> Result<Restored> {
        let home = self.ground.home();
        let ((mut log, mut recovered), planted) =
            founded(self.journal, &self.machine, home, first)?;
        catch_up((&mut log, &mut recovered), &self.machine)?;
        if home.is_forfeit() {
            recovered.hard = recovered.hard.forfeiting();
            log.rewrite(&recovered).map_err(failed)?;
            home.forfeited()?;
        }
        let lost = matches!(recovered.hard.recall(), Recall::Damaged | Recall::Lost).then(|| {
            let damage = recovered.damage.as_ref().map(ToString::to_string);
            damage.or(self.unread).unwrap_or_else(|| GONE.to_owned())
        });
        Ok(Restored {
            journal: (log, recovered),
            machine: self.machine,
            planted,
            left: self.left,
            lost,
            dir: home.dir().to_owned(),
        })
    }
}

/// A replica's journal and state, as it starts from them.
pub(super) struct Restored {
    journal: (Journal, Recovered),
    machine: ShardMachine,
    planted: Planted,
    left: Left,
    lost: Option<String>,
    /// Where its files are.
    dir: PathBuf,
}

impl Restored {
    /// Its state.
    pub(super) const fn machine(&self) -> &ShardMachine {
        &self.machine
    }

    /// Whether its members left it out.
    pub(super) const fn left(&self) -> Left {
        self.left
    }

    /// What its disk lost, if it takes that from the others.
    pub(super) fn lost(&self) -> Option<String> {
        self.lost.clone()
    }

    /// The others its state and its log name.
    ///
    /// It applies the end of its log only once it hears that others hold it
    /// too, whom it has to reach for that, and who may start again as it
    /// does: it reads there who they are.
    pub(super) fn peers(&self) -> Vec<(NodeId, Peer)> {
        let entries = self.journal.1.entries.iter();
        let logged = entries.filter_map(|entry| {
            let Payload::Command(order) = entry.payload() else {
                return None;
            };
            Order::met(order)
        });
        self.machine.peers().into_iter().chain(logged).collect()
    }

    /// The start of the replica of `config`, which reaches the others
    /// through `link`; one that never ran before goes on as `sprout` says.
    pub(super) fn start<L>(
        self,
        config: Config,
        link: L,
        sprout: Sprout,
    ) -> Start<L, ShardMachine> {
        let start = Start::new(config, self.journal, link, self.machine).shelving(self.dir);
        match self.planted {
            Planted::Before => start,
            Planted::Now => start.sprouting(sprout),
        }
    }
}

/// The state of `me`'s replica of `shard` on `ground`, whose journal is
/// `journal`. A state that the disk lost, that does not go with the journal,
/// or that is not the one the others came to, is set aside, and the journal
/// starts over: the others have both. The only member of a shard has nobody
/// to take them from, and keeps what there is. Tells, too, why the state was set aside, if it was.
pub(super) fn opened(
    me: NodeId,
    shard: ShardId,
    ground: &Ground,
    (journal, recovered): &mut (Journal, Recovered),
) -> Result<(ShardMachine, Option<String>)> {
    let alone = recovered
        .members()
        .is_some_and(|members| members.everyone() == BTreeSet::from([me]));
    let machine = if !alone && ground.home().is_astray() {
        Err(Error::Astray)
    } else if !alone && ground.home().is_spoilt()? {
        Err(Error::Spoilt)
    } else {
        ShardMachine::open(ground.clone(), shard)
    };
    let unread = match machine {
        Ok(machine) if alone || goes_with(&machine, me, recovered) => {
            return Ok((machine, None));
        }
        Err(error) if alone || !error.is_loss() => return Err(error),
        Ok(_) => None,
        Err(error) => Some(error.to_string()),
    };
    ground.home().set_aside()?;
    recovered.forget_log();
    journal.rewrite(recovered).map_err(failed)?;
    ground.home().strayed()?;
    Ok((ShardMachine::open(ground.clone(), shard)?, unread))
}

/// Whether the state in `machine` goes with the log in `recovered`. It holds
/// what the log's snapshot stands for; and if the disk lost a part of the
/// log, nothing that the log does not, which the shard may have lost too. A
/// state that knows more than its log may take its place ([`catch_up`]),
/// unless the members left `me` out: the log would no longer say so.
pub(super) fn goes_with(machine: &ShardMachine, me: NodeId, recovered: &Recovered) -> bool {
    let base = machine.base();
    // A state that nothing was applied to is what a log may start after.
    let starts = recovered.last() == Index::ZERO && machine.founding().is_some();
    let kept = || {
        let named = base.change().map(|(_, members)| members.everyone());
        recovered.damage.is_none() && named.is_none_or(|named| named.contains(&me))
    };
    base.last().index() >= recovered.base.last().index()
        && (starts || recovered.holds(base.last()) || kept())
}

/// The journal `recovered`, which starts after the base `machine`'s first
/// state names, when it holds no log yet: that base is synced into it
/// first. The replica is [`Planted::Now`] if it held nothing at all. One
/// that mail opened before the seed was in place may hold a term and a
/// vote, which it keeps: without the base it would have the state and not
/// know who its members are.
///
/// A replica just sown at `home` founds its shard, or, if a split made the
/// shard, is whole if this node applies that split for the first time, as
/// `first` tells: it was never a replica of it before. One not just sown had
/// a log, and lost it.
pub(super) fn founded(
    (mut journal, mut recovered): (Journal, Recovered),
    machine: &ShardMachine,
    home: &Home,
    first: impl FnOnce(ShardId, Index) -> bool,
) -> Result<((Journal, Recovered), Planted)> {
    let founding = machine.founding();
    let Some((base, origin)) = founding.filter(|_| recovered.last() == Index::ZERO) else {
        if recovered.last() != Index::ZERO {
            home.sprouted()?;
        }
        return Ok(((journal, recovered), Planted::Before));
    };
    let hard = recovered.hard;
    let unused = hard == Hard::default().incarnated(hard.incarnation());
    let recall = match (hard.recall(), origin) {
        (Recall::Empty, _) if !home.is_sown() => Recall::Lost,
        (Recall::Empty, Birth::Founded) => Recall::Founding,
        (Recall::Empty, Birth::Split(parent)) if first(parent, base.last().index()) => {
            Recall::Whole
        }
        (recall, _) => recall,
    };
    recovered.base = base;
    recovered.hard = hard.kept(hard.keeping(), recall);
    journal.rewrite(&recovered).map_err(failed)?;
    home.sprouted()?;
    let new = unused && matches!(recall, Recall::Whole | Recall::Founding);
    let planted = if new { Planted::Now } else { Planted::Before };
    Ok(((journal, recovered), planted))
}

/// Puts the state in `machine` in place of the log in `recovered`, as a
/// snapshot, if it holds an entry that the log does not.
///
/// A state is written to the disk beside the log, which may lack what the
/// state holds already: a log that is synced every so often loses its end
/// with the power. All of that committed. Were the log to go on from its own
/// end, the shard could commit other entries there, which this replica would
/// take for those it applied.
///
/// What it acknowledged of the log that goes binds its votes still, as when
/// it takes a leader's snapshot. One that kept its log loose starts in a new
/// incarnation, where nothing that it said before counts.
pub(super) fn catch_up(
    (journal, recovered): (&mut Journal, &mut Recovered),
    machine: &ShardMachine,
) -> Result<()> {
    let base = machine.base();
    if recovered.last() == Index::ZERO || recovered.holds(base.last()) {
        return Ok(());
    }
    if recovered.hard.keeping() == Keeping::Synced {
        recovered.hard = recovered.hard.gave_up(recovered.ending());
    }
    recovered.base = base;
    recovered.entries = Vec::new();
    journal.rewrite(recovered).map_err(failed)
}

/// Whether a replica opens on its seed for the first time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Planted {
    /// It ran before, or opens empty: it may have echoed a leader.
    Before,
    /// It opens on the seed its log starts after, and nothing more: no
    /// leader of the shard heard from it.
    Now,
}

fn failed(failed: oleaph_cft::JournalError) -> Error {
    Error::Stopped(Box::new(failed))
}
