//! Calls of apps that only read, as [`Call::Query`](crate::remote::Call::Query)
//! asks for them, and how apps meet the web.
//!
//! ```text
//! query = u64(at) u64(now) chance bytes(command)
//! face  = (0 procedures | 1 handler) digest bodies bytes(rules) reads
//! ready = 0 not told to prepare | 1 preparing | 2 ready | 3 unfit
//! rolled = 0 none | 1 rollout
//! ```

use std::io;
use std::sync::Arc;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::Replicated;
#[cfg(feature = "bft")]
use oleaph_crypto::Word;
use oleaph_meta::Left;
use oleaph_rates::Rules;
use oleaph_rollout::Rollout;
use oleaph_shard::{Glance, Reading};
use oleaph_storage::{
    Abort, Access, Allowance, Answers, AppName, Bodies, Body, Caller, Chance, Command, Deadline,
    Digest, Editions, Face, Graphing, KvStateOn, Language, Medium, Outcome, Pauses, Prefix,
    Readiness, Reads, Searched, Shown, Stamp, Touches, Uncatalogued, Unreadable, Unsettled,
    Version, View, Worked,
};

use super::as_of::waiting;
use super::beside::Beside;
use super::tried::{Tried, answering, logs};
use super::{failed, held_apart, told};
use crate::remote::procedure::{spelled, utf8};
use crate::remote::{ASKED, FACED, KEPT, QUERY, READIED, READINESS, ROLLED, Reply};
use crate::remote::{put_sender, read_sender};

const PROCEDURES: u8 = 0;
const HANDLER: u8 = 1;

const NONE: u8 = 0;
const SOME: u8 = 1;

const UNTOLD: u8 = 0;
const PREPARING: u8 = 1;
const READY: u8 = 2;
const UNFIT: u8 = 3;

/// How an app meets the web where it is installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Faced {
    face: Face,
    bodies: Bodies,
    limits: Rules,
    pauses: Pauses,
    reads: Reads,
    built: Option<Vec<u8>>,
}

impl Faced {
    /// An app that meets it by `face`, its requests and responses as large
    /// as `bodies` lets them be, as often as anyone likes.
    #[must_use]
    pub fn new(face: Face, bodies: Bodies) -> Self {
        Self {
            face,
            bodies,
            limits: Rules::default(),
            pauses: Pauses::NONE,
            reads: Reads::Agreed,
            built: None,
        }
    }

    /// The app that `body` is, as it says.
    #[must_use]
    pub fn read(body: Body<'_>, bodies: Bodies) -> Self {
        let limits = oleaph_storage::limits(Language::Wasm, body);
        Self {
            face: oleaph_storage::face(Language::Wasm, body),
            bodies,
            limits: match limits {
                Ok(limits) => limits,
                // Nothing runs the app here, so that nobody asks it anything.
                Err(Uncatalogued::Uninterpreted) => Rules::default(),
                Err(Uncatalogued::Unread(_) | _) => Rules::Unreadable,
            },
            pauses: Pauses::NONE,
            reads: Reads::Agreed,
            built: oleaph_storage::built(Language::Wasm, body.bytes()),
        }
    }

    /// The same, as often as `limits` let each.
    #[must_use]
    pub fn limited(self, limits: Rules) -> Self {
        Self { limits, ..self }
    }

    /// The same, but for what nobody may ask it for a while.
    #[must_use]
    pub fn paused(self, pauses: Pauses) -> Self {
        Self { pauses, ..self }
    }

    /// The same, its requests and responses as large as `bodies` lets them be.
    #[must_use]
    pub fn exchanging(self, bodies: Bodies) -> Self {
        Self { bodies, ..self }
    }

    /// The same, its calls that only read answered as `reads` says.
    #[must_use]
    pub fn read_by(self, reads: Reads) -> Self {
        Self { reads, ..self }
    }

    /// The same, that says `built` of what it was built with and from.
    #[must_use]
    pub fn made(self, built: Option<Vec<u8>>) -> Self {
        Self { built, ..self }
    }

    /// What it says it was built with and from, if it does.
    #[must_use]
    pub fn built(&self) -> Option<&[u8]> {
        self.built.as_deref()
    }

    /// How many nodes answer its calls that only read.
    #[must_use]
    pub const fn reads(&self) -> Reads {
        self.reads
    }

