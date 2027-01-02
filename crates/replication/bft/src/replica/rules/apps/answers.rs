//! What the web answered the requests of a shard's apps, as the members
//! of its committee say.
//!
//! No member may be trusted to say alone what a server answered. As on the
//! Internet Computer, several send the request, and the app is handed what
//! enough of them were answered alike: one more than the committee's
//! faults, so that an honest one is among them. Those many send it at
//! first; the others only once these did not agree, or kept silent, so
//! that a server is asked no more often than it must be. Each gives its
//! answer to the shard in a command it signs, and every member counts them
//! as it applies the heights, so that all hand on the same at the same
//! height.
//!
//! The apps of a space that shares the shard ask as those of the shard do, but
//! keep what they asked for among the space's keys ([`Inquiry`]), and calls that
//! await an answer as they run are kept apart ([`Unfinished`](super::unfinished::Unfinished)), so an answer says
//! to which [`Question`] it is.
//!
//! When no answer can reach that many any more, or none did for
//! [`WAITS`], the app is told that the members were not answered alike.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::num::NonZeroUsize;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::NodeId;
use oleaph_crypto::to_hex;
use oleaph_shard::ShardId;
use oleaph_storage::{
    Deadline, Destinations, Digest, Fetched, FieldedState, Inquiry, OutcallId, Outcalled,
    Recipient, Request, Unanswered, WriteBatch,
};

use super::super::Disallowed;
use super::super::shared::Tenant;
use super::Sitting;
use crate::committee::{Committee, Domain};
use crate::replica::pieces::{Handed, Piece};
use crate::wire::{put_count, put_node, read_count, read_node};

/// What a member's signature on an answer is over, after the domain.
const ANSWER: &[u8] = b"oleaph-outcall answer";

/// The most bytes an answer holds, encoded: every member that sends the
/// request puts its own through the shard's blocks.
const MOST: usize = 1_048_576;

/// How long after the first answer to a request the others may come.
const WAITS: Duration = Duration::from_secs(30);

/// Which request to the web of an app of a shard an answer is to.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Question {
    asker: Asker,
    id: OutcallId,
}

/// Where it is kept that an app asked something.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Asker {
    /// In the shard's outbox, of an app of its own.
    Outbox,
    /// Under this key, of an app of a space that shares the shard.
    Space(Vec<u8>),
    /// With the call that awaits the answer, of an app of this space, if it
    /// shares the shard. The server is told this name.
    Call(Option<Tenant>, String),
}

/// The tags of an [`Asker`].
const OUTBOX: u8 = 0;
const SPACE: u8 = 1;
const CALL: u8 = 2;

impl Asker {
    /// Appends `0`, `1 | key`, or `2 | name | tenant u64*`: the key and the name
    /// length prefixed, and `0` or `1` before the tenant.
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Outbox => {
                out.push(OUTBOX);
                Ok(())
            }
            Self::Space(key) => {
                out.push(SPACE);
                put_bytes(out, key)
            }
            Self::Call(tenant, name) => {
                out.push(CALL);
                put_bytes(out, name.as_bytes())?;
                out.push(u8::from(tenant.is_some()));
                if let Some(tenant) = tenant {
                    out.extend_from_slice(&tenant.get().to_le_bytes());
                }
                Ok(())
            }
        }
    }

    /// Reads what [`Asker::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            OUTBOX => Ok(Self::Outbox),
            SPACE => Ok(Self::Space(reader.bytes()?.to_vec())),
            CALL => {
                let name = String::from_utf8(reader.bytes()?.to_vec());
                let name = name.map_err(|_| DecodeError::Invalid)?;
                let tenant = match reader.read::<u8>()? {
                    0 => None,
                    1 => Some(Tenant::new(reader.read()?)),
                    other => return Err(DecodeError::Tag(other)),
                };
                Ok(Self::Call(tenant, name))
            }
            other => Err(DecodeError::Tag(other)),
        }
    }
}

impl Question {
    /// The outcall `id` of an app of the shard's own.
    #[must_use]
    pub const fn of_shard(id: OutcallId) -> Self {
        Self {
            asker: Asker::Outbox,
            id,
        }
    }

    /// The outcall `id` of a call that stopped for the answer, of an app of
    /// this space, if it shares the shard: a server is told that it is called
    /// `name`.
    pub(super) fn of_call((tenant, name): (Option<Tenant>, String), id: OutcallId) -> Self {
        Self {
            asker: Asker::Call(tenant, name),
            id,
        }
    }

