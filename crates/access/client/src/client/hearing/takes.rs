//! Whether a space takes the word of an app for who signed in, for a node that
//! answers requests itself: a query, an object, or a call of an app of a crash
//! fault tolerant space.
//!
//! The shards of a Byzantine fault tolerant space tell that of themselves, and
//! `f + 1` of their members are believed. Those of a crash fault tolerant one
//! keep no words, so the client looks whether the space takes the sign-ins of
//! the app, as the registry says, and whether the app says now that it gave the
//! word.

use oleaph_bft::Certified;
use oleaph_crypto::Word;
use oleaph_meta::Assurance;
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{
    Abort, Barred, Deadline, Given, Prefix, SignInApp, SignIns, Whereabouts, group,
};

use super::{Known, Saying, Seeks, first_of, heard, is_unheard, says};
use crate::direct::Direct;
use crate::remote::{Call, Hearing, Noted, Reply};

/// How often at most a shard is asked what its app says of a word.
const ASKS: usize = 4;

/// What tells which words the spaces take.
pub(in crate::client) trait Takes: Seeks {
    /// The apps whose sign-ins the crash fault tolerant `space` takes.
    fn sign_ins(&self, space: SpaceId) -> SignIns;

    /// The shard that the Byzantine fault tolerant `space` shares with others,
    /// and which of its keys are the space's: `None` when it shares none.
    fn lodging_of(&self, space: SpaceId) -> Option<(ShardId, Prefix)>;

    /// The shards of `space`.
    fn shards_of(&self, space: SpaceId) -> Vec<ShardId>;

    /// What enough members of `shard` answer alike to `call`.
    fn agreed(&self, shard: ShardId, call: Call) -> impl Future<Output = Option<Reply>> + Send;

    /// What `leaf` of `shard` holds, as `certified` proves of a moment that is not
    /// before `since`.
    fn proven_since(
        &self,
        shard: ShardId,
        leaf: Vec<u8>,
        certified: (&Certified, Deadline),
    ) -> impl Future<Output = Option<Vec<u8>>> + Send;
}

/// Whether `space` takes `word` now, as `client` finds out.
pub(in crate::client) async fn takes(client: &impl Takes, space: SpaceId, word: &Word) -> bool {
    let (Some(to), Some(issuer)) = (
        Whereabouts::read(word.audience()),
        SignInApp::read(word.issuer()),
    ) else {
        return false;
    };
    match client.assurance(space) {
        Some(Assurance::Cft) => {
            to == Whereabouts::new(space, None)
                && is_timely(word, client.now())
                && admits(client, space, &issuer).await
                && gives(client, &issuer, word).await
                && !is_out(client, space, word).await
        }
        Some(Assurance::Bft) => {
            let shard = match client.lodging_of(space) {
                Some((shard, area)) => (to.area() == Some(&area)).then_some(shard),
                None if to == Whereabouts::new(space, None) => {
                    client.seek((space, b""), Known::Well).await
                }
                None => None,
            };
            match shard {
                Some(shard) => stands(client, shard, word).await,
                None => false,
            }
        }
        Some(_) | None => false,
    }
}

/// Whether the crash fault tolerant `space` takes the sign-ins of `issuer`: it
/// may do so only since this client looked last.
async fn admits(client: &impl Takes, space: SpaceId, issuer: &SignInApp) -> bool {
    if client.sign_ins(space).admit(issuer) {
        return true;
    }
    let _shards = client.refresh().await;
    client.sign_ins(space).admit(issuer)
}

/// Whether whoever is signed in by `word` may have signed out of the crash fault
/// tolerant `space` itself.
async fn is_out(client: &impl Takes, space: SpaceId, word: &Word) -> bool {
    let key = group::signed_out(&word.digest());
    !matches!(Direct::new(client).get(space, &key).await, Ok(None))
}

/// Whether `word` lasts at `now`, and no longer than words may.
fn is_timely(word: &Word, now: Deadline) -> bool {
    let until = Deadline::from_nanos(word.delegation().expiration());
    !until.has_passed(now) && until <= now.after(SignIns::LONGEST)
}

/// Whether `shard` takes requests under `word`, once it heard what the app says
/// of it.
pub(super) async fn stands(client: &impl Takes, shard: ShardId, word: &Word) -> bool {
    let mut bytes = Vec::new();
    if word.encode(&mut bytes).is_err() {
        return false;
    }
    let ask = || client.agreed(shard, Call::Hearing(Hearing::Stands(bytes.clone())));
    // Members that hear of it one after another do not answer alike meanwhile.
    let asked = || async { Some(ask().await.unwrap_or(UNHEARD)) };
    let is_refused: fn(&Reply) -> bool = is_unheard;
    let first = asked().await;
    let came = heard(client, (shard, word), (first, is_refused), asked).await;
    matches!(came, Some(Reply::Noted(Noted::Heard)))
}

/// What members answer that have not heard the word they are asked of.
const UNHEARD: Reply = Reply::Refused(Abort::Barred(Barred::Unheard));

/// Whether `issuer` says now that it gave `word`, and did not take it back.
async fn gives(client: &impl Takes, issuer: &SignInApp, word: &Word) -> bool {
    let leaf = issuer.leaf(word.said());
    let space = issuer.place().space();
    let held = if client.assurance(space) == Some(Assurance::Cft) {
        Direct::new(client).get(space, &leaf).await.ok().flatten()
    } else {
        proved(client, (space, leaf), word).await
    };
    held.and_then(|held| Given::read(&held)) == Some(Given::Stands)
}

/// What the Byzantine fault tolerant `space` proves that `leaf`, which says what
/// `word` is, holds now.
async fn proved(
    client: &impl Takes,
    (space, leaf): (SpaceId, Vec<u8>),
    word: &Word,
) -> Option<Vec<u8>> {
    let since = client.now();
    let mut known = Known::Well;
    let first = first_of(&word.digest());
    for turn in 0..ASKS {
        let shard = client.seek((space, &leaf), known).await?;
        match says(client, (shard, word), (since, first.saturating_add(turn))).await {
            Saying::Astray => known = Known::Wrong,
            Saying::Nothing => {}
            Saying::Proven(certified) => {
                let held = client
                    .proven_since(shard, leaf.clone(), (&certified, since))
                    .await;
                if held.is_some() {
                    return held;
                }
            }
        }
    }
    None
}
