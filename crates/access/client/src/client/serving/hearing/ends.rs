//! How someone who is signed in by the word of an app signs out of a space before
//! the word ends.
//!
//! A Byzantine fault tolerant shard hears it from their key, as its members
//! believe no node, or from the app, and keeps it until the word ends. A
//! shard that did not hear of the word yet is brought it first: else
//! whoever has the key could still bring it later. A crash fault
//! tolerant space keeps it under a key of its own, which every node looks at
//! before it takes the word.

use oleaph_bft::Hearsay;
use oleaph_crypto::Word;
use oleaph_meta::Assurance;
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{Deadline, Lifetime, WriteBatch, group};

use super::takes::{Takes, stands, takes};
use super::{Known, Told, ask, first_of, is_told, tell};
use crate::Ending;
use crate::direct::Direct;
use crate::remote::{Call, Hearing};

/// How many members of a shard are told at most.
const TELLS: usize = 8;

/// Has `space` take `word` no more, as `ending` says: whether it does not.
pub(in crate::client) async fn ends(
    client: &impl Takes,
    space: SpaceId,
    (word, ending): (&Word, &Ending),
) -> bool {
    if let Ending::Key(signature) = ending
        && !word.is_ended_by(signature)
    {
        return false;
    }
    match client.assurance(space) {
        Some(Assurance::Cft) => {
            if !takes(client, space, word).await {
                return true;
            }
            matches!(ending, Ending::Key(_)) && goes(client, space, word).await
        }
        Some(Assurance::Bft) => {
            let shards = client
                .lodging_of(space)
                .map_or_else(|| client.shards_of(space), |(shard, _)| vec![shard]);
            let mut ended = !shards.is_empty();
            for shard in shards {
                ended &= ends_on(client, shard, (word, ending)).await;
            }
            ended
        }
        Some(_) | None => false,
    }
}

/// Has the crash fault tolerant `space` keep that whoever is signed in by `word`
/// signed out: whether it does.
async fn goes(client: &impl Takes, space: SpaceId, word: &Word) -> bool {
    let until = Deadline::from_nanos(word.delegation().expiration());
    let key = group::signed_out(&word.digest());
    let batch = WriteBatch::new().put_for(key, Vec::new(), Lifetime::Until(until));
    Direct::new(client).store(space, batch).await.is_ok()
}

/// Has `shard` take `word` no more, as `ending` says: whether it does not.
async fn ends_on(client: &impl Takes, shard: ShardId, (word, ending): (&Word, &Ending)) -> bool {
    for turn in 0..TELLS {
        let told = match ending {
            Ending::App => {
                let known = if turn == 0 { Known::Well } else { Known::Wrong };
                let told = tell(client, shard, (word, known), turn).await;
                matches!(told, Told::Heard)
            }
            // Which brings it the word, if it did not hear of it.
            Ending::Key(_) if !stands(client, shard, word).await => return true,
            Ending::Key(signature) => {
                let hearsay = Hearsay::farewell(word.clone(), signature.as_ref().clone());
                let Ok(bytes) = hearsay.encode() else {
                    return false;
                };
                let turn = first_of(&word.digest()).saturating_add(turn);
                let call = Call::Hearing(Hearing::Told(bytes));
                is_told(ask(client, (shard, turn), call).await.as_ref())
            }
        };
        if told && !stands(client, shard, word).await {
            return true;
        }
    }
    false
}