    /// That it has no answer, for `why`.
    pub(super) fn untold(&self, why: Unanswered) -> Outcalled {
        Outcalled::new(self.id, Err(why))
    }

    /// `inquiry`, of an app of a space.
    pub(super) fn of_space(inquiry: &Inquiry) -> Self {
        Self {
            asker: Asker::Space(inquiry.key().to_vec()),
            id: inquiry.id(),
        }
    }

    /// The space of the app, if it shares the shard.
    #[must_use]
    pub fn tenant(&self) -> Option<Tenant> {
        match &self.asker {
            Asker::Outbox => None,
            Asker::Space(key) => Tenant::split(key).map(|(tenant, _own)| tenant),
            Asker::Call(tenant, _) => *tenant,
        }
    }

    /// The places that whoever asked may call, as `kv` has it: none if they
    /// cannot be read.
    pub(crate) fn destinations(&self, kv: &FieldedState) -> Destinations {
        let Some(tenant) = self.tenant() else {
            return kv.destinations().clone();
        };
        let installed = kv.installed(&tenant.prefix());
        let of = installed.map(|installed| installed.destinations().clone());
        of.unwrap_or_default()
    }

    /// What a server is told that an app of `shard` asks, whichever member
    /// sends it, and however often: no other request has it. One of a space
    /// has it on every shard that the space goes to.
    #[must_use]
    pub fn name(&self, shard: ShardId) -> String {
        match &self.asker {
            Asker::Outbox => format!("{}-{}", shard.get(), self.id),
            Asker::Space(key) => to_hex(Digest::component(key).bytes()),
            Asker::Call(_, name) => name.clone(),
        }
    }

    /// Whether it is kept among the keys of a space.
    const fn is_of_space(&self) -> bool {
        matches!(self.asker, Asker::Space(_))
    }

    /// The request in `kv` that a space's app awaits the answer to, if it is
    /// this one.
    fn inquiry(&self, kv: &FieldedState) -> Option<Inquiry> {
        let Asker::Space(key) = &self.asker else {
            return None;
        };
        let area = self.tenant()?.prefix();
        // A member that cannot read its keys stops at what it applies next.
        let inquiry = kv.request(&area, key).ok()??;
        (inquiry.id() == self.id).then_some(inquiry)
    }

    /// Whether an app of `kv` awaits the answer, or a call that is not done does,
    /// as `calls` says.
    fn is_open(&self, kv: &FieldedState, calls: impl Fn(&Self) -> bool) -> bool {
        match self.asker {
            Asker::Outbox => requests(kv).any(|(awaited, _)| awaited == self.id),
            Asker::Space(_) => self.inquiry(kv).is_some(),
            Asker::Call(..) => calls(self),
        }
    }
}

/// What a member of a committee signs in `domain` to say that `answer`, as
/// [`given`] makes it, is what came back.
pub(crate) fn statement(answer: &[u8], domain: Domain) -> Vec<u8> {
    [domain.as_bytes().as_slice(), ANSWER, answer].concat()
}

/// What a member gives that was answered so much of `question`:
/// `asker | outcalled`, as [`Asker::encode`] says, and [`Unanswered::TooLarge`] in its place when that is more than
/// [`MOST`] bytes.
pub(crate) fn given(question: &Question, fetched: Fetched) -> Vec<u8> {
    let encoded = |answer| encoded(question, &Outcalled::new(question.id, answer));
    encoded(fetched)
        .filter(|bytes| bytes.len() <= MOST)
        .or_else(|| encoded(Err(Unanswered::TooLarge)))
        .unwrap_or_default()
}

/// `outcalled`, the answer to `question`, as [`given`] says; `None` when it is
/// too long to write.
fn encoded(question: &Question, outcalled: &Outcalled) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    question.asker.encode(&mut bytes).ok()?;
    outcalled.encode(&mut bytes).ok().map(|()| bytes)
}

/// `outcalled` as it encodes, for a chunk of its own.
pub(super) fn whole(outcalled: &Outcalled) -> Vec<u8> {
    let mut bytes = Vec::new();
    // One that did not encode could not have been given.
    let _encoded = outcalled.encode(&mut bytes);
    bytes
}

