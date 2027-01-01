//! What an app works out itself that is kept for the calls after it.

use std::sync::Arc;

use oleaph_shard::ShardState;
use oleaph_storage::{Access, Interpreted};

use super::GUEST;
use super::cached::{Shelf, read, run, run_app, run_as};

#[test]
fn a_result_is_worked_out_apart_and_kept_for_the_call_after() {
    let shelf = Arc::<Shelf>::default();
    // Each instance came to one result.
    assert_eq!(read(&shelf, &["=ka", "=kb"]), "1 \n1 ");
    assert_eq!(shelf.kept(), [true, true]);
    assert_eq!(read(&shelf, &["=ka"]), "1 ");
    assert_eq!(shelf.kept().len(), 2, "none was worked out");
    // The engine that a result asks is one of its own.
    assert_eq!(
        read(&shelf, &["one", "=qtwo", "=q~two"]),
        "1 one\n1 two\n1 two"
    );
    assert_eq!(shelf.kept(), [true; 5]);
}

#[test]
fn a_result_is_paid_for_as_it_is_long_whether_it_was_there_or_not() {
    let shelf = Arc::<Shelf>::default();
    let first = run(&shelf, &["=h50000000"]);
    assert_eq!(run(&shelf, &["=h50000000"]), first);
    assert!(first.1 < 5_000_000, "the work is not the call's to pay");
}

#[test]
fn a_result_sees_what_its_call_wrote_and_writes_nothing() {
    for access in [Access::Read, Access::Write] {
        let (said, _) = run_as(access, &Arc::default(), &["=wa"]);
        assert!(said.contains("may not write"), "{said}");
    }
    let shelf = Arc::<Shelf>::default();
    let (said, _) = run_as(Access::Write, &shelf, &["+a", "=ka", "+b", "=kb"]);
    assert_eq!(said, "\n1 a\n\n1 b");
    assert!(shelf.kept().is_empty(), "a call that writes keeps none");
}

//= docs/app-data.md#cache
//# it fails if it asks for the time, for who called or for something random.
#[test]
fn what_is_of_the_call_alone_is_no_result() {
    for access in [Access::Read, Access::Write] {
        for (asked, own) in [
            ("=t", "the time"),
            ("=c", "who called"),
            ("=q~w", "the time"),
            ("=qd", "something random"),
        ] {
            let shelf = Arc::<Shelf>::default();
            let (said, _) = run_as(access, &shelf, &[asked]);
            assert!(said.ends_with(own), "{asked}: {said}");
            assert!(!shelf.kept().contains(&true), "{asked}");
        }
    }
}

#[test]
fn a_result_that_could_not_be_had_is_not_kept() {
    let shelf = Arc::<Shelf>::default();
    assert_eq!(read(&shelf, &["=x"]), "no result x");
    assert_eq!(shelf.kept(), [false]);
    // Nor is one that does without it.
    assert_eq!(read(&shelf, &["=n?x"]), "none");
    assert_eq!(shelf.kept(), [false; 3]);
}

#[test]
fn results_within_each_other_go_so_deep_and_no_further() {
    let shelf = Arc::<Shelf>::default();
    assert_eq!(read(&shelf, &["=n--"]), "deep");
    assert_eq!(shelf.kept(), [true; 3]);
    let said = read(&Arc::default(), &["=n---"]);
    assert_eq!(
        said,
        "ERR too many results are worked out within each other"
    );
}

#[test]
fn what_a_result_was_made_from_is_worked_out_first_to_tell_whether_it_stands() {
    for (asked, said) in [("=n?ka", "1 "), ("=q~two", "1 two")] {
        let shelf = Arc::<Shelf>::default();
        let first = run(&shelf, &[asked]);
        assert_eq!(first.0, said);
        assert_eq!(shelf.kept(), [true; 2], "{asked}");
        shelf.loses_the_inner();
        assert_eq!(run(&shelf, &[asked]), first, "{asked}");
        assert_eq!(shelf.kept(), [true; 3], "{asked}: the inner one alone");
    }
}

#[test]
fn a_result_that_never_ends_ends_its_work_alone() {
    let shelf = Arc::<Shelf>::default();
    let said = read(&shelf, &["=l"]);
    assert_eq!(said, "ERR the procedure ran out of fuel");
    assert_eq!(shelf.kept(), [false]);
    // The call that has none to spare any longer does without.
    let (_, burned) = run(&shelf, &["=l"]);
    assert!(burned < 5_000_000, "{burned}");
}

#[test]
fn what_a_result_within_another_burns_is_gone_too() {
    let shelf = Arc::<Shelf>::default();
    let said = "ERR the procedure ran out of fuel";
    assert_eq!(read(&shelf, &["=n?l"]), "none");
    assert_eq!(read(&shelf, &["=n?l", "=ka"]), said);
    assert_eq!(read(&shelf, &["=ka"]), "1 ", "another call has its own");
}

#[test]
fn an_app_in_rust_keeps_what_its_caches_come_to() {
    let shelf = Arc::<Shelf>::default();
    let state = ShardState::default();
    let ask = |access, procedure: &str, args: &[&str]| {
        let args = args.iter().map(|arg| arg.as_bytes().to_vec()).collect();
        let called = (procedure.to_owned(), args);
        run_app(GUEST.to_vec(), &state, &shelf, (access, called)).0
    };
    let replied = |said: &str| Interpreted::Replied(said.into());
    let written = ask(Access::Write, "left-kept", &["ann", "-7"]);
    assert_eq!(written, replied("0 7"));
    assert!(shelf.kept().is_empty(), "a call that writes keeps none");
    assert_eq!(ask(Access::Read, "left-kept", &["ann"]), replied("0 0"));
    assert_eq!(shelf.kept(), [true], "the second was there");
    let Interpreted::Failed(late) = ask(Access::Read, "late", &[]) else {
        panic!("it has a result");
    };
    assert!(late.ends_with(b"the time"));
}
