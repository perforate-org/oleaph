//! Calls that only read.

use futures_util::FutureExt as _;
use oleaph_meta::Assurance;
use oleaph_shard::SpaceId;
use oleaph_storage::{Abort, Deadline, Interpreted, Outcome, Stamp, Version};

use super::super::Direct;
use super::{Scripted, misrouted, shard};
use crate::remote::{Call, Reply};
use crate::shards::{Error, Shards};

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
        (ran, calls)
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
    assert_eq!(asked(vec![done()]), [query(9)], "with no begin");
    // The members do not answer at a version they have not applied.
    let behind = Scripted {
        assurance: Some(Assurance::Bft),
        applied: Some((shard(), Version::new(9))),
        ..Scripted::new([])
    };
    let ran = Direct::new(&behind).run_call(SpaceId::DEFAULT, &call);
    let _unanswered = ran.now_or_never().expect("ready").unwrap_err();
    let calls = behind.calls.lock().clone();
    assert_eq!(calls, [query(9), Call::Begin], "then as with none beside");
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