/// The requests to the web the shard's own apps of `kv` await answers to.
pub(super) fn requests(kv: &FieldedState) -> impl Iterator<Item = (OutcallId, Request)> + '_ {
    kv.outbox()
        .filter_map(|(id, sent)| match sent.outcall().sending(Deadline::MAX)? {
            Recipient::Web(request) => Some((id, request)),
            Recipient::App(_) | Recipient::Later(_) | _ => None,
        })
}

/// When a member is to send a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Turn {
    /// At once: it is among the first, or the first did not agree.
    Now,
    /// Only if the first take long.
    Later,
    /// Only if this many others, each of whom would do it alone, take long.
    After(NonZeroUsize),
}

impl Turn {
    /// The turn of a member with `place` others before it at what one does
    /// alone.
    pub(super) const fn alone(place: usize) -> Self {
        match NonZeroUsize::new(place) {
            Some(before) => Self::After(before),
            None => Self::Now,
        }
    }
}

/// One of the answers to a request.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Held {
    question: Question,
    outcalled: Outcalled,
    handed: Handed,
}

impl Held {
    /// The answer `bytes` hold, and its digest.
    fn read(bytes: &[u8]) -> Result<(Digest, Self), DecodeError> {
        let mut reader = Reader::new(bytes);
        let asker = Asker::decode(&mut reader)?;
        let outcalled = Outcalled::decode(&mut reader)?;
        reader.finish()?;
        let held = Self {
            question: Question {
                asker,
                id: outcalled.id(),
            },
            outcalled,
            handed: Handed::default(),
        };
        Ok((Digest::component(bytes), held))
    }

    /// Its chunk, for a checkpoint.
    fn cut(&mut self) -> Piece {
        self.handed
            .cut(|| encoded(&self.question, &self.outcalled).unwrap_or_default())
    }
}

/// The answers the members gave to one request.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Tally {
    /// Until when the others may come.
    until: Deadline,
    /// Whose answer is which.
    given: BTreeMap<NodeId, Digest>,
    held: BTreeMap<Digest, Held>,
}

impl Tally {
    /// The answer of enough members of `committee`, or that there will be
    /// none; `None` while there may be one at `now`.
    fn verdict(&self, id: OutcallId, committee: &Committee, now: Deadline) -> Option<Outcalled> {
        let mut alike: BTreeMap<Digest, usize> = BTreeMap::new();
        let mut silent = 0_usize;
        for member in committee.members() {
            if let Some(answer) = self.given.get(&member) {
                let count = alike.entry(*answer).or_default();
                *count = count.saturating_add(1);
            } else {
                silent = silent.saturating_add(1);
            }
        }
        let most = alike.into_iter().max_by_key(|(_, count)| *count);
        let (answer, count) = most.map_or((None, 0), |(answer, count)| (Some(answer), count));
        if count > committee.faults() {
            return self.held.get(&answer?).map(|held| held.outcalled.clone());
        }
        let hopeless = count.saturating_add(silent) <= committee.faults();
        (hopeless || self.until <= now).then(|| Outcalled::new(id, Err(Unanswered::Disagreed)))
    }

    /// Reads the tally of one request, and which that is, as
    /// [`Answers::cut`] wrote them.
    fn decode<'c>(
        reader: &mut Reader<'_>,
        chunks: &mut impl Iterator<Item = &'c [u8]>,
    ) -> Result<(Question, Self), DecodeError> {
        let until = Deadline::from_nanos(reader.read()?);
        let count = read_count(reader)?;
        // Which of the answers each member gave, by its place.
        let mut which = Vec::new();
        for _ in 0..read_count(reader)? {
            let member = read_node(reader)?;
            let place = usize::try_from(read_count(reader)?);
            which.push((member, place.map_err(|_| DecodeError::Invalid)?));
        }
        let mut about = None;
        let mut held: BTreeMap<Digest, Held> = BTreeMap::new();
        for _ in 0..count {
            let bytes = chunks.next().ok_or(DecodeError::Truncated)?;
            let (digest, answer) = Held::read(bytes)?;
            let in_order = held.last_key_value().is_none_or(|(last, _)| *last < digest);
            if !in_order
                || about
                    .replace(answer.question.clone())
                    .is_some_and(|other| other != answer.question)
            {
                return Err(DecodeError::Invalid);
            }
            let _none = held.insert(digest, answer);
        }
        let given = which
            .into_iter()
            .map(|(member, at)| Some((member, *held.keys().nth(at)?)))
            .collect::<Option<BTreeMap<_, _>>>()
            .ok_or(DecodeError::Invalid)?;
        let question = about.ok_or(DecodeError::Invalid)?;
        Ok((question, Self { until, given, held }))
    }
}

