//! Calls across two shards that find results which are kept beside them.

use crate::shards::results::{Drawn, Later, Remains, Results, Work};

use super::paying::{Bank, TAKES, pair};
use super::*;

/// What is asked of whoever keeps results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asked {
    Kept,
    Drawn,
    Remains,
}

/// Keeps one result, and says what it is told to.
#[derive(Debug, Clone, Default)]
struct Shelf {
    kept: Option<&'static str>,
    drawn: Option<&'static str>,
    log: Arc<Mutex<Vec<Asked>>>,
    /// Whether what it gives is right still.
    stands: Stands,
}

#[derive(Debug, Clone, Copy, Default)]
enum Stands {
    #[default]
    Yes,
    No,
}

/// What a result was made from.
#[derive(Debug)]
struct Made(Arc<Mutex<Vec<Asked>>>, Stands);

impl Remains for Made {
    fn is_over(&self) -> bool {
        false
    }

    fn remains(&self) -> Later<'_, bool> {
        self.0.lock().push(Asked::Remains);
        Box::pin(std::future::ready(matches!(self.1, Stands::Yes)))
    }
}

impl Shelf {
    fn give(&self, result: Option<&str>) -> Option<Drawn> {
        let made = Arc::new(Made(Arc::clone(&self.log), self.stands));
        result.map(|result| Drawn::new(result.as_bytes().into(), made))
    }
}

impl Results for Shelf {
    fn kept(&self, work: &Work) -> Option<Drawn> {
        assert_eq!(work.space(), SpaceId::DEFAULT);
        assert_eq!(work.digest(), Some(Digest::component(b"shop")));
        let question = b"app/shop/a".as_slice();
        let name = work.name();
        let mut parts = name.iter().flat_map(|name| name.windows(question.len()));
        assert!(parts.any(|part| part == question));
        self.log.lock().push(Asked::Kept);
        self.give(self.kept)
    }

    fn drawn(&self, _work: Work) -> Later<'_, Option<Drawn>> {
        self.log.lock().push(Asked::Drawn);
        Box::pin(std::future::ready(self.give(self.drawn)))
    }
}

/// What a call that asks for a result replies as `access` lets it where `shelf`
/// keeps them, and what that is asked.
fn came(shelf: &Shelf, access: Access) -> (String, Vec<Asked>) {
    let [cft, bft] = [Assurance::Cft, Assurance::Bft].map(|assurance| on(shelf, access, assurance));
    assert_eq!(cft, bft);
    cft
}

/// [`came`], on shards kept as `assurance` says.
fn on(shelf: &Shelf, access: Access, assurance: Assurance) -> (String, Vec<Asked>) {
    let pair = Pair::halved(HALF, assurance);
    let log = Arc::clone(&shelf.log);
    let results: Arc<dyn Results> = Arc::new(shelf.clone());
    let call = crate::fixture::call("kept", &["app/shop/a"]).with_access(access);
    let direct = Direct::new(&pair).keeping(Some(&results));
    let ran = direct.run_call(SpaceId::DEFAULT, &call).now_or_never();
    let Ok(Interpreted::Replied(reply)) = ran.expect("ready") else {
        panic!("it replies");
    };
    let asked = mem::take(&mut *log.lock());
    (String::from_utf8(reply).unwrap(), asked)
}

#[test]
fn a_call_takes_what_is_kept_and_asks_once_whether_it_stands() {
    let shelf = Shelf {
        kept: Some("5"),
        ..Shelf::default()
    };
    let asked = vec![Asked::Kept, Asked::Remains];
    assert_eq!(came(&shelf, Access::Read), ("kept 5".into(), asked));
}

#[test]
fn what_is_not_kept_is_worked_out_for_all() {
    let shelf = Shelf {
        drawn: Some("7"),
        ..Shelf::default()
    };
    let asked = vec![Asked::Kept, Asked::Drawn, Asked::Remains];
    assert_eq!(came(&shelf, Access::Read), ("kept 7".into(), asked));
}

#[test]
fn a_call_does_without_what_cannot_be_kept() {
    let asked = vec![Asked::Kept, Asked::Drawn];
    let came = came(&Shelf::default(), Access::Read);
    assert_eq!(came, ("nowhere 1".into(), asked));
}

#[test]
fn a_call_whose_results_change_all_the_while_does_without_in_the_end() {
    let shelf = Shelf {
        kept: Some("5"),
        stands: Stands::No,
        ..Shelf::default()
    };
    let asked = [Asked::Kept, Asked::Remains].repeat(2);
    assert_eq!(came(&shelf, Access::Read), ("nowhere 1".into(), asked));
}

#[test]
fn a_call_that_may_write_works_everything_out() {
    let shelf = Shelf {
        kept: Some("5"),
        ..Shelf::default()
    };
    assert_eq!(came(&shelf, Access::Write), ("nowhere 1".into(), vec![]));
}

/// Nobody holds for a call what a result that it found was made from.
#[tokio::test(start_paused = true)]
async fn a_call_that_pays_does_without_the_results_it_found_before() {
    let found = [
        (["recall a", "pay"], vec![Asked::Kept]),
        (["pay", "recall a"], vec![Asked::Kept, Asked::Remains]),
    ];
    for (steps, asked) in found {
        let (pair, bank) = (pair(), Bank::taking(TAKES));
        let shelf = Shelf {
            kept: Some("5"),
            ..Shelf::default()
        };
        let log = Arc::clone(&shelf.log);
        let results: Arc<dyn Results> = Arc::new(shelf);
        let call = crate::fixture::call("steps", &steps).with_access(Access::Read);
        let direct = Direct::new(&pair).keeping(Some(&results));
        let ran = direct.fetching(Some(&bank));
        let came = ran.run_call(SpaceId::DEFAULT, &call).await;
        assert_eq!(came, Ok(replied("done")));
        assert_eq!((&*log.lock(), *bank.paid.lock()), (&asked, 1), "{steps:?}");
    }
}
