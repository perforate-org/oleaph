//! How a node answers a [`Call`] from its replica of a shard.

use std::ops::Bound;
use std::sync::LazyLock;

use oleaph_consensus::{Accepted, Replicated};
use oleaph_graph::GraphRead;
use oleaph_shard::{Reading, Source};
use oleaph_storage::group::holds_partition;
use oleaph_storage::{
    Abort, Access, Chance, Command, Cut, Deadline, Export, Graphing, Interpreted, Kept, Keys,
    KvStateOn, Lock, LogEntry, Medium, Outcome, ParcelDigest, Quota, Script, Searched, Sought,
    Span, Spans, Stamp, Unreadable, Version, Window,
};
use oleaph_turns::Whose;

pub(super) use self::beside::Beside;
use self::writers::Writers;
use super::moving::MAX_DIGESTS;
use super::{Call, Indexing, Ranking, Reply, Routed, Slicing, bounds, failed, locked};

pub(super) mod as_of;
mod beside;
pub(super) mod hearing;
pub(super) mod history;
pub(super) mod listed;
pub(super) mod live;
pub(super) mod mails;
pub(super) mod parting;
pub(crate) mod publishing;
pub(crate) mod query;
pub(super) mod rehearse;
pub(super) mod shown;
pub(super) mod status;
mod writers;

/// The scripts whose calls wrote when this process's leaders last tried
/// them as reads.
static WRITERS: LazyLock<Writers> = LazyLock::new(Writers::default);

/// Runs `call` on `replica`, this node's replica of the shard, as its
/// leader would: what a node answers a client.
///
/// A read checks that the shard holds what it reads in the very state it
/// reads: keys come to a shard and leave it as it applies commands.
pub async fn answer(replica: &impl Replicated, call: Call) -> Reply {
    answer_indexed(replica, Searched::NONE, call).await
}