/// The answers the members gave to the requests a shard's apps await.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Answers(BTreeMap<Question, Tally>);

impl Answers {
    /// None.
    pub(super) const fn new() -> Self {
        Self(BTreeMap::new())
    }

    /// Drops the answers to the requests that no app of `kv` awaits, and no call
    /// that is not done, as `calls` says.
    pub(super) fn clear_but(&mut self, kv: &FieldedState, calls: impl Fn(&Question) -> bool) {
        if self.0.is_empty() {
            return;
        }
        let awaited: BTreeSet<OutcallId> = kv.outbox().map(|(id, _)| id).collect();
        self.0.retain(|question, _| {
            if question.asker == Asker::Outbox {
                awaited.contains(&question.id)
            } else {
                question.is_open(kv, &calls)
            }
        });
    }

    /// Takes the answer `bytes` that `member` gave at `now` to a request
    /// an app of `kv` awaits, or a call that is not done, as `calls` says, and returns
    /// its space, if that shares the shard.
    ///
    /// # Errors
    ///
    /// Why it does not count. Nothing changed then.
    pub(super) fn take(
        &mut self,
        (kv, now, calls): (&FieldedState, Deadline, impl Fn(&Question) -> bool),
        member: NodeId,
        bytes: &[u8],
    ) -> Result<Option<Tenant>, Disallowed> {
        if bytes.len() > MOST {
            return Err(Disallowed::new(format_args!(
                "an answer holds {MOST} bytes at most"
            )));
        }
        let (digest, held) = Held::read(bytes).map_err(|_| Disallowed::new("not an answer"))?;
        let question = held.question.clone();
        if !question.is_open(kv, calls) {
            return Err(Disallowed::new("no app awaits the answer"));
        }
        let tenant = question.tenant();
        let tally = self.0.entry(question).or_insert_with(|| Tally {
            until: now.after(WAITS),
            given: BTreeMap::new(),
            held: BTreeMap::new(),
        });
        if tally.given.contains_key(&member) {
            return Err(Disallowed::new("the member answered already"));
        }
        let _first = tally.given.insert(member, digest);
        let _held = tally.held.entry(digest).or_insert(held);
        Ok(tenant)
    }

    /// What the app that asked `question` is told at `now`, by the members of
    /// `committee`; `None` while it waits.
    pub(super) fn verdict(
        &self,
        question: &Question,
        committee: &Committee,
        now: Deadline,
    ) -> Option<Outcalled> {
        let tally = self.0.get(question)?;
        tally.verdict(question.id, committee, now)
    }

    /// Takes off the answers that the apps of the spaces of `kv` are told at
    /// `now`, by the members of `committee`: what has the shard do so, each.
    pub(super) fn land(
        &mut self,
        kv: &FieldedState,
        committee: &Committee,
        now: Deadline,
    ) -> Vec<WriteBatch> {
        let theirs = self.0.iter().filter(|(question, _)| question.is_of_space());
        let landed = theirs.filter_map(|(question, tally)| {
            let outcalled = tally.verdict(question.id, committee, now)?;
            Some((question.clone(), outcalled))
        });
        let landed: BTreeMap<_, _> = landed.collect();
        self.0.retain(|question, _| !landed.contains_key(question));
        let told = landed.iter().filter_map(|(question, outcalled)| {
            question.inquiry(kv)?.answered(outcalled, now).ok()
        });
        told.collect()
    }

    /// When there is something to [land](Answers::land) next.
    pub(super) fn landing(&self, committee: &Committee) -> Option<Deadline> {
        let theirs = self.0.keys().filter(|question| question.is_of_space());
        theirs
            .filter_map(|question| self.decided(question, committee))
            .min()
    }

    /// From when on there is a verdict on `question` whoever else answers;
    /// `None` while no one answered.
    pub(super) fn decided(&self, question: &Question, committee: &Committee) -> Option<Deadline> {
        let tally = self.0.get(question)?;
        let start = Deadline::ZERO;
        let already = tally.verdict(question.id, committee, start).is_some();
        Some(if already { start } else { tally.until })
    }

