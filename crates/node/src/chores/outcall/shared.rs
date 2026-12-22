//! Sending the requests of a BFT shard's apps, as one of its members.
//!
//! The app is handed what one member more than may be faulty was answered
//! alike, so that many send each request at first, and each gives what
//! came back to the shard, signed. The others hold back, and send it only
//! once those answered and did not agree, or [`HOLDS`] passed. All send the
//! same `Idempotency-Key`, so that a server that heeds it does what is
//! asked once.
//!
//! An answer says when it was made and by which server in its headers, so
//! that no two are quite alike: a member gives its status, its body and
//! its `content-type` alone.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use oleaph_bft::Turn;
use oleaph_http::Sender;
use oleaph_net::BftReplica;
use oleaph_shard::ShardId;
use oleaph_storage::{Deadline, OutcallId, Outcalled, Request, Response};

/// How long a member that is not among the first to send a request waits
/// for those that are, in milliseconds.
const HOLDS: u64 = 3_000;

/// Since when this node holds back each request it is not the first to
/// send.
#[derive(Debug, Default)]
pub(super) struct Late(BTreeMap<(ShardId, OutcallId), Deadline>);

impl Late {
    /// Whether to send the request `asked` at `now`, on this `turn`.
    pub(super) fn sends(&mut self, asked: (ShardId, OutcallId), turn: Turn, now: Deadline) -> bool {
        if turn == Turn::Now {
            return true;
        }
        let since = *self.0.entry(asked).or_insert(now);
        now.millis() >= since.millis().saturating_add(HOLDS)
    }

    /// Forgets the requests that are none of `awaited`.
    pub(super) fn clear_but(&mut self, awaited: &BTreeSet<(ShardId, OutcallId)>) {
        self.0.retain(|asked, _| awaited.contains(asked));
    }
}

/// Sends the request `id` with `sender`, and gives `replica`'s shard what
/// came back.
pub(super) async fn fetch(
    sender: Sender,
    replica: Arc<BftReplica>,
    id: OutcallId,
    request: Request,
) {
    let allowed = replica.destinations();
    let fetched = sender.send(id, &request, &allowed).await;
    let outcalled = Outcalled::new(id, fetched.map(plain));
    // An answer the shard did not take is fetched again on a later look, if
    // the app awaits it still.
    drop(replica.answer(&outcalled).await);
}

/// `response` with none of its headers but `content-type`.
fn plain(response: Response) -> Response {
    let (status, mut headers, body) = response.into_parts();
    headers.retain(|(name, _)| name.eq_ignore_ascii_case("content-type"));
    Response::new(status, headers, body)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use oleaph_bft::Turn;
    use oleaph_shard::ShardId;
    use oleaph_storage::{Deadline, OutcallId, Response, Version};

    use super::{HOLDS, Late, plain};

    #[test]
    fn a_plain_response_keeps_the_kind_of_its_body_and_no_other_header() {
        let header = |name: &str| (name.into(), b"v".to_vec());
        let headers = vec![header("date"), header("Content-Type"), header("x-id")];
        let response = plain(Response::new(200, headers, b"body".to_vec()));
        let kept = vec![header("Content-Type")];
        assert_eq!(response, Response::new(200, kept, b"body".to_vec()));
    }

    #[test]
    fn a_member_not_among_the_first_holds_back_a_while() {
        let mut late = Late::default();
        let start = Deadline::new(10);
        let asked = |shard| (ShardId::new(shard), OutcallId::new(Version::new(2), 0));
        assert!(late.sends(asked(1), Turn::Now, start), "among the first");
        assert!(!late.sends(asked(1), Turn::Later, start));
        let held = Deadline::new(10 + HOLDS);
        let sooner = Deadline::new(9 + HOLDS);
        assert!(!late.sends(asked(1), Turn::Later, sooner));
        assert!(
            !late.sends(asked(2), Turn::Later, held),
            "another since then"
        );
        assert!(late.sends(asked(1), Turn::Later, held));
        late.clear_but(&BTreeSet::from([asked(2)]));
        assert!(!late.sends(asked(1), Turn::Later, held), "forgotten");
        let twice = Deadline::new(10 + 2 * HOLDS);
        assert!(late.sends(asked(2), Turn::Later, twice), "kept");
    }
}