/// Runs `call` as [`answer`] does, where a call of an app that only reads may
/// search `searched`, which this node keeps of the shard.
pub async fn answer_indexed(replica: &impl Replicated, searched: Searched, call: Call) -> Reply {
    match call {
        Call::Begin => match replica.read(|state| KvStateOn::version(state.kv())).await {
            Ok(at) => Reply::Begun {
                shard: replica.shard(),
                at,
            },
            Err(error) => failed(error),
        },
        Call::Get { at, key } => get(replica, at, &key).await,
        // Here the leader looks once; a node that serves clients keeps
        // the caller waiting, and looks again as the shard is written.
        Call::Latest(keys, quota) => latest(replica, &keys, quota).await,
        Call::Await { keys, .. } => latest(replica, &keys, Quota::MOST).await,
        Call::LatestRange(window) => latest_range(replica, &window).await,
        Call::LatestRanking(ranking) => latest_ranking(replica, &ranking).await,
        Call::LatestSlice(span, slicing) => latest_slice(replica, &span, &slicing).await,
        Call::LatestIndexing(indexing) => latest_indexing(replica, &indexing).await,
        Call::LatestGraph(read) => latest_graph(replica, &read).await,
        // Boxed as a proposal is: it may move the shard's clock on.
        Call::AsOf(asked) => Box::pin(as_of::lead(replica, &asked, None)).await,
        Call::Moving(asked) => Box::pin(asked.answer(replica)).await,
        Call::Fate(lock) => fate(replica, &lock).await,
        Call::Locked(spans) => locked::answer(replica, &spans).await,
        // A replica keeps no index of its own, nor chunks: the node
        // beside it does.
        Call::Search(_) | Call::Words(_) | Call::Share(_) => Reply::NoReplica,
        // Nor routes: the node beside it does, as it reads its apps.
        Call::Route(_) => Reply::Routed(Routed::Abstained),
        Call::Procedures => Reply::Procedures(Vec::new()),
        Call::Query(asked) => Box::pin(asked.answer(replica, searched, replica.moment())).await,
        Call::History(asked) => Box::pin(asked.answer(replica)).await,
        Call::Live(asked) => Box::pin(asked.answer(replica, searched)).await,
        Call::Rehearse(asked) => Box::pin(asked.answer(replica, replica.moment())).await,
        Call::Face(app) => query::face(replica, None, &app).await,
        Call::Editions(app) => query::editions(replica, None, app).await,
        Call::Rollout(_) => {
            Reply::Failed("a committee's member tells how far a version is".to_owned())
        }
        // Nor runs queries: the node beside it does, as a client.
        Call::Run(_) => Reply::Failed("no queries run here".to_owned()),
        Call::Readiness(digest) => Reply::Readiness(oleaph_storage::readiness(digest)),
        // The meta shard has the bodies of a shard that tolerates only crashes.
        Call::Parting(_) => {
            Reply::Failed("a committee's member tells of the parts of apps".to_owned())
        }
        Call::Publish(_) => {
            Reply::Failed("the meta shard has the publishers of a shard's apps".to_owned())
        }
        Call::Within(..) => {
            Reply::Failed("no spaces share the shard, each with apps of its own".to_owned())
        }
        Call::Scan { at, window } => scan(replica, at, &window).await,
        Call::Parcel { at, span } => parcel(replica, at, &span).await,
        Call::Digests(span) => digested(replica, &span).await,
        // Boxed: its read and its proposal would make every call's
        // future larger.
        Call::Propose(Command::Script(script)) => Box::pin(scripted(replica, script)).await,
        Call::Propose(Command::Call(call)) => {
            let beside = Beside::of(replica, searched);
            Box::pin(called(replica, beside, call)).await
        }
        Call::Propose(command) => propose(replica, command).await,
        Call::Accept {
            id,
            given_up,
            batch,
            wait,
        } => match replica.accept(id, given_up, batch, wait).await {
            Ok(Accepted::Appended {
                term,
                index,
                witnesses,
                needed,
            }) => Reply::Appended {
                term,
                index,
                witnesses,
                needed,
            },
            Ok(Accepted::Applied(outcome)) => Reply::Applied(outcome),
            Ok(other) => Reply::Failed(format!("accepted as {other:?}")),
            Err(error) => failed(error),
        },
        Call::Witness { id, batch } => match replica.witness(id, batch).await {
            Ok(witnessed) => Reply::Witnessed(witnessed),
            Err(error) => failed(error),
        },
        // A crash fault tolerant shard takes the coordinator's word.
        Call::Grounded(command, _) => propose(replica, *command).await,
        Call::Submit(_) | Call::Status { .. } | Call::Watch { .. } => {
            Reply::Failed("only a Byzantine fault tolerant shard takes signed ingress".to_owned())
        }
        Call::Certified(_)
        | Call::Stored(_)
        | Call::Txn(..)
        | Call::Deliver(..)
        | Call::Listed(..)
        | Call::Mails(_)
        | Call::Hearing(_)
        | Call::Successions(_)
        | Call::Reshaped => {
            Reply::Failed("only a Byzantine fault tolerant shard proves its state".to_owned())
        }
    }
}

/// The answer to [`Call::Get`]: what `key` holds at `at`.
async fn get(replica: &impl Replicated, at: Version, key: &[u8]) -> Reply {
    held(
        replica,
        |held| held.contains(key),
        Reply::Value,
        |state| {
            Ok(match state.kv().view(at) {
                Ok(view) => Ok(view.get(key)?.as_deref().map(<[u8]>::to_vec)),
                Err(unreadable) => Err(unreadable),
            })
        },
    )
    .await
}

/// The answer to [`Call::Scan`]: the entries `window` asks for at `at`.
async fn scan(replica: &impl Replicated, at: Version, window: &Window) -> Reply {
    let (start, end) = bounds(window.span());
    held(
        replica,
        |held| held.holds(start, end),
        Reply::Entries,
        |state| {
            Ok(match state.kv().view(at) {
                Ok(view) => Ok(view
                    .window(window)
                    .map(|entry| entry.map(|(key, value)| (key.to_vec(), value.to_vec())))
                    .collect::<Result<_, _>>()?),
                Err(unreadable) => Err(unreadable),
            })
        },
    )
    .await
}

/// The answer to [`Call::Parcel`]: the first parcel of `span` at `at`.
async fn parcel(replica: &impl Replicated, at: Version, span: &Span) -> Reply {
    let (start, end) = bounds(span);
    let mut export = Export::new(span.clone(), at, Cut::DEFAULT);
    held(
        replica,
        |held| held.holds(start, end),
        Reply::Parcel,
        |state| export.next_parcel(state.kv()),
    )
    .await
}

