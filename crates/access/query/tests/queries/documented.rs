//! What the pages of what works in GQL and in Cypher promise, kept.

use std::collections::BTreeMap;

use oleaph_query::{Broken, Queries, Unanswered, Value};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_support_pages::{Page, Works};
use openraft_rt_sim::SimRuntime;

use crate::graph::{HERE, cluster};

/// What becomes of `example`, where there is what `page` starts with.
fn told(page: &Page, example: &str) -> Result<(), Unanswered> {
    SimRuntime::with_seed(1).block_on(async {
        let cluster = cluster(1).await;
        let queries = Queries::new(&cluster);
        let given = BTreeMap::from([("age".to_owned(), Value::Int64(30))]);
        for statement in page.before() {
            let _made = queries.gql(HERE, statement, &given).await.unwrap();
        }
        queries.gql(HERE, example, &given).await.map(drop)
    })
}

/// Holds the page at `path`, which says `text`, to what becomes of each example.
fn keeps(path: &str, text: &str) {
    let page = Page::read(text);
    let mut wrong = Vec::new();
    for works in [Works::Yes, Works::No] {
        for example in page.examples(works) {
            let told = told(&page, example);
            let right = match works {
                // No replica of this cluster keeps an index of vectors: it goes as far as
                // asking for one.
                Works::Yes if example.contains(" SEARCH ") => {
                    matches!(
                        &told,
                        Err(Unanswered::Broken(Broken::Unread(
                            oleaph_client::Error::Unanswered
                        )))
                    )
                }
                Works::Yes => told.is_ok(),
                Works::No => {
                    matches!(told, Err(Unanswered::Unfit(_) | Unanswered::Broken(_)))
                }
            };
            if !right {
                wrong.push(format!("{works:?}: {example}\n    {told:?}"));
            }
        }
    }
    assert!(page.rows().len() > 30, "{}", page.rows().len());
    assert!(wrong.is_empty(), "{path}:\n{}", wrong.join("\n"));
}

#[test]
fn the_page_of_gql_tells_what_works() {
    let text = include_str!("../../../../../docs/support/gql.md");
    keeps("docs/support/gql.md", text);
}

#[test]
fn the_page_of_cypher_tells_what_works() {
    let text = include_str!("../../../../../docs/support/cypher.md");
    keeps("docs/support/cypher.md", text);
}
