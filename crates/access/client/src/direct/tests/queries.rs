//! Calls that only read.

use futures_util::FutureExt as _;
use oleaph_meta::Assurance;
use oleaph_shard::SpaceId;
use oleaph_storage::{Abort, Chance, Deadline, Interpreted, Outcome, Reads, Stamp, Version};

use super::super::Direct;
use super::{Scripted, misrouted, shard};
use crate::remote::{Call, Reply};
use crate::shards::{Error, Shards};

/// `calls`, with queries that draw of nothing, as what they do is new each time.
fn undrawn(calls: Vec<Call>) -> Vec<Call> {
    let undrawn = |call| match call {
        Call::Query(query) => Call::Query(Box::new(query.drawing_from(Chance::Missing))),
        other @ (Call::Begin | _) => other,
    };
    calls.into_iter().map(undrawn).collect()
}

//= docs/apps.md#byzantine-fault-tolerant-spaces
//# it is answered once `f + 1` members give the same answer at the same
//# version
#[test]
fn an_app_s_call_that_only_reads_is_answered_at_an_agreed_version() {
    use oleaph_storage::{Access, Caller};
    let call = crate::fixture::call("get", &["a"]).with_access(Access::Read);
    let asked = |made: &oleaph_storage::Call, reply: Reply| {
        let begun = || Reply::Begun {
            shard: shard(),
            at: Version::new(7),
        };
        let shards = Scripted {
            assurance: Some(Assurance::Bft),
            ..Scripted::new([begun(), reply])
        };
        let ran = Direct::new(&shards)
            .run_call(SpaceId::DEFAULT, made)
            .now_or_never()
            .expect("ready");
        let calls = shards.calls.lock().clone();
        (ran, undrawn(calls))
    };
    let done = || {
        Reply::Applied(Outcome::Called {
            at: Stamp::new(Version::new(7), Deadline::ZERO),
            reply: Interpreted::Replied(b"ok".to_vec()),
            burned: 0,
        })
    };
    let query = crate::remote::Query::new(
        Version::new(7),
        Shards::now(&Scripted::default()),
        call.clone(),
    )
    .unwrap();
    assert_eq!(
        asked(&call, done()),
        (
            Ok(Interpreted::Replied(b"ok".to_vec())),
            vec![Call::Begin, Call::Query(Box::new(query))]
        )
    );
    assert_eq!(
        asked(&call, Reply::Applied(Outcome::Aborted(Abort::Uninstalled))).0,
        Err(Error::Refused(Abort::Uninstalled))
    );
    let signed = call.by(Caller::Principal(oleaph_crypto::Principal::of(
        &oleaph_crypto::SigningKey::from_seed(oleaph_crypto::Algorithm::Ed25519, [1; 32])
            .verifying_key(),
    )));
    assert!(
        matches!(asked(&signed, done()).1.first(), Some(Call::Propose(_))),
        "a caller has to sign for it"
    );
}

#[test]
fn a_query_reads_what_the_replica_beside_the_client_applied_last() {
    let call = crate::fixture::call("get", &["a"]).with_access(oleaph_storage::Access::Read);
    let done = || {
        Reply::Applied(Outcome::Called {
            at: Stamp::new(Version::new(9), Deadline::ZERO),
            reply: Interpreted::Replied(b"ok".to_vec()),
            burned: 0,
        })
    };
    let query = |at| {
        let now = Shards::now(&Scripted::default());
        let query = crate::remote::Query::new(Version::new(at), now, call.clone());
        Call::Query(Box::new(query.unwrap()))
    };
    let asked = |replies: Vec<Reply>| {
        let shards = Scripted {
            assurance: Some(Assurance::Bft),
            applied: Some((shard(), Version::new(9))),
            ..Scripted::new(replies)
        };
        let ran = Direct::new(&shards).run_call(SpaceId::DEFAULT, &call);
        let ran = ran.now_or_never().expect("ready");
        assert_eq!(ran, Ok(Interpreted::Replied(b"ok".to_vec())));
        shards.calls.lock().clone()
    };
    let [one, another] = [(); 2].map(|()| asked(vec![done()]));
    assert_ne!(one, another, "each draws of something else");
    assert_eq!(undrawn(one), [query(9)], "with no begin");
    // The members do not answer at a version they have not applied.
    let behind = Scripted {
        assurance: Some(Assurance::Bft),
        applied: Some((shard(), Version::new(9))),
        ..Scripted::new([])
    };
    let ran = Direct::new(&behind).run_call(SpaceId::DEFAULT, &call);
    let _unanswered = ran.now_or_never().expect("ready").unwrap_err();
    let calls = undrawn(behind.calls.lock().clone());
    assert_eq!(calls, [query(9), Call::Begin], "then as with none beside");
}

//= docs/apps.md#let-one-node-answer-reads
//# the node that is asked runs the call alone and passes on what it replied
//= docs/apps.md#let-one-node-answer-reads
//# When the node cannot answer alone, the members agree after all.
#[test]
fn an_app_that_chose_so_is_read_on_the_node_that_was_asked_alone() {
    let call = crate::fixture::call("get", &["a"]).with_access(oleaph_storage::Access::Read);
    let called = |reply: &[u8]| {
        Reply::Applied(Outcome::Called {
            at: Stamp::new(Version::new(9), Deadline::ZERO),
            reply: Interpreted::Replied(reply.to_vec()),
            burned: 7,
        })
    };
    let asked = |reads, alone: Option<Reply>| {
        let shards = Scripted {
            assurance: Some(Assurance::Bft),
            applied: Some((shard(), Version::new(9))),
            alone,
            ..Scripted::new([called(b"agreed")])
        };
        let ran = Direct::new(&shards).run_metered(SpaceId::DEFAULT, &call, reads);
        let ran = ran.now_or_never().expect("ready");
        (ran, shards.calls.lock().len())
    };
    let one = Reads::OneNode;
    let replied = |reply: &[u8]| {
        let reply = Interpreted::Replied(reply.to_vec());
        Ok(oleaph_storage::Metered::new(reply, 7))
    };
    let alone = || Some(called(b"alone"));
    assert_eq!(asked(one, alone()), (replied(b"alone"), 0));
    let agreed = (replied(b"agreed"), 1);
    assert_eq!(asked(Reads::Agreed, alone()), agreed, "the default");
    assert_eq!(asked(one, None), agreed, "it has no reply");
    let aborted = Some(Reply::Applied(Outcome::Aborted(Abort::Uninstalled)));
    let refused = Err(Error::Refused(Abort::Uninstalled));
    assert_eq!(asked(one, aborted), (refused, 0), "its word");
}

#[test]
fn a_shard_tells_how_an_app_it_installed_meets_the_web() {
    use oleaph_storage::Face;
    let app = crate::fixture::shop();
    // The space moved to another shard since.
    let faced = |reply: Reply| {
        let shards = Scripted::new([misrouted(), reply]);
        let face = Direct::new(&shards)
            .face(SpaceId::DEFAULT, &app.clone().into())
            .now_or_never()
            .expect("ready");
        assert_eq!(
            *shards.calls.lock(),
            vec![Call::Face(app.clone().into()); 2]
        );
        face
    };
    let handler = crate::Faced::new(Face::Handler, oleaph_storage::Bodies::MOST);
    let digest = oleaph_storage::Digest::component(b"handler");
    assert_eq!(
        faced(Reply::Face(digest, handler.clone())),
        Ok((digest, handler))
    );
    assert_eq!(
        faced(Reply::Refused(Abort::Uninstalled)),
        Err(Error::Refused(Abort::Uninstalled))
    );
}