/// The answer to [`Call::Digests`]: those of the parcels of `span` now.
async fn digested(replica: &impl Replicated, span: &Span) -> Reply {
    let (start, end) = bounds(span);
    held(
        replica,
        |held| held.holds(start, end),
        Reply::Digests,
        |state| digests(state.kv(), span.clone()),
    )
    .await
}

/// What `replica` did with `command`.
pub(crate) async fn propose(replica: &impl Replicated, command: Command) -> Reply {
    match replica.propose(command).await {
        Ok(outcome) => Reply::Applied(outcome),
        Err(error) => failed(error),
    }
}

/// The answer to a proposal of `script`: as a read, when it would write
/// nothing on the newest values, otherwise replicated. A script that
/// writes nothing changes no state, so ordering it in the log adds a
/// round of consensus and an fsync to what is a read: a pop of an empty
/// list, a `SET NX` of a key that is set, a decrement that would go
/// below its floor. It reads as [`Call::Latest`] does, so it is as
/// fresh. A script that watches keys, or meets a transaction prepared
/// here, goes through the log as before: the log decides those.
async fn scripted(replica: &impl Replicated, script: Script) -> Reply {
    let moment = replica.moment();
    let read = replica
        .read(|state| {
            // One of keys the shard does not hold is misrouted by the log.
            if holds_all(state.shard().keys(), &script) {
                unwritten(state.kv(), &script, moment)
            } else {
                Ok(None)
            }
        })
        .await;
    match read {
        Ok(Ok(Some(outcome))) => Reply::Applied(outcome),
        Ok(Ok(None)) => propose(replica, Command::Script(script)).await,
        Ok(Err(error)) => failed(oleaph_consensus::Error::Failed(Box::new(error))),
        Err(error) => failed(error),
    }
}

/// Whether `held` holds every key `script` touches.
fn holds_all(held: &Spans, script: &Script) -> bool {
    script.keys().all(|key| held.contains(key))
}

/// What `script` comes to on `kv`'s newest values, judged at `moment` or
/// later, if it writes nothing there: `None` when it would write, watches
/// keys, or `kv` holds a prepared transaction.
fn unwritten<M: Medium>(
    kv: &KvStateOn<M>,
    script: &Script,
    moment: Deadline,
) -> Result<Option<Outcome>, M::Error> {
    if script.watch().is_some() || kv.is_locked() {
        return Ok(None);
    }
    let mut holding = kv;
    Ok(match script.run(moment.max(kv.now()), &mut holding)? {
        Ok((batch, _)) if !batch.is_empty() => None,
        Ok((_, answers)) => Some(Outcome::Ran {
            at: kv.version(),
            answers,
        }),
        Err(failure) => Some(Outcome::Aborted(Abort::Failed(failure))),
    })
}

/// The answer to a proposal of `call`: as a read, when it would write
/// nothing on the newest values, as [`scripted`] answers a script. A
/// call that carries its body writes it, so goes through the log; one
/// whose body the shard lacks is answered so at once, and its gateway
/// sends the body. A call of a script that wrote when last tried goes
/// through the log without a try, for a while ([`Writers`]); so does one
/// that runs once, as one that delivers a message: what it would come to
/// now is not what it came to when it ran.
async fn called(replica: &impl Replicated, beside: Beside, call: oleaph_storage::Call) -> Reply {
    if call.cause().is_some() || !WRITERS.tries(&call) {
        return propose(replica, Command::Call(call)).await;
    }
    // It answers alone, so what the call draws is to be nobody's to know.
    let chance = match call.fresh_chance() {
        Ok(chance) => chance,
        Err(error) => return failed(oleaph_consensus::Error::Failed(Box::new(error))),
    };
    let moment = (replica.moment(), chance);
    let whose = call.whose(replica.shard().space().get());
    let read = replica
        .read_apart(whose, move |state| {
            let held = state.shard().keys();
            let fits = call.fits(held);
            unwritten_call(state, &beside, &state.kv().opened(&call, held), moment)
                .map(|tried| (tried, fits, call))
        })
        .await;
    match read {
        Ok(Ok((Some(outcome), true, _))) => Reply::Applied(outcome),
        Ok(Ok((None, _, tried))) => {
            // A call that carries its body writes the body, whatever the
            // script does.
            if tried.body().is_none() {
                WRITERS.wrote(&tried);
            }
            propose(replica, Command::Call(tried)).await
        }
        Ok(Ok((Some(_), _, tried))) => propose(replica, Command::Call(tried)).await,
        Ok(Err(error)) => failed(oleaph_consensus::Error::Failed(Box::new(error))),
        Err(error) => failed(error),
    }
}

