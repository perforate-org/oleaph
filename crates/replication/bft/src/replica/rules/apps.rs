//! What the ledger of a shard keeps for its apps, beside their keys: their
//! bodies, what the members say the web answered them, and the fuel they
//! burned and what they published at the height it applies.

use std::io;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;
use oleaph_shard::Shard;
use oleaph_storage::{AppName, Command, Deadline, KvState, OutcallId, Published, Request};

use super::Disallowed;
use super::calls::Burned;
use crate::committee::Committee;
use crate::replica::pieces::Piece;
use crate::view::{Height, Time};

use self::answers::Answers;
pub use self::answers::Turn;
pub(crate) use self::answers::{given, statement};
use self::bodies::Bodies;
use self::errands::Errands;
pub(crate) use self::errands::Spent;
pub use self::posts::Posted;
use self::posts::Posts;

mod answers;
mod bodies;
mod errands;
mod posts;

/// What a ledger keeps for its apps.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Apps {
    bodies: Bodies,
    answers: Answers,
    burned: Burned,
    posts: Posts,
}

impl Apps {
    /// None.
    pub(crate) const fn new() -> Self {
        Self {
            bodies: Bodies::new(),
            answers: Answers::new(),
            burned: Burned::new(),
            posts: Posts::new(),
        }
    }

    /// What a shard split off this one's keeps for the same apps: their
    /// bodies alone. The members send the requests that went with it
    /// again.
    pub(crate) fn split_off(&self) -> Self {
        Self {
            bodies: self.bodies.split_off(),
            ..Self::new()
        }
    }

    /// Starts a height at `now`, on `kv`: drops what nothing awaits any
    /// more, and gives the calls the height's fuel.
    pub(crate) fn advance(&mut self, kv: &KvState, now: Time) {
        self.bodies.advance(now);
        self.answers.clear_but(kv);
        self.burned = Burned::new();
        self.posts = Posts::new();
    }

    /// Adds the message `published` that `app` published at `height`, the
    /// one applied now.
    pub(crate) fn publish(&mut self, height: Height, app: &AppName, published: &Published) {
        self.posts.add(height, app, published);
    }

    /// What they published at the height applied last, unless it was
    /// taken.
    pub(crate) fn take_posted(&mut self) -> Vec<Posted> {
        self.posts.take()
    }

    /// Counts `fuel` more burned at this height.
    pub(crate) const fn burn(&mut self, fuel: u64) {
        self.burned.burn(fuel);
    }

    /// Whether `command` has to wait for another height, as the calls
    /// before it burned all this one may.
    pub(crate) const fn holds_back(&self, command: &Command) -> bool {
        self.burned.holds_back(command)
    }

    /// Whether what they asked for has to wait for another height, as the
    /// calls burned as much as leaves the clients theirs.
    pub(crate) const fn rests(&self) -> bool {
        self.burned.is_half()
    }

    /// What the members of `committee` can do at `now` of what they asked
    /// for, on `state`.
    pub(crate) fn errands(
        &self,
        state: (&Shard, &KvState),
        committee: &Committee,
        now: Deadline,
    ) -> Errands {
        errands::due(state, (&self.answers, committee), now)
    }

    /// The first moment there is something in [`Apps::errands`].
    pub(crate) fn errand(&self, kv: &KvState, committee: &Committee) -> Option<Deadline> {
        errands::next(kv, (&self.answers, committee))
    }

    /// The requests to the web `member` of `committee` is to send for
    /// them, and when.
    pub(crate) fn requests(
        &self,
        kv: &KvState,
        (member, committee): (NodeId, &Committee),
    ) -> Vec<(OutcallId, Request, Turn)> {
        answers::requests(kv)
            .filter_map(|(id, request)| {
                let turn = self.answers.turn(id, member, committee)?;
                Some((id, request, turn))
            })
            .collect()
    }

    /// As [`Bodies::read`].
    ///
    /// # Errors
    ///
    /// As [`Bodies::read`].
    pub(crate) fn read(&mut self, command: Command, now: Time) -> Result<Command, Disallowed> {
        self.bodies.read(command, now)
    }

    /// Drops the bodies of none of the apps `kv` has installed.
    pub(crate) fn installed(&mut self, kv: &KvState) {
        let versions: Vec<_> = kv.apps().map(|(_, version)| version).collect();
        self.bodies.clear_but(&versions);
    }

    /// As [`Answers::take`].
    ///
    /// # Errors
    ///
    /// As [`Answers::take`].
    pub(crate) fn answered(
        &mut self,
        on: (&KvState, Deadline),
        member: NodeId,
        answer: &[u8],
    ) -> Result<(), Disallowed> {
        self.answers.take(on, member, answer)
    }

    /// Writes them as [`Bodies::cut`] and [`Answers::cut`] do, one after
    /// the other.
    ///
    /// # Errors
    ///
    /// As those.
    pub(crate) fn cut(&mut self, out: &mut Vec<u8>) -> io::Result<Vec<Piece>> {
        let mut pieces = self.bodies.cut(out)?;
        pieces.extend(self.answers.cut(out)?);
        Ok(pieces)
    }

    /// Reads what [`Apps::cut`] wrote.
    ///
    /// # Errors
    ///
    /// As [`Bodies::decode`] and [`Answers::decode`].
    pub(crate) fn decode<'c>(
        reader: &mut Reader<'_>,
        chunks: &mut impl Iterator<Item = &'c [u8]>,
    ) -> Result<Self, DecodeError> {
        Ok(Self {
            bodies: Bodies::decode(reader, chunks)?,
            answers: Answers::decode(reader, chunks)?,
            burned: Burned::new(),
            posts: Posts::new(),
        })
    }
}