    /// Whether it has an HTTP handler, or procedures alone.
    #[must_use]
    pub const fn face(&self) -> Face {
        self.face
    }

    /// How large the bodies of its requests and responses may be.
    #[must_use]
    pub const fn bodies(&self) -> Bodies {
        self.bodies
    }

    /// How often each may ask it for something.
    #[must_use]
    pub const fn limits(&self) -> &Rules {
        &self.limits
    }

    /// What nobody may ask it for a while.
    #[must_use]
    pub const fn pauses(&self) -> &Pauses {
        &self.pauses
    }
}

/// A call of an app that only reads, at a version and a moment its client
/// names: so every member that has the version comes to the same reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    at: Version,
    now: Deadline,
    chance: Chance,
    call: oleaph_storage::Call,
}

impl Query {
    /// `call` at version `at`, told that it is `now`; `None` when a member
    /// would not answer it. It has to be a call of an app that only reads,
    /// made by no one, or by whoever signed the request it carries, which
    /// the member checks.
    #[must_use]
    pub fn new(at: Version, now: Deadline, call: oleaph_storage::Call) -> Option<Self> {
        let answers = call.access() == Access::Read
            && is_told(&call)
            && call.app_name().is_some()
            && call.body().is_none()
            && call.cause().is_none();
        answers.then_some(Self {
            at,
            now,
            chance: Chance::Missing,
            call,
        })
    }

    /// The same, whose random values are made of `chance`, which whoever asks
    /// it may choose, as it only reads, and which is the same for every
    /// member.
    #[must_use]
    pub fn drawing_from(self, chance: Chance) -> Self {
        Self { chance, ..self }
    }

    /// The call.
    #[must_use]
    pub const fn asked(&self) -> &oleaph_storage::Call {
        &self.call
    }

    /// The word of an app that whoever makes the call shows, if they show one.
    #[cfg(feature = "bft")]
    pub(crate) fn word(&self) -> Option<&Word> {
        self.call.word()
    }

    /// The version it reads.
    #[cfg(feature = "bft")]
    pub(crate) const fn at(&self) -> Version {
        self.at
    }

    /// The query, of the app of `area`; `None` when it is of one of another
    /// already.
    #[cfg(feature = "bft")]
    pub(crate) fn within(self, area: &Prefix) -> Option<Self> {
        let Command::Call(call) = Command::Call(self.call).under(area)? else {
            return None;
        };
        Some(Self { call, ..self })
    }

    /// The area of the shard whose app it asks, if it does not one of the
    /// shard's own.
    #[cfg(feature = "bft")]
    pub(crate) fn place(&self) -> Option<&Prefix> {
        self.call.place()
    }

    /// Checks with `vouch` that whoever its call names as its caller made
    /// it, if it names one: whoever hands a member a query may name any.
    ///
    /// # Errors
    ///
    /// As `vouch` says.
    #[cfg(feature = "bft")]
    pub(crate) fn vouched<E>(
        &self,
        vouch: impl FnOnce(&oleaph_storage::Call) -> Result<(), E>,
    ) -> Result<(), E> {
        self.call.proof().map_or(Ok(()), |_| vouch(&self.call))
    }

