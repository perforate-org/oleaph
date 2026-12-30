//! What a state tells of what applying a command to it changed.

use oleaph_logs::Entry as LogEntry;

use super::Versions;
use crate::across::TxnId;
use crate::command::app::AppName;
use crate::command::script::asked::Published;
use crate::span::Span;
use crate::version::Version;

/// What applying a command changed, as
/// [`KvState::apply_noting`](super::KvState::apply_noting) tells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Noted<'key> {
    /// The versions of this key, with those it holds now: none when it
    /// went.
    Key(&'key [u8], Option<&'key Versions>),
    /// The versions of this key, where they are not at hand: a medium that
    /// keeps them on disk put one [over](super::Medium::overlay) the others.
    Wrote(&'key [u8]),
    /// A version of this key, with the value it wrote or none for a removal,
    /// that the state is about to forget: told before the key itself.
    Forgot(&'key [u8], Version, Option<&'key [u8]>),
    /// This key was written: it and its newest value took the first of these
    /// many bytes before, and take the second now, none when it holds no
    /// value. Its older versions, which a read may still see, are not
    /// counted.
    Took(&'key [u8], u64, u64),
    /// Every key of this span: the shard gave it to another, or took it
    /// from one. Their versions stay as they are.
    Handed(&'key Span),
    /// Where this transaction across shards stands.
    Txn(TxnId),
    /// The moment this version was made at, which the state marks or
    /// forgets: see [`KvState::moment_of`](super::KvState::moment_of).
    Moment(Version),
    /// A partition of the graph a
    /// [`Command::Graph`](crate::command::Command::Graph) changed. The keys
    /// do not hold the graph: the shard's state, which holds both, tells
    /// it.
    Partition(oleaph_graph::Vgp),
    /// A message a call of this app publishes: it changed nothing, and
    /// the state does not keep it. A replica that applies the call again,
    /// as from its log, tells it again.
    Published(&'key AppName, &'key Published),
    /// The fuel a call burned as it ran, whatever came of it.
    Burned(u64),
    /// What a call of this app leaves to be logged, once it came to something:
    /// it changed nothing. A replica that applies the call again tells it
    /// again.
    Logged(&'key AppName, &'key LogEntry),
}

impl<'key> Noted<'key> {
    /// That `key` was written, which held the newest value `held` before and
    /// holds `wrote` now.
    pub(super) fn took(key: &'key [u8], held: Option<&[u8]>, wrote: Option<&[u8]>) -> Self {
        Self::Took(key, taken(key, held), taken(key, wrote))
    }
}

/// How many bytes `key` and its newest `value` take: none with no value.
fn taken(key: &[u8], value: Option<&[u8]>) -> u64 {
    value.map_or(0, |value| {
        u64::try_from(key.len().saturating_add(value.len())).unwrap_or(u64::MAX)
    })
}
