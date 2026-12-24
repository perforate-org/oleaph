//! What the ledger of a shard keeps for its apps, beside their keys: their
//! bodies, what the members say the web answered them, and the fuel they
//! burned and what they published at the height it applies.

use std::io;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;
use oleaph_shard::{Applied, Shard};
use oleaph_storage::{
    Abort, AppName, Command, Deadline, FieldedState, MessageId, OutcallId, Published, Request,
    Unhanded, Way,
};

use super::Disallowed;
use super::calls::Burned;
use crate::committee::Committee;
use crate::replica::imports::moment;
use crate::replica::pieces::Piece;
use crate::replica::terms::Terms;
use crate::view::{Height, Time};

use self::answers::Answers;
pub use self::answers::Turn;
pub(crate) use self::answers::{given, statement};
use self::bodies::Bodies;
use self::errands::Errands;
pub(crate) use self::errands::Spent;
pub use self::letters::Letter;
use self::letters::Letters;
pub(crate) use self::letters::{Brought, Carried, Incoming};
pub use self::posts::Posted;
use self::posts::Posts;

mod answers;
mod bodies;
mod errands;
mod letters;
mod posts;

/// What a ledger keeps for its apps.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Apps {
    bodies: Bodies,
    answers: Answers,
    letters: Letters,
    burned: Burned,
    posts: Posts,
}

impl Apps {
    /// None.
    pub(crate) const fn new() -> Self {
        Self {
            bodies: Bodies::new(),
            answers: Answers::new(),
            letters: Letters::new(),
            burned: Burned::new(),
            posts: Posts::new(),
        }
    }

    /// What a shard split off this one's keeps for the same apps: their
    /// bodies, and what messages came to, as it holds the keys of some. The
    /// members send the requests that went with it again.
    pub(crate) fn split_off(&self) -> Self {
        Self {
            bodies: self.bodies.split_off(),
            letters: self.letters.clone(),
            ..Self::new()
        }
    }

    /// Takes over what `other`, of a shard whose keys came here, keeps for the
    /// same apps.
    pub(crate) fn join(&mut self, other: &Self) {
        self.bodies.join(other.bodies.split_off());
        self.letters.join(&other.letters);
    }

    /// Starts a height at `now`, on `kv`: drops what nothing awaits any
    /// more, and gives the calls the height's fuel. Tells which messages
    /// it forgot what they came to.
    pub(crate) fn advance(&mut self, kv: &FieldedState, now: Time) -> Vec<MessageId> {
        self.bodies.advance(now);
        self.answers.clear_but(kv);
        self.burned = Burned::new();
        self.posts = Posts::new();
        self.letters.advance(moment(now))
    }

    /// What `carried`, a [`Carried`] as it encodes, brings the shard, as
    /// [`Letters::read`].
    ///
    /// # Errors
    ///
    /// Why it brings nothing.
    pub(crate) fn brought(
        &self,
        on: (&Shard, &Terms, &FieldedState),
        carried: &[u8],
    ) -> Result<Brought, Disallowed> {
        let carried = Carried::decode(carried).map_err(|_| Disallowed::new("not a proof"))?;
        self.letters.read(&carried, on)
    }

    /// As [`Letters::keep`].
    pub(crate) fn came(
        &mut self,
        incoming: Incoming,
        applied: Option<Applied>,
        now: Deadline,
    ) -> bool {
        self.letters.keep(incoming, applied, now)
    }

    /// What message `id` came to, as its leaf holds it.
    pub(crate) fn came_to(&self, id: MessageId) -> Option<Vec<u8>> {
        self.letters.content(id)
    }

    /// What each message came to, as its leaf holds it.
    pub(crate) fn all_came_to(&self) -> impl Iterator<Item = (MessageId, Vec<u8>)> + '_ {
        self.letters.contents()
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

    /// Why `command` is not for now, if it is not: the calls before it
    /// burned all this height may, or it gives away keys the shard still
    /// keeps what a message came to for ([`Letters::is_for`]).
    pub(crate) fn holds_back(&self, command: &Command) -> Option<Abort> {
        if self.burned.holds_back(command) {
            return Some(Abort::Crowded);
        }
        let Command::Prepare(prepare) = command else {
            return None;
        };
        let handing = prepare.part().hands()?;
        let gives = handing.way() == Way::Give && self.letters.is_for(handing.span());
        gives.then(|| Unhanded::Busy.into())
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
        state: (&Shard, &Terms, &FieldedState),
        committee: &Committee,
        now: Deadline,
    ) -> Errands {
        errands::due(state, (&self.answers, committee), now)
    }

    /// The first moment there is something in [`Apps::errands`].
    pub(crate) fn errand(
        &self,
        state: (&Shard, &Terms, &FieldedState),
        committee: &Committee,
    ) -> Option<Deadline> {
        errands::next(state, (&self.answers, committee))
    }

    /// As [`letters::letters`].
    pub(crate) fn letters(
        (shard, terms, kv): (&Shard, &Terms, &FieldedState),
        sitting: (NodeId, &Committee),
    ) -> Vec<Letter> {
        letters::letters(kv, (shard, terms), sitting)
    }

    /// The requests to the web `member` of `committee` is to send for
    /// them, and when.
    pub(crate) fn requests(
        &self,
        kv: &FieldedState,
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
    pub(crate) fn installed(&mut self, kv: &FieldedState) {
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
        on: (&FieldedState, Deadline),
        member: NodeId,
        answer: &[u8],
    ) -> Result<(), Disallowed> {
        self.answers.take(on, member, answer)
    }

    /// Writes them as [`Bodies::cut`], [`Answers::cut`] and
    /// [`Letters::cut`] do, one after the other.
    ///
    /// # Errors
    ///
    /// As those.
    pub(crate) fn cut(&mut self, out: &mut Vec<u8>) -> io::Result<Vec<Piece>> {
        let mut pieces = self.bodies.cut(out)?;
        pieces.extend(self.answers.cut(out)?);
        pieces.extend(self.letters.cut(out)?);
        Ok(pieces)
    }

    /// Reads what [`Apps::cut`] wrote.
    ///
    /// # Errors
    ///
    /// As [`Bodies::decode`], [`Answers::decode`] and
    /// [`Letters::decode`].
    pub(crate) fn decode<'c>(
        reader: &mut Reader<'_>,
        chunks: &mut impl Iterator<Item = &'c [u8]>,
    ) -> Result<Self, DecodeError> {
        Ok(Self {
            bodies: Bodies::decode(reader, chunks)?,
            answers: Answers::decode(reader, chunks)?,
            letters: Letters::decode(reader, chunks)?,
            burned: Burned::new(),
            posts: Posts::new(),
        })
    }
}