    /// Appends the query, tagged.
    pub(in crate::remote) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.push(QUERY);
        out.extend_from_slice(&self.at.get().to_le_bytes());
        out.extend_from_slice(&self.now.nanos().to_le_bytes());
        self.chance.encode(out);
        let encoded = Command::Call(self.call.clone())
            .encode()
            .map_err(io::Error::other)?;
        put_bytes(out, encoded.payload())?;
        put_sender(out, self.call.sender());
        Ok(())
    }

    /// Reads what [`Query::encode`] wrote past its tag.
    pub(in crate::remote) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let at = Version::new(reader.read()?);
        let now = Deadline::from_nanos(reader.read()?);
        let chance = Chance::decode(reader)?;
        let Command::Call(call) = Command::decode(ASKED, reader.bytes()?)? else {
            return Err(DecodeError::Invalid);
        };
        let call = call.sent_from(read_sender(reader)?);
        let query = Self::new(at, now, call).ok_or(DecodeError::Invalid)?;
        Ok(query.drawing_from(chance))
    }

    /// The answer of `replica`: what the call comes to on its state as of
    /// the version, as a call it applied would have, unless the client's
    /// moment is far from `clock`, the replica's. It may search `index`, which
    /// the node keeps of the shard.
    pub(crate) async fn answer(
        self,
        replica: &impl Replicated,
        index: Searched,
        clock: Deadline,
    ) -> Reply {
        if !self.now.is_near(clock) {
            return Reply::Failed("the client's clock is wrong".to_owned());
        }
        let beside = Beside::of(replica, index);
        let whose = self.call.whose(replica.shard().space().get());
        let query = Arc::new(self);
        let asked = Arc::clone(&query);
        held_apart(
            (replica, whose),
            move |held| asked.call.fits(held),
            replied,
            move |state| {
                let opened = state.kv().opened(&query.call, state.shard().keys());
                // Where it awaits an answer it stops, for the members to have
                // it: a query has nobody who sends the request.
                let hearing = opened.into_owned().hearing(Answers::default());
                query.run(state, &beside, &hearing)
            },
        )
        .await
    }

    /// What `call` comes to on `state` as of the version: `None` when it asks
    /// for outcalls or publishes, which only a command does.
    fn run<M: Medium>(
        &self,
        state: Reading<'_, M>,
        beside: &Beside,
        call: &oleaph_storage::Call,
    ) -> Result<Result<Option<Outcome>, Unreadable>, M::Error> {
        let view = match state.kv().view(self.at) {
            Ok(view) => view,
            Err(unreadable) => return Ok(Err(unreadable)),
        };
        let seen = (view, Graphed::Version(self.at));
        ran((state, beside), call, seen, (self.now, self.chance)).map(Ok)
    }
}

/// What of a shard's graph a call that only reads sees.
#[derive(Debug, Clone, Copy)]
pub(super) enum Graphed {
    /// The graph as of a version.
    Version(Version),
    /// The graph as of a moment.
    Moment(Deadline),
}

impl Graphed {
    /// That of `state`.
    fn of<'s, M: Medium>(self, state: Reading<'s, M>) -> Box<dyn Graphing + Send + 's> {
        match self {
            Self::Version(at) => Box::new(state.look(at)),
            Self::Moment(moment) => Box::new(Glance::new(state, moment)),
        }
    }
}