    /// When the member `sitting` is to send the request of `question`; `None`
    /// when it need not, having answered, or as the answer stands.
    pub(super) fn turn(&self, question: &Question, sitting: Sitting<'_>) -> Option<Turn> {
        let (member, committee) = (sitting.member(), sitting.committee());
        let tally = self.0.get(question);
        let answered = tally.is_some_and(|tally| tally.given.contains_key(&member));
        if answered || self.decided(question, committee) == Some(Deadline::ZERO) {
            return None;
        }
        let (at, _) = question.id.parts();
        let place = sitting.place(at.get())?;
        let came = tally.map_or(0, |tally| tally.given.len());
        let faults = committee.faults();
        Some(if place <= faults || came > faults {
            Turn::Now
        } else {
            Turn::Later
        })
    }

    /// Writes `count u32 | (until u64 | held u32 | count u32 | (member u64
    /// | which u32)*)*`: how many answers to each request there are, and
    /// which of them each member gave. The answers come back to go apart,
    /// a chunk each.
    ///
    /// # Errors
    ///
    /// When there are more than a `u32` counts.
    pub(super) fn cut(&mut self, out: &mut Vec<u8>) -> io::Result<Vec<Piece>> {
        put_count(out, self.0.len())?;
        for tally in self.0.values() {
            out.extend_from_slice(&tally.until.nanos().to_le_bytes());
            put_count(out, tally.held.len())?;
            put_count(out, tally.given.len())?;
            for (member, answer) in &tally.given {
                put_node(out, *member)?;
                put_count(out, tally.held.range(..answer).count())?;
            }
        }
        let held = self
            .0
            .values_mut()
            .flat_map(|tally| tally.held.values_mut());
        Ok(held.map(Held::cut).collect())
    }