/// What a call that `state` answers runs with, of what it keeps for `call`: a
/// call that only reads may burn more than one that writes, but not where the
/// shard's writes wait for it. One that only reads may search the index of `beside`.
fn answering<M>(
    state: Reading<'_, M>,
    beside: &Beside,
    kept: Kept,
    call: &oleaph_storage::Call,
) -> Kept {
    let kept = match state.source() {
        Source::Copy => {
            let whose = call.whose(state.shard().space().get());
            kept.answering(call.access(), whose)
        }
        Source::State | _ => kept,
    };
    kept.searching(beside.index())
}

/// Logs `logged`, what `call` leaves when `state` answers it.
fn logs<M>(state: Reading<'_, M>, call: &oleaph_storage::Call, logged: Option<LogEntry>) {
    if let (Some(app), Some(entry)) = (call.app_name(), logged) {
        let on = (state.shard().space(), state.shard().id().get());
        oleaph_storage::log(on, (call.place(), app), entry);
    }
}

/// What `call` comes to on the newest values of `state`, judged at `moment` or
/// later and drawing from `chance`, if it writes nothing there: `None` when it would write, or may and
/// a transaction is prepared there.
pub(super) fn unwritten_call<M: Medium>(
    state: Reading<'_, M>,
    beside: &Beside,
    call: &oleaph_storage::Call,
    (moment, chance): (Deadline, Chance),
) -> Result<Option<Outcome>, M::Error> {
    let kv = state.kv();
    if kv.is_locked() && call.access() == Access::Write {
        return Ok(None);
    }
    let moment = moment.max(kv.now());
    // A result that is kept says nothing of what is in the way of what it was
    // made from.
    if beside.keeps(state, call) && kv.is_clear() {
        let graph = query::Graphed::Version(kv.version());
        let seen = (kv.latest_by(moment), graph);
        return query::ran((state, beside), call, seen, (moment, chance));
    }
    let graph: &mut (dyn Graphing + Send) = &mut state.sketch();
    let kept = match kv.resolve(call, moment)? {
        Ok(resolved) => answering(state, beside, resolved.drawing_from(chance), call),
        Err(abort) => return Ok(Some(Outcome::Aborted(abort))),
    };
    let mut holding = kv;
    Ok(
        match kept.run_beside(call, moment, (&mut holding, &mut *graph))? {
            Ok(ran) => {
                if let Some(abort) = kv.contends(call, &ran, graph.touched()) {
                    return Ok(Some(Outcome::Aborted(abort)));
                }
                let (keeps, burned) = (ran.keeps().is_some(), ran.burned());
                let logged = ran.logged().cloned();
                match ran.into_parts() {
                    (_, _, _, Some(abort)) => Some(Outcome::Aborted(abort)),
                    // A call that asks for outcalls or publishes goes through
                    // the log, even when it writes nothing: the log keeps the
                    // outcalls, and the leader tells what is published as it
                    // applies the call.
                    (reply, writes, asked, None)
                        if writes.is_empty()
                            && asked.is_empty()
                            && !keeps
                            && (graph.touched().is_read_only()
                                || matches!(reply, Interpreted::Failed(_))) =>
                    {
                        kv.answered((call, &kept), &reply, moment.max(kv.now()));
                        logs(state, call, logged);
                        Some(Outcome::Called {
                            at: Stamp::new(kv.version(), kv.now()),
                            reply,
                            burned,
                        })
                    }
                    (_, _, _, None) => None,
                }
            }
            Err(abort) => Some(Outcome::Aborted(abort)),
        },
    )
}