/// What `call`, told that it is the moment of `at` or later and drawing of its chance, comes to on the keys of `view`
/// and on `graph`, both of `state`: `None` when it asks for
/// outcalls or publishes, which only a command does.
fn ran<M: Medium>(
    reading: (Reading<'_, M>, &Beside),
    call: &oleaph_storage::Call,
    seen: (View<'_, M>, Graphed),
    at: (Deadline, Chance),
) -> Result<Option<Outcome>, M::Error> {
    Ok(match read(reading, call, seen, at)? {
        Tried::Came(outcome) => Some(outcome),
        Tried::Awaits(..) => Some(Outcome::Aborted(Abort::Wanting)),
        Tried::Writes(_) => None,
    })
}

/// The same, where whoever asks sends what the call awaits the answers to.
pub(super) fn read<M: Medium>(
    (state, beside): (Reading<'_, M>, &Beside),
    call: &oleaph_storage::Call,
    (view, graph): (View<'_, M>, Graphed),
    (now, chance): (Deadline, Chance),
) -> Result<Tried, M::Error> {
    let (kv, at) = (state.kv(), view.at());
    let now = now.max(view.moment());
    let kept = match kv.resolve(call, now)? {
        Ok(kept) => answering(state, beside, kept.drawing_from(chance), call),
        Err(abort) => return Ok(Tried::Came(Outcome::Aborted(abort))),
    };
    let shelf = beside.shelf(state, (&kept, call), (at, now));
    let witness = beside.witness(shelf.as_ref());
    let (mut view, mut look) = (view.witnessed(witness), graph.of(state.witnessed(witness)));
    let kept = kept.keeping(shelf.clone().map_or_else(Worked::default, Worked::from));
    let ran = match kept.run_beside(call, now, (&mut view, look.as_mut()))? {
        Ok(ran) => ran,
        Err(abort) => return Ok(Tried::Came(Outcome::Aborted(abort))),
    };
    if let Some(wanted) = ran.wanted() {
        return Ok(Tried::awaits(kv, wanted, ran.touches()));
    }
    let (logged, burned) = (ran.logged().cloned(), ran.burned());
    let (reply, _nothing, asked, stopped) = ran.into_parts();
    Ok(match stopped {
        Some(abort) => Tried::Came(Outcome::Aborted(abort)),
        None if asked.is_empty() => {
            kv.answered((call, &kept), &reply, now);
            logs(state, call, logged);
            Tried::Came(Outcome::Called {
                at: Stamp::new(at, now),
                reply,
                burned,
            })
        }
        None => Tried::Writes(Touches::default()),
    })
}

/// The reply to a call that only reads and came to `outcome`: `None` is no
/// outcome of such a call.
fn replied(outcome: Option<Outcome>) -> Reply {
    outcome.map_or_else(
        || Reply::Failed("a call that only reads asks for nothing".to_owned()),
        Reply::Applied,
    )
}

/// The answer of `replica`, which leads its shard, to `call` of an app, which
/// only reads, as of the moment, told that it is then and drawing of the chance: when only the
/// shard's clock is short of the moment, it pledges that nothing more commits
/// by then. The call may use `beside`, which notes what it looks at.
pub(super) async fn lead(
    replica: &impl Replicated,
    beside: Beside,
    ((moment, chance), call): ((Deadline, Chance), oleaph_storage::Call),
) -> Reply {
    let call = Arc::new(call);
    let asked = |pledged| {
        let asked = ((moment, chance), Arc::clone(&call));
        as_of(replica, beside.clone(), asked, pledged)
    };
    let reply = asked(Deadline::ZERO).await;
    if !matches!(reply, Reply::Unsettled(Unsettled::Open { .. })) {
        return reply;
    }
    match replica.pledge(moment).await {
        Ok(pledged) => asked(pledged).await,
        Err(error) => failed(error),
    }
}

/// The same, of a replica that pledged that nothing more commits by `pledged`.
async fn as_of(
    replica: &impl Replicated,
    beside: Beside,
    ((moment, chance), call): ((Deadline, Chance), Arc<oleaph_storage::Call>),
    pledged: Deadline,
) -> Reply {
    let whose = call.whose(replica.shard().space().get());
    let read = replica.read_apart(whose, move |state| {
        let held = state.shard().keys();
        if !call.fits(held) {
            return Ok(Reply::Misrouted(state.shard().clone()));
        }
        let state = state.pledged(pledged);
        let view = match state.as_of(moment) {
            Ok(view) => view,
            Err(unsettled) => return Ok(waiting(state, moment, unsettled)),
        };
        let opened = state.kv().opened(&call, held);
        let seen = (view, Graphed::Moment(moment));
        ran((state, &beside), &opened, seen, (moment, chance)).map(replied)
    });
    told(read.await)
}

/// Whether `call` tells who made it, or that no one says: a caller named
/// without the request they signed is a claim no member takes.
pub(crate) fn is_told(call: &oleaph_storage::Call) -> bool {
    call.caller() == Caller::Anonymous || call.proof().is_some()
}

/// What a call of an app may use, how its reads are answered, and what nobody
/// may ask it for a while.
type Stance = (Allowance, (Reads, Pauses));

/// The versions of an app that are kept, how it stands, and what the shard has
/// left of a change of its data.
type Kept = (Editions, Stance, Left);

/// What `kv` keeps of `app`, one of those of `area` or of the shard's own; `None`
/// when none is installed.
fn kept<M: Medium>(
    kv: &KvStateOn<M>,
    area: Option<&Prefix>,
    app: &AppName,
) -> Result<Option<Kept>, M::Error> {
    let Some(area) = area else {
        let kept = kv.apps().find(|(name, _)| *name == app);
        let left = Left::of(kv.rewriting(app));
        let stance = (kv.allowance(), (kv.reads(app), kv.pauses_of(app)));
        return Ok(kept.map(|(_, kept)| (kept.clone(), stance, left)));
    };
    let installed = kv.installed(area)?;
    let kept = installed.apps().find(|(name, _)| *name == app);
    let left = Left::of(installed.rewriting(app));
    let stance = (installed.reads(app), installed.pauses_of(app));
    let stance = (installed.allowance(), stance);
    Ok(kept.map(|(_, kept)| (kept.clone(), stance, left)))
}

/// The answer of `replica` to how the version `shown` of an app of `area`, or
/// of its shard's own, which it keeps, meets the web.
pub(crate) async fn face(replica: &impl Replicated, area: Option<&Prefix>, shown: &Shown) -> Reply {
    let installed = replica
        .read(|state| {
            kept(state.kv(), area, shown.app()).map(|kept| {
                let (kept, stance, _) = kept?;
                let digest = kept.shown(shown.edition())?;
                Some((digest, oleaph_storage::module(digest), stance))
            })
        })
        .await;
    told(installed.map(|installed| {
        installed.map(|installed| match installed {
            Some((digest, Some(body), (allowance, (reads, pauses)))) => {
                let body = Body::new(digest, &body, allowance);
                let faced = Faced::read(body, allowance.bodies());
                Reply::Face(digest, faced.read_by(reads).paused(pauses))
            }
            Some((_, None, _)) => Reply::Refused(Abort::Unscripted),
            None => Reply::Refused(Abort::Uninstalled),
        })
    }))
}

/// The answer of `replica` to which versions of `app`, one of `area` or of its
/// shard's own, that keeps, and what it has left of a change of its data.
pub(crate) async fn editions(
    replica: &impl Replicated,
    area: Option<&Prefix>,
    app: AppName,
) -> Reply {
    let kept = replica.read(|state| {
        kept(state.kv(), area, &app).map(|kept| kept.map(|(editions, _, left)| (editions, left)))
    });
    told(kept.await.map(|kept| {
        kept.map(|kept| {
            kept.map_or(Reply::Refused(Abort::Uninstalled), |(editions, left)| {
                Reply::Editions(Box::new(editions), left)
            })
        })
    }))
}

/// Reads the name of an app and the version of it, as [`Shown`] spells
/// them.
pub(in crate::remote) fn read_shown(reader: &mut Reader<'_>) -> Result<Shown, DecodeError> {
    spelled(reader)
}

/// Appends the `editions` of an app and what is `left` of its data, tagged.
pub(in crate::remote) fn put_editions(
    out: &mut Vec<u8>,
    editions: &Editions,
    left: &Left,
) -> io::Result<()> {
    out.push(KEPT);
    editions.encode(out);
    left.encode(out)
}

/// Appends the `digest` of an app's body and how it is `faced`, tagged.
pub(in crate::remote) fn put_face(
    out: &mut Vec<u8>,
    digest: Digest,
    faced: &Faced,
) -> io::Result<()> {
    out.extend_from_slice(&[
        FACED,
        match faced.face {
            Face::Handler => HANDLER,
            Face::Procedures | _ => PROCEDURES,
        },
    ]);
    digest.encode(out);
    faced.bodies.encode(out);
    put_bytes(out, faced.limits.to_string().as_bytes())?;
    put_bytes(out, faced.pauses.to_string().as_bytes())?;
    faced.reads.encode(out);
    put_bytes(out, faced.built().unwrap_or_default())
}

/// Appends the question how ready the body of `digest` is, tagged.
pub(in crate::remote) fn put_asked(out: &mut Vec<u8>, digest: Digest) {
    out.push(READINESS);
    digest.encode(out);
}

/// Appends how far the last version of an app is that some people got first,
/// if it had one, tagged.
pub(in crate::remote) fn put_rollout(out: &mut Vec<u8>, rollout: Option<&Rollout>) {
    out.push(ROLLED);
    match rollout {
        None => out.push(NONE),
        Some(rollout) => {
            out.push(SOME);
            rollout.encode(out);
        }
    }
}

/// Reads what [`put_rollout`] wrote past its tag.
pub(in crate::remote) fn read_rollout(
    reader: &mut Reader<'_>,
) -> Result<Option<Box<Rollout>>, DecodeError> {
    match reader.read::<u8>()? {
        NONE => Ok(None),
        SOME => Ok(Some(Box::new(Rollout::decode(reader)?))),
        other => Err(DecodeError::Tag(other)),
    }
}

/// Appends how ready an app's body is, tagged.
pub(in crate::remote) fn put_readiness(out: &mut Vec<u8>, readiness: Option<Readiness>) {
    out.extend_from_slice(&[
        READIED,
        match readiness {
            None => UNTOLD,
            Some(Readiness::Ready) => READY,
            Some(Readiness::Unfit) => UNFIT,
            Some(Readiness::Preparing | _) => PREPARING,
        },
    ]);
}

/// Reads what [`put_readiness`] wrote past its tag.
pub(in crate::remote) fn read_readiness(
    reader: &mut Reader<'_>,
) -> Result<Option<Readiness>, DecodeError> {
    match reader.read::<u8>()? {
        UNTOLD => Ok(None),
        READY => Ok(Some(Readiness::Ready)),
        PREPARING => Ok(Some(Readiness::Preparing)),
        UNFIT => Ok(Some(Readiness::Unfit)),
        other => Err(DecodeError::Tag(other)),
    }
}

/// Reads what [`put_face`] wrote past its tag.
pub(in crate::remote) fn read_face(
    reader: &mut Reader<'_>,
) -> Result<(Digest, Faced), DecodeError> {
    let face = match reader.read::<u8>()? {
        PROCEDURES => Face::Procedures,
        HANDLER => Face::Handler,
        other => return Err(DecodeError::Tag(other)),
    };
    let digest = Digest::decode(reader)?;
    let faced = Faced::new(face, Bodies::decode(reader)?);
    let faced = faced.limited(Rules::read(&utf8(reader)?));
    let pauses = utf8(reader)?.parse().map_err(|_| DecodeError::Invalid)?;
    let faced = faced.paused(pauses).read_by(Reads::decode(reader)?);
    // An app that says nothing says as much as one of before.
    let built = Some(reader.bytes()?.to_vec()).filter(|said| !said.is_empty());
    Ok((digest, faced.made(built)))
}

#[cfg(test)]
mod tests {
    use oleaph_storage::{Access, Call, Caller, Deadline, Digest, Face, RequestHead, Version};

    use oleaph_rates::Rules;
    use oleaph_storage::{Bodies, Pauses};

    use super::{Faced, Query};
    use crate::fixture::call;

    #[test]
    fn an_app_is_faced_as_it_is_said_to_be() {
        let limits = Rules::read("1 1 address /");
        let faced = Faced::new(Face::Handler, Bodies::DEFAULT);
        assert_eq!(faced.limits(), &Rules::default());
        let faced = faced.limited(limits.clone()).exchanging(Bodies::MOST);
        assert_eq!(
            (faced.face(), faced.bodies()),
            (Face::Handler, Bodies::MOST)
        );
        assert_eq!(faced.limits(), &limits);
        let pauses: Pauses = "/login@9".parse().unwrap();
        assert_eq!(faced.pauses(), &Pauses::NONE);
        assert_eq!(faced.paused(pauses.clone()).pauses(), &pauses);
    }

    #[test]
    fn a_query_is_an_app_s_call_that_reads_for_no_one() {
        let query = |asked: Call| Query::new(Version::new(1), Deadline::from_millis(1), asked);
        let reads = call("get", &["a"]).with_access(Access::Read);
        assert!(query(reads.clone()).is_some());
        assert!(query(call("get", &["a"])).is_none(), "it may write");
        let key = oleaph_crypto::SigningKey::from_seed(oleaph_crypto::Algorithm::Ed25519, [1; 32]);
        let caller = Caller::Principal(oleaph_crypto::Principal::of(&key.verifying_key()));
        assert!(
            query(reads.clone().by(caller.clone())).is_none(),
            "unproved"
        );
        let session =
            oleaph_crypto::SigningKey::from_seed(oleaph_crypto::Algorithm::Ed25519, [1; 32]);
        let chain = oleaph_crypto::Chain::direct(session.verifying_key());
        let line = ("GET", "node", "/games/shop/get");
        let request = RequestHead::new(line, Vec::new(), Deadline::from_millis(1))
            .sign(b"", chain, &session)
            .unwrap();
        let shop = ("games", &"shop".parse().unwrap());
        let signed = oleaph_web::proven(request, b"", shop, Face::Procedures).unwrap();
        assert_eq!(signed.caller(), caller);
        let asked = query(signed.clone()).expect("whoever signed its request");
        assert_eq!(asked.call, signed);
        assert!(query(reads.with_body(b"x".to_vec())).is_none(), "a body");
        let digest = Digest::component(b"x");
        let of_none = Call::procedure(digest, b"get".to_vec(), Vec::new(), Vec::new());
        assert!(query(of_none.with_access(Access::Read)).is_none(), "no app");
    }
}