    /// Reads what [`Answers::cut`] wrote off `reader`, taking each answer
    /// from `chunks` in turn.
    ///
    /// # Errors
    ///
    /// When a chunk is missing, or they are not as [`Answers::cut`] puts
    /// them.
    pub(super) fn decode<'c>(
        reader: &mut Reader<'_>,
        chunks: &mut impl Iterator<Item = &'c [u8]>,
    ) -> Result<Self, DecodeError> {
        let mut answers = Self::default();
        for _ in 0..read_count(reader)? {
            let (question, tally) = Tally::decode(reader, chunks)?;
            let last = answers.0.last_key_value();
            if last.is_some_and(|(last, _)| *last >= question) {
                return Err(DecodeError::Invalid);
            }
            let _none = answers.0.insert(question, tally);
        }
        Ok(answers)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_codec::Reader;
    use oleaph_consensus::NodeId;
    use oleaph_shard::{ShardId, ShardState};
    use oleaph_storage::{
        Call, Command, Deadline, OutcallId, Outcalled, Request, Response, Unanswered, Version,
    };

    use super::{Answers, MOST, Question, Turn, given, requests, statement};
    use crate::committee::Endorsement;
    use crate::fixture::{DOMAIN, Tick, committee, key, tick, vouchers};
    use crate::order::Order;
    use crate::replica::ledger::{Ledger, Settled};
    use crate::replica::pieces::Piece;
    use crate::replica::rules::fixture::{installed, seated, shop};
    use crate::view::Time;

    /// A ledger whose app awaits the answer to the request it returns.
    fn asking() -> (Ledger, OutcallId) {
        let mut ledger = installed();
        let call = Call::app(shop(), b"fetch".to_vec(), Vec::new(), Vec::new());
        let _asked = ledger.apply(&tick(1, vec![Command::Call(call)]), &vouchers());
        let id = requests(ledger.kv()).next().unwrap().0;
        assert_eq!(id, OutcallId::new(Version::new(2), 0));
        (ledger, id)
    }

    fn ok(id: OutcallId, body: &str) -> Vec<u8> {
        let response = Response::new(200, Vec::new(), body.as_bytes().to_vec());
        given(&Question::of_shard(id), Ok(response))
    }

    fn at(millis: u64) -> Time {
        Time::new(millis.saturating_mul(1_000_000))
    }

    /// What becomes of `answer`, which `signer` signs as `node`'s, at `millis`.
    fn answered(
        ledger: &mut Ledger,
        millis: u64,
        (node, signer): (u64, u64),
        answer: &[u8],
    ) -> Settled {
        let signature = key(signer).sign(&statement(answer, DOMAIN));
        let by = Endorsement::new(NodeId::new(node), signature);
        let order = Order::Answer(answer.to_vec(), by).encode();
        let mut settled = ledger.apply(&Tick::at(at(millis), vec![order]), &vouchers());
        settled.pop().unwrap()
    }

    /// What the app was told, if it was.
    fn told(ledger: &Ledger) -> Option<Vec<u8>> {
        let said = ledger.kv().get(b"app/shop/said").unwrap();
        said.map(std::borrow::Cow::into_owned)
    }

    /// What the app is told when it got no answer for `why`.
    fn untold(id: OutcallId, why: Unanswered) -> Vec<u8> {
        let (mut ledger, asked) = asking();
        assert_eq!(asked, id);
        for node in [1, 2] {
            let answer = given(&Question::of_shard(id), Err(why));
            assert_eq!(
                answered(&mut ledger, 1, (node, node), &answer),
                Settled::Answered
            );
        }
        told(&ledger).unwrap()
    }

    //= docs/apps.md#take-the-answer-in-another-call
    //# the app gets the response that `f + 1` of them agree on
    #[test]
    fn an_app_is_told_what_one_more_than_the_faults_say_alike() {
        let (mut ledger, id) = asking();
        let mut say = |node, body| answered(&mut ledger, 1, (node, node), &ok(id, body));
        assert_eq!(say(3, "lie"), Settled::Answered);
        assert_eq!(say(1, "42"), Settled::Answered);
        assert_eq!(told(&ledger), None, "one each");
        let mut another = ledger.clone();
        let _second = answered(&mut another, 1, (4, 4), &ok(id, "42"));
        let _again = answered(&mut ledger, 1, (4, 4), &ok(id, "42"));
        assert_eq!(another, ledger, "every member's");
        let said = told(&ledger).unwrap();
        assert!(said.windows(2).any(|part| part == b"42"), "{said:?}");
        assert_eq!(requests(ledger.kv()).count(), 0, "awaited no more");
        let late = answered(&mut ledger, 1, (2, 2), &ok(id, "42"));
        assert!(matches!(late, Settled::Disallowed(_)), "{late:?}");
    }

    #[test]
    fn an_answer_counts_once_and_only_a_member_s_own() {
        let (mut ledger, id) = asking();
        let answer = ok(id, "42");
        let forged = answered(&mut ledger, 1, (1, 2), &answer);
        assert!(matches!(forged, Settled::Refused(_)), "{forged:?}");
        let stranger = answered(&mut ledger, 1, (7, 7), &answer);
        assert!(matches!(stranger, Settled::Refused(_)), "{stranger:?}");
        assert_eq!(answered(&mut ledger, 1, (1, 1), &answer), Settled::Answered);
        let mut refused = |given: &[u8], node, word: &str| {
            let settled = answered(&mut ledger, 1, (node, node), given);
            let why = format!("{settled:?}");
            assert!(matches!(settled, Settled::Disallowed(_)), "{why}");
            assert!(why.contains(word), "{why}");
        };
        refused(&answer, 1, "already");
        refused(&ok(OutcallId::new(Version::new(9), 0), "42"), 2, "awaits");
        refused(b"garbage", 2, "not an answer");
        let trailing = [answer.as_slice(), b"x"].concat();
        refused(&trailing, 2, "not an answer");
        refused(&vec![0; MOST.saturating_add(1)], 2, "at most");
        assert_eq!(told(&ledger), None);
    }

    #[test]
    fn an_app_is_told_at_once_when_no_answer_can_reach_enough() {
        let (mut ledger, id) = asking();
        for (node, body) in [(1, "a"), (2, "b"), (3, "c")] {
            let _said = answered(&mut ledger, 1, (node, node), &ok(id, body));
            assert_eq!(told(&ledger), None, "{node}: the next may agree");
        }
        let _last = answered(&mut ledger, 1, (4, 4), &ok(id, "d"));
        assert_eq!(told(&ledger), Some(untold(id, Unanswered::Disagreed)));
    }

    //= docs/apps.md#take-the-answer-in-another-call
    //# or `Disagreed` after 30 seconds
    #[test]
    fn an_app_waits_for_the_silent_only_so_long() {
        let (mut ledger, id) = asking();
        assert_eq!(ledger.errand(&committee()), None, "no one answered");
        let _first = answered(&mut ledger, 5, (1, 1), &ok(id, "42"));
        let until = Deadline::from_millis(5).after(Duration::from_secs(30));
        assert_eq!(ledger.errand(&committee()), Some(until));
        let _none = ledger.apply(&Tick::at(Time::at(until.before()), Vec::new()), &vouchers());
        assert_eq!(told(&ledger), None);
        let _late = ledger.apply(&Tick::at(Time::at(until), Vec::new()), &vouchers());
        assert_eq!(told(&ledger), Some(untold(id, Unanswered::Disagreed)));
        assert_eq!(ledger.errand(&committee()), None);
    }

    /// When the member that is to send `asked` sends the request of outcall `id`.
    fn turn(asked: &[(Question, Request, Turn)], id: OutcallId) -> Option<Turn> {
        let (about, _, turn) = asked.first()?;
        assert_eq!(*about, Question::of_shard(id));
        Some(*turn)
    }

    #[test]
    fn as_many_send_at_first_as_need_agree_and_the_rest_when_they_do_not() {
        let (mut ledger, id) = asking();
        let turns = |on: &Ledger| -> Vec<Option<Turn>> {
            let asked = (1..=4).map(|node| seated(node, |sitting| on.requests(sitting)));
            asked.map(|asked| turn(&asked, id)).collect()
        };
        // The request of version 2 begins with the third member.
        let (now, later) = (Some(Turn::Now), Some(Turn::Later));
        assert_eq!(turns(&ledger), [later, later, now, now]);
        assert!(seated(7, |sitting| ledger.requests(sitting)).is_empty());
        let _said = answered(&mut ledger, 1, (3, 3), &ok(id, "a"));
        assert_eq!(turns(&ledger), [later, later, None, now]);
        let _other = answered(&mut ledger, 1, (4, 4), &ok(id, "b"));
        assert_eq!(turns(&ledger), [now, now, None, None], "they did not agree");
    }

    #[test]
    fn an_answer_too_long_is_given_as_too_large() {
        let id = OutcallId::new(Version::new(2), 0);
        let long = "x".repeat(MOST);
        // It is to an app of the shard's own.
        let mut short = vec![0];
        let too_large = Outcalled::new(id, Err(Unanswered::TooLarge));
        too_large.encode(&mut short).unwrap();
        assert_eq!(
            given(&Question::of_shard(id), Err(Unanswered::TooLarge)),
            short
        );
        assert_eq!(ok(id, &long), short);
        // The body fills what the rest of the answer leaves.
        let rest = ok(id, "").len();
        let most = "x".repeat(MOST.saturating_sub(rest));
        assert_eq!(ok(id, &most).len(), MOST);
    }

    #[test]
    fn an_answer_holds_as_many_bytes_as_it_may() {
        let (ledger, id) = asking();
        let rest = ok(id, "").len();
        let most = ok(id, &"x".repeat(MOST.saturating_sub(rest)));
        assert_eq!(most.len(), MOST);
        let on = (ledger.kv(), Deadline::from_millis(7), |_: &Question| false);
        let taken = Answers::new().take(on, NodeId::new(1), &most);
        assert_eq!(taken, Ok(None));
    }

    #[test]
    fn a_statement_is_of_its_answer_in_its_domain() {
        let one = statement(b"one", DOMAIN);
        assert_ne!(one, statement(b"two", DOMAIN));
        let elsewhere = crate::committee::Domain::new([9; 32]);
        assert_ne!(one, statement(b"one", elsewhere));
    }

    #[test]
    fn a_ledger_resumes_with_the_answers_it_was_given() {
        let (mut ledger, id) = asking();
        let first = answered(&mut ledger, 1, (1, 1), &ok(id, "42"));
        assert_eq!(first, Settled::Answered);
        let mut resumed = Ledger::new(ShardState::default())
            .resume(ledger.encoded().stored(ledger.height()))
            .unwrap();
        assert_eq!(told(&resumed), None);
        let _second = answered(&mut resumed, 1, (2, 2), &ok(id, "42"));
        assert!(told(&resumed).is_some(), "two alike");
    }

    /// Answers of members 1 to 3 to the request `id` of `ledger`, two alike.
    fn some(ledger: &Ledger, id: OutcallId) -> Answers {
        let mut answers = Answers::default();
        for (node, body) in [(1, "b"), (2, "a"), (3, "b")] {
            let on = (ledger.kv(), Deadline::from_millis(7), |_: &Question| false);
            let taken = answers.take(on, NodeId::new(node), &ok(id, body));
            assert_eq!(taken, Ok(None));
        }
        answers
    }

    #[test]
    fn a_server_is_told_apart_what_two_shards_ask() {
        let asked = Question::of_shard(OutcallId::new(Version::new(2), 1));
        assert_eq!(asked.name(ShardId::new(7)), "7-2.1");
        assert_eq!(asked.name(ShardId::new(8)), "8-2.1");
        assert_eq!(asked.tenant(), None);
    }

    #[test]
    fn answers_come_back_as_they_were_cut() {
        let (ledger, id) = asking();
        let mut answers = some(&ledger, id);
        let kept = answers.clone();
        let mut own = Vec::new();
        let pieces = answers.cut(&mut own).unwrap();
        let chunks: Vec<Vec<u8>> = pieces.into_iter().filter_map(Piece::into_fresh).collect();
        assert_eq!(chunks.len(), 2, "each answer once");
        let decode = |head: &[u8], rest: &[Vec<u8>]| {
            let mut reader = Reader::new(head);
            let read = Answers::decode(&mut reader, &mut rest.iter().map(Vec::as_slice))?;
            reader.finish().map(|()| read)
        };
        assert_eq!(decode(&own, &chunks), Ok(kept));
        let mut turned = chunks.clone();
        turned.reverse();
        assert!(decode(&own, &turned).is_err(), "out of order");
        assert!(decode(&own, &chunks[..1]).is_err(), "one missing");
        // One request, until 7, with so many answers, of which one member gave
        // the first.
        let one_gave = |held: u32| {
            let count = |count: u32| count.to_le_bytes().to_vec();
            let (until, member) = (7_u64.to_le_bytes(), 1_u64.to_le_bytes());
            let [one, none] = [count(1), count(0)];
            [&one, &until[..], &count(held), &one, &member, &none].concat()
        };
        let twice = vec![chunks[0].clone(); 2];
        assert!(decode(&one_gave(1), &twice[..1]).is_ok());
        assert!(decode(&one_gave(2), &twice).is_err(), "one twice");
        let other = ok(OutcallId::new(Version::new(9), 0), "z");
        let mut mixed = vec![chunks[0].clone(), other];
        assert!(decode(&own, &mixed).is_err(), "of two requests");
        mixed.reverse();
        assert!(decode(&own, &mixed).is_err(), "of two requests");
        let mut again = Vec::new();
        let handed = answers.cut(&mut again).unwrap();
        assert!(handed.into_iter().all(|piece| piece.into_fresh().is_none()));
        assert_eq!(again, own);
    }

    #[test]
    fn the_answers_to_more_requests_come_back_in_order() {
        let (mut ledger, first) = asking();
        let call = Call::app(shop(), b"fetch".to_vec(), Vec::new(), Vec::new());
        let _asked = ledger.apply(&tick(2, vec![Command::Call(call)]), &vouchers());
        let second = requests(ledger.kv()).last().unwrap().0;
        assert!(first < second, "another");
        let mut answers = Answers::new();
        for id in [second, first] {
            let on = (ledger.kv(), Deadline::from_millis(7), |_: &Question| false);
            let taken = answers.take(on, NodeId::new(1), &ok(id, "a"));
            assert_eq!(taken, Ok(None));
        }
        let kept = answers.clone();
        let mut own = Vec::new();
        let pieces = answers.cut(&mut own).unwrap();
        let mut chunks: Vec<Vec<u8>> = pieces.into_iter().filter_map(Piece::into_fresh).collect();
        let decode = |rest: &[Vec<u8>]| {
            Answers::decode(&mut Reader::new(&own), &mut rest.iter().map(Vec::as_slice))
        };
        assert_eq!(decode(&chunks), Ok(kept));
        chunks.reverse();
        assert!(decode(&chunks).is_err(), "out of order");
    }

    #[test]
    fn answers_no_app_awaits_are_dropped() {
        let (ledger, id) = asking();
        let mut answers = some(&ledger, id);
        let kept = answers.clone();
        answers.clear_but(ledger.kv(), |_| false);
        assert_eq!(answers, kept);
        answers.clear_but(installed().kv(), |_| false);
        assert_eq!(answers, Answers::default());
    }
}