/// The answer to [`Call::Latest`] of `keys`: the newest version the
/// replica applied, and what each key holds at it.
async fn latest(replica: &impl Replicated, keys: &[Vec<u8>], quota: Quota) -> Reply {
    let holds = |held: &Spans| keys.iter().all(|key| held.contains(key));
    glanced(
        replica,
        (holds, Sought::Keys(keys)),
        |(at, values)| match values {
            Ok(values) => Reply::Values(at, values),
            Err(failure) => Reply::Refused(Abort::Failed(failure)),
        },
        |state| {
            let kv = state.kv();
            // The leader's clock: nothing applied since the newest
            // version, so the read may judge deadlines by it.
            let latest = kv.latest_by(replica.moment());
            let mut values = quota.gather();
            for key in keys {
                let value = latest.get(key)?;
                let value = value.as_deref();
                values.add(value.map_or(0, <[u8]>::len), || value.map(<[u8]>::to_vec));
            }
            Ok(Ok::<_, Unreadable>((kv.version(), values.all())))
        },
    )
    .await
}

/// The answer to [`Call::LatestRange`] of `window`: the entries it asks
/// for as of the newest version the replica applied.
async fn latest_range(replica: &impl Replicated, window: &Window) -> Reply {
    let (start, end) = bounds(window.span());
    glanced(
        replica,
        (
            |held: &Spans| held.holds(start, end),
            Sought::Range(start, end),
        ),
        Reply::Entries,
        |state| {
            let kv = state.kv();
            // The leader's clock, as for `Call::Latest`.
            let latest = kv.latest_by(replica.moment());
            let entries = latest
                .window(window)
                .map(|entry| entry.map(|(key, value)| (key.to_vec(), value.to_vec())))
                .collect::<Result<_, _>>()?;
            Ok(Ok::<_, Unreadable>(entries))
        },
    )
    .await
}

/// The answer to [`Call::LatestRanking`]: what `ranking` finds as of the
/// newest version the replica applied.
async fn latest_ranking(replica: &impl Replicated, ranking: &Ranking) -> Reply {
    let key = ranking.key();
    let (start, end) = ranking.span();
    let sought = Sought::Range(Bound::Included(&start), Bound::Excluded(&end));
    glanced(
        replica,
        (|held: &Spans| held.contains(key), sought),
        Reply::Ranked,
        |state| {
            let kv = state.kv();
            // The leader's clock, as for `Call::Latest`.
            let latest = kv.latest_by(replica.moment());
            Ok(Ok::<_, Unreadable>(ranking.read(&latest)?))
        },
    )
    .await
}

/// The answer to [`Call::LatestIndexing`]: what `indexing` finds as of
/// the newest version the replica applied.
async fn latest_indexing(replica: &impl Replicated, indexing: &Indexing) -> Reply {
    let key = indexing.key();
    let (start, end) = indexing.span();
    let sought = Sought::Range(Bound::Included(&start), Bound::Excluded(&end));
    glanced(
        replica,
        (|held: &Spans| held.contains(key), sought),
        Reply::Indexed,
        |state| {
            let kv = state.kv();
            // The leader's clock, as for `Call::Latest`.
            let latest = kv.latest_by(replica.moment());
            Ok(Ok::<_, Unreadable>(indexing.read(&latest)?))
        },
    )
    .await
}

/// The answer to [`Call::LatestSlice`]: what `slicing` finds in
/// `span` as of the newest version the replica applied.
async fn latest_slice(replica: &impl Replicated, span: &Span, slicing: &Slicing) -> Reply {
    let (start, end) = bounds(span);
    held(
        replica,
        |held| held.holds(start, end),
        Reply::Slice,
        // What it counts does not depend on the moment.
        |state| {
            Ok(Ok::<_, Unreadable>(
                slicing.read(span, &mut state.kv().latest())?,
            ))
        },
    )
    .await
}

/// The answer to [`Call::LatestGraph`]: what `read` finds in
/// the graph as of the newest command the replica applied, if the shard
/// holds the vertex's partition.
async fn latest_graph(replica: &impl Replicated, read: &GraphRead) -> Reply {
    let vgp = read.vgp();
    glanced(
        replica,
        (
            |held: &Spans| holds_partition(held, vgp),
            Sought::Graph(read),
        ),
        Reply::Graph,
        |state| Ok(Ok(state.graph().read(read))),
    )
    .await
}

