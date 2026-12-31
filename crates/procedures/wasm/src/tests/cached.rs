//! What an app asks its engine for that is kept for the calls after it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use oleaph_shard::{Reading, ShardState};
use oleaph_storage::{
    Access, Allowance, Call, Command, Deadline, Digest, Graphing, Interpreted, Kept, Worked,
    Working,
};

use super::engine::{app, asking, told};
use super::graph::{command, text};
use super::interpreting;

/// Keeps every result, and tells how often the work on one ended.
#[derive(Debug, Default)]
pub(super) struct Shelf {
    results: Mutex<HashMap<Vec<u8>, Arc<[u8]>>>,
    /// What the work on each came to, and whether it cost something.
    ended: Mutex<Vec<(bool, bool)>>,
}

impl Shelf {
    /// What the work on each result came to so far: whether it was kept.
    pub(super) fn kept(&self) -> Vec<bool> {
        let ended = self.ended.lock().unwrap();
        ended.iter().map(|(kept, _cost)| *kept).collect()
    }
}

impl Working for Shelf {
    fn recall(&self, question: &[u8]) -> Option<Arc<[u8]>> {
        self.results.lock().unwrap().get(question).cloned()
    }

    fn end(&self, question: &[u8], worked: Option<(Arc<[u8]>, u64)>) {
        let cost = worked.as_ref().map(|(_, cost)| *cost > 0);
        let ended = (worked.is_some(), cost.unwrap_or_default());
        self.ended.lock().unwrap().push(ended);
        if let Some((result, _)) = worked {
            let mut results = self.results.lock().unwrap();
            let former = results.insert(question.to_vec(), result);
            drop(results);
            assert_eq!(former, None, "it was there");
        }
    }
}

/// What a call that only reads replies that asks each of `queries`, whose
/// results `shelf` keeps, and the fuel that it burns.
pub(super) fn run(shelf: &Arc<Shelf>, queries: &[&str]) -> (String, u64) {
    run_as(Access::Read, shelf, queries)
}

/// The same, of a call that may do what `access` says.
pub(super) fn run_as(access: Access, shelf: &Arc<Shelf>, queries: &[&str]) -> (String, u64) {
    let args = queries.iter().map(|query| query.as_bytes().to_vec());
    let called = (String::new(), args.collect());
    let (reply, burned) = run_app(app(), &ShardState::default(), shelf, (access, called));
    (String::from_utf8(reply.into_bytes()).unwrap(), burned)
}

/// What the app `body` replies to a call of a procedure with arguments, which
/// may do what the access says, on `state`, and the fuel that it burns.
pub(super) fn run_app(
    body: Vec<u8>,
    state: &ShardState,
    shelf: &Arc<Shelf>,
    (access, (procedure, args)): (Access, (String, Vec<Vec<u8>>)),
) -> (Interpreted, u64) {
    interpreting();
    let digest = Digest::component(&body);
    let kept = Kept::installed(Some(body.into()), Allowance::DEFAULT, digest);
    let kept = kept.reaching(Some(access));
    let kept = kept.keeping(Worked::from(Arc::clone(shelf)));
    let call = Call::app(
        "shop".parse().unwrap(),
        procedure.into_bytes(),
        Vec::new(),
        args,
    );
    let call = call.with_access(access);
    let mut sketch = Reading::from(state).sketch();
    let graph: &mut (dyn Graphing + Send) = &mut sketch;
    let mut keys = state.kv();
    let ran = kept.run_beside(&call, Deadline::from_millis(5), (&mut keys, graph));
    let ran = ran.unwrap().unwrap();
    let burned = ran.burned();
    (ran.into_parts().0, burned)
}

/// As [`run`], the reply alone.
pub(super) fn read(shelf: &Arc<Shelf>, queries: &[&str]) -> String {
    run(shelf, queries).0
}

#[test]
fn an_answer_is_kept_for_the_call_after() {
    let shelf = Arc::default();
    // An engine of its own answers, which knows nothing of what the call asked
    // before.
    let first = read(&shelf, &["one", "~two", "~three", "four"]);
    assert_eq!(first, "1 one\n1 two\n1 three\n2 four");
    let ended = shelf.ended.lock().unwrap().clone();
    assert_eq!(ended, [(true, true), (true, true)]);
    let again = read(&shelf, &["~two", "~three"]);
    assert_eq!(again, "1 two\n1 three");
    assert_eq!(*shelf.ended.lock().unwrap(), ended, "none was worked out");
}

#[test]
fn an_answer_is_paid_for_by_its_length_whether_it_was_there_or_not() {
    let shelf = Arc::default();
    let long = "~".to_owned() + &"x".repeat(100_000);
    let (first, again) = (run(&shelf, &[&long]).1, run(&shelf, &[&long]).1);
    let short = Arc::default();
    let (before, after) = (run(&short, &["~x"]).1, run(&short, &["~x"]).1);
    assert_eq!(after, before);
    assert_eq!(first, again);
    assert!(again > after + 100_000);
}

//= docs/queries.md#answers-that-are-kept
//# A query that asks for the time runs each time
#[test]
fn what_is_of_the_call_alone_is_not_kept() {
    let shelf = Arc::default();
    assert_eq!(read(&shelf, &["~w"]), "5000000");
    let drawn = read(&shelf, &["~d"]);
    assert!(drawn.starts_with('['), "{drawn}");
    // One that has no answer is not kept either.
    assert_eq!(read(&shelf, &["~"]), "nothing asked");
    assert_eq!(*shelf.ended.lock().unwrap(), [(false, false); 3]);
}

#[test]
fn an_answer_that_may_be_kept_changes_nothing() {
    let mut state = ShardState::default();
    let queries = ["~lPerson", "~q\x01seq", "~s\x01seq", "~m"];
    for (version, query) in (1..).zip(queries) {
        assert_eq!(told(&mut state, version, query.into()), b"read-only");
        assert_eq!(read(&Arc::default(), &[query]), "read-only");
    }
    assert_eq!(told(&mut state, 9, b"lPerson".to_vec()), b"learnt");
}

#[test]
fn a_call_that_writes_asks_its_own_engine() {
    let mut state = ShardState::default();
    let queries = ["one", "~two", "lPerson", "~three"].map(|query| query.as_bytes().to_vec());
    let outcome = command(&mut state, 1, Command::Call(asking(&queries)));
    assert_eq!(text(&outcome), "1 one\n2 two\nlearnt\n4 three");
}
