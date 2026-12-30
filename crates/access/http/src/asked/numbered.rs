//! Calls that have the number of the request they are made for.

use std::time::SystemTime;

use oleaph_client::Error;
use oleaph_logs::{Moment, RequestId};
use oleaph_shard::SpaceId;
use oleaph_storage::{Call, Deadline, Interpreted};

use super::rates::Tab;
use crate::Apps;

/// What `call` of an app of `space` came to, and the number of the request it
/// was made for, as [`numbered`] gives it. What it burned is put on `tab`.
pub(crate) async fn called(
    apps: &impl Apps,
    (space, call): (SpaceId, Call),
    tab: &Tab,
) -> (Option<RequestId>, Result<Interpreted, Error>) {
    let call = numbered(call, apps.now()).sent_from(tab.sender());
    let request = call.request();
    let ran = apps.call(space, call).await;
    (request, ran.map(|ran| tab.put(ran)))
}

/// `call`, made for a request that came in at `now`. When it has no number of
/// the request yet, as one that nobody signed, it is given one, which goes
/// with it to every replica that runs it.
pub(crate) fn numbered(call: Call, now: SystemTime) -> Call {
    if call.request().is_some() {
        return call;
    }
    let mut random = [0; 10];
    if getrandom::fill(&mut random).is_err() {
        // What is logged of it is found by when it was.
        return call;
    }
    let now = Moment::from_millis(Deadline::of(now).millis());
    call.numbered(RequestId::issued(now, random))
}
