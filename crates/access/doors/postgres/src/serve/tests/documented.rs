//! What the page of what works in SQL promises, kept.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::thread;

use oleaph_support_pages::{Page, Works};

use super::client::{Client, over};

/// What `client` is told of `example`, by one who made what `page` starts
/// with.
fn told(page: &Page, example: &str) -> String {
    let mut told = String::new();
    over(1, async |server| {
        let mut client = Client::of(server).await;
        let made = client.sql(&page.before().join(";")).await;
        assert!(!made.contains("error"), "{made}");
        told = client.sql(example).await;
    });
    told
}

/// The class of the error that `told` tells of, if it does.
fn refusal(told: &str) -> Option<&str> {
    told.split_once("error ")?.1.get(..2)
}

/// What the page is wrong about, if it is, where `example` ends as `told`.
fn wrong(works: Works, example: &str, told: &str) -> Option<String> {
    let right = match (works, refusal(told)) {
        (Works::Yes, None) => true,
        // Not supported, a value that is not taken, what depends on it, and
        // what is not known: not a transaction that lost, or a server that
        // broke.
        (Works::No, Some(class)) => ["0A", "22", "2B", "42"].contains(&class),
        (Works::Yes, Some(_)) | (Works::No, None) => false,
    };
    (!right).then(|| format!("{works:?}: {example}\n    {told}"))
}

#[test]
fn the_page_of_sql_tells_what_works() {
    let page = Page::read(include_str!("../../../../../../../docs/support/sql.md"));
    let examples: Vec<(Works, &str)> = [Works::Yes, Works::No]
        .into_iter()
        .flat_map(|works| page.examples(works).map(move |example| (works, example)))
        .collect();
    assert!(examples.len() > 200, "{}", examples.len());
    let (next, all_wrong) = (AtomicUsize::new(0), Mutex::new(Vec::new()));
    let some = || {
        while let Some((works, example)) = examples.get(next.fetch_add(1, Relaxed)) {
            let wrong = wrong(*works, example, &told(&page, example));
            all_wrong.lock().unwrap().extend(wrong);
        }
    };
    // Each example takes a cluster of its own, so several are tried at once.
    thread::scope(|scope| {
        for _ in 0..4 {
            let _joined = scope.spawn(some);
        }
    });
    let wrong: Vec<String> = all_wrong.into_inner().unwrap();
    assert!(
        wrong.is_empty(),
        "docs/support/sql.md:\n{}",
        wrong.join("\n")
    );
}
