//! What a member answers those who bring one shard the word of an app on
//! another.

use oleaph_bft::Hearsay;
use oleaph_bft::dag::{Hears as _, Host, Replica};
use oleaph_codec::Reader;
use oleaph_consensus::Error;
use oleaph_crypto::Word;
use oleaph_storage::Deadline;

use super::apps::unvouched;
use crate::remote::{Hearing, Noted, Reply};

/// The answer of `replica` to `asked`.
pub(super) async fn answer<H: Host>(replica: &Replica<H>, asked: &Hearing) -> Reply {
    match asked {
        Hearing::Said(word, since) => said(replica, word, *since).await,
        Hearing::Told(hearsay) => hear(replica, hearsay).await,
        Hearing::Stands(word) => stands(replica, word),
    }
}

/// Whether the shard of `replica` takes requests under `word`.
fn stands<H: Host>(replica: &Replica<H>, word: &[u8]) -> Reply {
    let Ok(word) = Word::decode(&mut Reader::new(word)) else {
        return Reply::Failed("not a word".to_owned());
    };
    match replica.stands(&word) {
        Ok(()) => Reply::Noted(Noted::Taken),
        Err(why) => unvouched(&why),
    }
}

/// What the app says of `word` whose word it is, as `replica` proves it, once
/// its committee vouches for it at `since` or later.
async fn said<H: Host>(replica: &Replica<H>, word: &[u8], since: Deadline) -> Reply {
    let Ok(word) = Word::decode(&mut Reader::new(word)) else {
        return Reply::Failed("not a word".to_owned());
    };
    let certified = match replica.said(&word, since).await {
        Ok(certified) => certified,
        Err(Error::Misrouted { shard }) => return Reply::Misrouted(*shard),
        Err(_) => return Reply::NoReplica,
    };
    let bytes = certified.and_then(|certified| {
        let mut bytes = Vec::new();
        certified.encode(&mut bytes).ok()?;
        Some(bytes)
    });
    bytes.map_or(Reply::Uncertified, Reply::Certified)
}

/// Gives the shard of `replica` the `hearsay`, and tells whether it took it.
async fn hear<H: Host>(replica: &Replica<H>, hearsay: &[u8]) -> Reply {
    if Hearsay::decode(hearsay).is_err() {
        return Reply::Failed("nothing about a word".to_owned());
    }
    match replica.carry(hearsay.to_vec()).await {
        Ok(()) => Reply::Noted(Noted::Taken),
        // Another member may have room.
        Err(Error::Busy) => Reply::NoReplica,
        Err(why) => Reply::Noted(Noted::Refused(why.to_string())),
    }
}
