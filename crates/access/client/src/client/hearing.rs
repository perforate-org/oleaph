//! How a client has a shard hear the word of an app that whoever calls shows.
//!
//! Someone who signed in with an app holds its [`Word`] that their key speaks for
//! them, and signs requests with that key. The shard whose app they call takes
//! such a request only once it heard the app say so itself. Whoever sends the
//! request need not know: when the shard [refuses](Barred::Unheard) it, the
//! client asks the shard of the app for a proof of what the app says, brings
//! that to the one that refused, and makes the call again. Neither is to
//! be believed, as the shard checks the proof.
//!
//! Each try asks one member of either shard, the next ones after it came to
//! nothing.

use std::iter::successors;
use std::time::Duration;

use oleaph_bft::{Certified, Hearsay};
use oleaph_consensus::NodeId;
use oleaph_crypto::{Root, Word};
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{Abort, Barred, Deadline, Outcome, SignInApp};

use crate::proved;
use crate::remote::{Call, Hearing, Noted, Reply, Request};
use crate::shards::Shards;

pub(super) use self::ends::ends;
pub(super) use self::takes::{Takes, takes};

mod ends;
mod takes;

/// How many times at most a shard is told of one word for a call.
const TRIES: usize = 8;

/// How many of those times at most the call is made again: one whose word the
/// app took back is refused however often the shard hears so.
const CALLS: usize = 3;

/// How long a client waits before it makes the call again, at first: the
/// members other than the one that was told hear it a little later.
const PAUSE: Duration = Duration::from_millis(5);

/// What finds the shard of an app's word.
pub(super) trait Seeks: Shards {
    /// The shard that holds `key` of `space`, found `afresh` if what is
    /// known turned out to be wrong.
    fn seek(
        &self,
        place: (SpaceId, &[u8]),
        known: Known,
    ) -> impl Future<Output = Option<ShardId>> + Send;
}

/// Whether what a client knows of where keys are is to be believed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Known {
    /// It is.
    Well,
    /// A shard said that it does not hold them.
    Wrong,
}

/// The word that whoever makes `call` shows, if they show one.
pub(super) fn shown(call: &Call) -> Option<&Word> {
    let made = if let Call::Propose(command) = call {
        command.call()
    } else if let Call::Query(query) = call {
        Some(query.asked())
    } else if let Call::Live(live) = call {
        live.call()
    } else {
        None
    };
    if let Root::Word(word) = made?.proof()?.chain().root() {
        Some(word)
    } else {
        None
    }
}

/// Whether `reply` says that the shard has not heard the word.
pub(super) const fn is_unheard(reply: &Reply) -> bool {
    matches!(
        reply,
        Reply::Applied(Outcome::Aborted(Abort::Barred(Barred::Unheard)))
            | Reply::Refused(Abort::Barred(Barred::Unheard))
    )
}

/// What `call` comes to, which the shard `at` refused with `came`, as it had not
/// heard `word`: made again once it did, as long as what comes of it
/// `is_refused` so.
pub(super) async fn heard<T: Send, F: Future<Output = Option<T>> + Send>(
    client: &impl Seeks,
    (at, word): (ShardId, &Word),
    (mut came, is_refused): (Option<T>, fn(&T) -> bool),
    call: impl Fn() -> F + Send + Sync,
) -> Option<T> {
    let doubled = |pause: &Duration| Some(pause.saturating_mul(2));
    let mut pauses = successors(Some(PAUSE), doubled).take(CALLS);
    let mut known = Known::Well;
    for turn in 0..TRIES {
        if !came.as_ref().is_some_and(is_refused) {
            break;
        }
        match tell(client, at, (word, known), turn).await {
            Told::Heard => {
                let Some(pause) = pauses.next() else {
                    break;
                };
                client.pause(pause).await;
                came = call().await;
            }
            Told::Nothing => {}
            Told::Astray => known = Known::Wrong,
            Told::Nobody => break,
        }
    }
    came
}

/// What came of telling a shard of a word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Told {
    /// It was told, or says that it heard so before.
    Heard,
    /// The member that was asked showed nothing, or did not take it.
    Nothing,
    /// The app's keys are on another shard.
    Astray,
    /// No app that the client finds gave such a word.
    Nobody,
}

/// Has the shard `at` hear what the app says of `word`, by way of the members
/// of both shards whose `turn` it is.
async fn tell(
    client: &impl Seeks,
    at: ShardId,
    (word, known): (&Word, Known),
    turn: usize,
) -> Told {
    let digest = word.digest();
    let Some(app) = SignInApp::read(word.issuer()) else {
        return Told::Nobody;
    };
    let leaf = app.leaf(word.said());
    let Some(from) = client.seek((app.place().space(), &leaf), known).await else {
        return Told::Nobody;
    };
    // Whoever signs in asks others first, so that no member has all the work.
    let turn = first_of(&digest).saturating_add(turn);
    let hearsay = if from == at {
        Hearsay::own(word.clone())
    } else {
        match says(client, (from, word), (client.now(), turn)).await {
            Saying::Proven(certified) => Hearsay::proven(word.clone(), *certified),
            Saying::Astray => return Told::Astray,
            Saying::Nothing => return Told::Nothing,
        }
    };
    let Ok(bytes) = hearsay.encode() else {
        return Told::Nothing;
    };
    let took = ask(client, (at, turn), Call::Hearing(Hearing::Told(bytes))).await;
    if is_told(took.as_ref()) {
        Told::Heard
    } else {
        Told::Nothing
    }
}

/// Whether `took`, what came of telling a member of a word, says that the shard
/// hears it, or did before.
const fn is_told(took: Option<&Reply>) -> bool {
    matches!(took, Some(Reply::Noted(Noted::Taken | Noted::Refused(_))))
}

/// Which member is asked first of the word whose digest is `digest`.
fn first_of(digest: &[u8; 32]) -> usize {
    digest.first().map_or(0, |byte| usize::from(*byte))
}

/// What a member of the shard of an app showed of a word.
#[derive(Debug)]
enum Saying {
    /// A proof of what the app says of it, which nobody checked yet.
    Proven(Box<Certified>),
    /// That the app's keys are on another shard.
    Astray,
    /// Nothing.
    Nothing,
}

/// What the member of `from` whose `turn` it is shows that an app there says of
/// `word` at `since` or later.
async fn says(
    client: &impl Shards,
    (from, word): (ShardId, &Word),
    (since, turn): (Deadline, usize),
) -> Saying {
    let mut bytes = Vec::new();
    if word.encode(&mut bytes).is_err() {
        return Saying::Nothing;
    }
    let asked = Call::Hearing(Hearing::Said(bytes, since));
    match ask(client, (from, turn), asked).await {
        Some(Reply::Misrouted(_)) => Saying::Astray,
        Some(reply) => proved::shown(reply).map_or(Saying::Nothing, |certified| {
            Saying::Proven(Box::new(certified))
        }),
        None => Saying::Nothing,
    }
}

/// What the member of `shard` whose `turn` it is answers to `call`.
async fn ask(client: &impl Shards, (shard, turn): (ShardId, usize), call: Call) -> Option<Reply> {
    let members = client.holders(shard)?;
    let first = turn.checked_rem(members.len())?;
    let id: NodeId = *members.iter().nth(first)?;
    client.ask_one(id, Request::Shard(shard, call)).await
}