/// As [`held`], of a read of the newest values of what is `sought`: a
/// [`Reply::Beside`] when transactions across shards prepared there change
/// it.
async fn glanced<R: Replicated, T: Send>(
    replica: &R,
    (holds, sought): (impl FnOnce(&Spans) -> bool + Send, Sought<'_>),
    reply: impl FnOnce(T) -> Reply + Send,
    read: impl FnOnce(Reading<'_, R::Medium>) -> Unread<T, R> + Send,
) -> Reply {
    held(
        replica,
        holds,
        |(value, locks): (T, Vec<Lock>)| {
            let found = reply(value);
            if locks.is_empty() {
                found
            } else {
                Reply::Beside(Box::new(found), locks)
            }
        },
        |state| {
            let locks = state.kv().beside(sought).collect();
            Ok(read(state)?.map(|value| (value, locks)))
        },
    )
    .await
}

/// The answer to [`Call::Fate`] of `lock`.
async fn fate(replica: &impl Replicated, lock: &Lock) -> Reply {
    let told = replica
        .read(|state| {
            let shard = state.shard();
            if !shard.keys().contains(lock.primary().key()) {
                return Reply::Misrouted(shard.clone());
            }
            let fate = state.kv().fate(lock);
            fate.map_or_else(Reply::Refused, Reply::Fate)
        })
        .await;
    told.unwrap_or_else(failed)
}

/// The reply to what `read` reads of `replica`, if the shard `holds` it
/// there.
async fn held<R: Replicated, T: Send>(
    replica: &R,
    holds: impl FnOnce(&Spans) -> bool + Send,
    reply: impl FnOnce(T) -> Reply + Send,
    read: impl FnOnce(Reading<'_, R::Medium>) -> Unread<T, R> + Send,
) -> Reply {
    let read = replica.read(|state| found(state, holds, reply, read)).await;
    told(read)
}

/// As [`held`], of a read that may take long ([`Replicated::read_apart`]).
async fn held_apart<R: Replicated, T: Send>(
    (replica, whose): (&R, Whose),
    holds: impl FnOnce(&Spans) -> bool + Send + 'static,
    reply: impl FnOnce(T) -> Reply + Send + 'static,
    read: impl FnOnce(Reading<'_, R::Medium>) -> Unread<T, R> + Send + 'static,
) -> Reply {
    let read = replica
        .read_apart(whose, |state| found(state, holds, reply, read))
        .await;
    told(read)
}

/// The reply to what `read` reads of `state`, if its shard `holds` it there.
fn found<M: Medium, T>(
    state: Reading<'_, M>,
    holds: impl FnOnce(&Spans) -> bool,
    reply: impl FnOnce(T) -> Reply,
    read: impl FnOnce(Reading<'_, M>) -> Result<Result<T, Unreadable>, M::Error>,
) -> Result<Reply, M::Error> {
    let shard = state.shard();
    if !holds(shard.keys()) {
        return Ok(Reply::Misrouted(shard.clone()));
    }
    Ok(match read(state)? {
        Ok(value) => reply(value),
        Err(unreadable) => Reply::Refused(Abort::Unreadable(unreadable)),
    })
}

/// The reply a read of a replica came to, or why there is none.
fn told<E: std::error::Error + Send + Sync + 'static>(
    read: oleaph_consensus::Result<Result<Reply, E>>,
) -> Reply {
    read.and_then(|read| read.map_err(|error| oleaph_consensus::Error::Failed(Box::new(error))))
        .unwrap_or_else(failed)
}

/// What a read of a replica's state comes to: `T`, unless the state
/// cannot read the version asked for, or its medium fails.
type Unread<T, R> = Result<Result<T, Unreadable>, <<R as Replicated>::Medium as Keys>::Error>;

/// The digests of the parcels `kv` holds of `span` now, cut by
/// [`Cut::DEFAULT`]: the first [`MAX_DIGESTS`].
fn digests<M: Medium>(
    kv: &KvStateOn<M>,
    span: Span,
) -> Result<Result<Vec<ParcelDigest>, Unreadable>, M::Error> {
    let mut export = Export::new(span, kv.version(), Cut::DEFAULT);
    let mut digests = Vec::new();
    for _ in 0..MAX_DIGESTS {
        let parcel = match export.next_parcel(kv)? {
            Ok(Some(parcel)) => parcel,
            Ok(None) => break,
            Err(unreadable) => return Ok(Err(unreadable)),
        };
        // A parcel too large to digest is one the client stages.
        if let Ok(digest) = parcel.digest() {
            digests.push(digest);
        }
    }
    Ok(Ok(digests))
}
