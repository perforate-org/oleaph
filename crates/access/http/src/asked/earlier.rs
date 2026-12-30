//! What a version of an app that ran before still has, for pages that were
//! open as another took its place.

use hyper::{HeaderMap, Method};
use oleaph_shard::SpaceId;

use super::Visit;
use super::rates::Tab;
use crate::Apps;
use crate::answer::Answer;
use crate::asked::numbered::called;

/// What `answer`, of the handler that `visit` is to on `space` to a request of
/// `head`, comes to, as [`Visit::sent`] says. When it says that an earlier
/// version may have what it does not ([`EARLIER`](crate::EARLIER)), and the
/// request only reads, that is the answer of the last of those that are kept
/// that has it. What they burn is put on `tab`.
pub(crate) async fn sent<A: Apps>(
    visit: &Visit,
    (apps, space, tab): (&A, SpaceId, &Tab),
    head: (&Method, &HeaderMap),
    answer: Answer,
) -> Answer {
    let reads = matches!(*head.0, Method::GET | Method::HEAD);
    if reads && !visit.tries() && answer.defers() {
        let kept = apps.earlier(space, visit.app()).await;
        // The one that answered is the first, unless they get another.
        let answered = visit.given().or_else(|| kept.first().copied());
        let others = kept.into_iter().filter(|kept| Some(*kept) != answered);
        for edition in others {
            let visit = visit.beside(edition);
            let Ok(call) = visit.clone().call(head.0, head.1, Vec::new()) else {
                break;
            };
            let earlier = Answer::visited(called(apps, (space, call), tab).await);
            if earlier.succeeds() {
                return visit.sent(apps, space, head, earlier).await;
            }
        }
    }
    visit.sent(apps, space, head, answer).await
}
