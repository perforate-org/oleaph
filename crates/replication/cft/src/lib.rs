//! Crash fault tolerant consensus for Oleaph DB's shards.
//!
//! A shard whose replicas one operator runs needs to survive crashes, not
//! lies, and should answer as fast as the hardware lets it. This is Raft,
//! with the leader's disk out of the way: the leader sends an entry to
//! its followers as soon as it appends it and writes it to its own disk
//! beside them, so the two syncs run side by side instead of one after the
//! other. Every replica counts only what its disk holds, so an entry is
//! committed once a quorum's disks hold it, whichever disks those are.
//!
//! A replica is a [`Core`]: a deterministic state machine that takes an
//! [`Event`] and returns a [`Step`] for its driver to carry out. It reads
//! no clock and does no I/O, so a simulation drives exactly the code a
//! node runs. `specs/raft/raft.qnt` models it.
//!
//! A replica puts a [`Snapshot`] of its machine in place of the entries
//! it has applied ([`Core::compact`]), and a leader sends its snapshot to
//! a follower that lacks entries it no longer holds. The machine's state
//! travels beside it as an [`Image`] in chunks, of which a follower fetches
//! only those it does not hold already.
//!
//! One replica founds a shard ([`Core::found`], [`Handle::found`]): the
//! first entry of its log names the voters. Every other replica starts
//! empty, a member of nothing, and stands for nothing until a leader sent
//! it a change that names it, so no replica's configuration can disagree
//! with the log about who votes.
//!
//! The [`Members`] of a shard change by joint consensus: a change of
//! voters is a joint entry, under which a decision takes a majority of the
//! old voters and of the new, and the leader leaves it for the new voters
//! alone once it commits ([`Core::change`], [`Core::settle`]). Learners
//! take the log and vote for nobody, so a replica catches up before it
//! votes.
//!
//! A leader answers reads from its own state while it holds a lease: a
//! quorum echoed its clock's stamps recently enough that none of them may
//! vote for another yet ([`Core::read`], [`Handle::read`]).
//!
//! A [`Node`] runs a core: a [`Journal`] keeps its term, vote and log in a
//! write-ahead log (signed, one signature per sync), a [`Link`] carries
//! its messages and a [`Machine`] applies what commits. Proposals that
//! arrive together go out as one batch, and the threads that bring
//! messages and syncs step the core themselves, so a write waits for the
//! network and the disks and little else. `benches/replicate.rs` measures
//! it on three replicas over loopback TCP. A simulation runs a node on no
//! threads of its own instead, pacing its clock and its disk ([`Pace`]).

mod core;
mod image;
mod journal;
mod log;
mod members;
mod message;
mod node;
mod position;

pub use crate::core::{
    Ballot, ChangeError, CompactError, Config, Core, Event, FoundError, HandError, Hard, Keeping,
    NotLeader, Outgoing, Parts, Patience, Proposed, ReadError, Recall, Request, Snapshot, Sprout,
    Standing, Step, Time, Until, Witnessed, Witnesses, Write, WriteId,
};
pub use crate::image::{
    Chunk, Footprint, Image, Imaged, Imaging, Mark, Next, Ready, Rest, Span, Stage, Transfer,
};
pub use crate::journal::{Journal, JournalError, Left, Record, Recovered, recover_journal};
pub use crate::log::{Base, Entry, Fast, FastId, GivenUp, Payload, Testimony};
pub use crate::members::{Edit, Members, Part, superquorum};
pub use crate::message::{Answer, Append, Ask, Disk, Message, Plea, Reach, Verdict};
pub use crate::node::{
    Clock, Compaction, Handle, Kept, Likeness, Link, Machine, Mail, Node, Outcome, Pace, Start,
    Status, Stopped, Strain, Syncs, Ticket, Trail, Trailed, Upkeep, Waiting, Wall,
};
pub use crate::position::{Incarnation, Index, Position, Term};
