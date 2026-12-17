use std::env;
use std::error::Error;
use std::fs;
use std::sync::Arc;

use oleaph_client::Routed;
use oleaph_infer::{Digest, Embedder, ModelFile};
use oleaph_storage::{Access, AppName, Card, Kind, Need, Parameter};

use super::{Embedded, MOST_KEPT, NEAR_ENOUGH, nearest};
use crate::{Procedure, Router};

/// oleaph-infer's tiny random model (`crates/search/infer/tests/tiny`).
const TINY: &[u8] = include_bytes!("../../../infer/tests/tiny.glevemb1");

/// Sentences in the tiny model's vocabulary.
const SHIP: &str = "the ship opened the harbour";
const NERVE: &str = "which nerve signal is in the brain";

fn app() -> AppName {
    "game".parse().expect("a plain name")
}

/// A card of `app()` that reads, saying `description`.
fn card(name: &str, description: &str, parameters: Vec<Parameter>) -> Procedure {
    Procedure::new(
        app(),
        Card::new(
            name.to_owned(),
            description.to_owned(),
            Access::Read,
            vec![b"s/".to_vec()],
        )
        .taking(parameters),
    )
}

fn tiny() -> Arc<Embedder> {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().join("tiny.glevemb1");
    fs::write(&path, TINY).expect("the model is written");
    Arc::new(Embedder::open(&ModelFile::new(path, Digest::of(TINY))).expect("the model loads"))
}

#[test]
fn the_nearest_card_answers_when_near_enough() {
    let (ship, nerve) = (card("ship", SHIP, vec![]), card("nerve", NERVE, vec![]));
    let chosen = nearest([(0.4, &ship), (0.9, &nerve), (0.5, &ship)].into_iter());
    assert_eq!(chosen, Some(&nerve));
    assert_eq!(
        nearest([(0.7, &ship), (0.7, &nerve)].into_iter()),
        Some(&ship),
        "the first of those tied"
    );
    assert_eq!(nearest([(NEAR_ENOUGH, &ship)].into_iter()), Some(&ship));
    assert_eq!(nearest([(0.29, &ship), (0.2, &nerve)].into_iter()), None);
    assert_eq!(nearest(std::iter::empty()), None);
}

#[test]
fn a_model_routes_a_question_to_the_card_that_says_it() {
    let router = Router::embedded(tiny());
    let offers = [card("nerve", NERVE, vec![]), card("ship", SHIP, vec![])];
    let Routed::Call(chosen) = router.route(SHIP, &offers) else {
        panic!("the question should go to the card that says it");
    };
    assert_eq!(chosen.procedure(), "ship");
    assert!(format!("{router:?}").contains("Embedded"), "{router:?}");
}

#[test]
fn a_model_keeps_each_card_it_meets_until_it_keeps_too_many() {
    let embedded = Embedded::new(tiny());
    let offers = [card("nerve", NERVE, vec![]), card("ship", SHIP, vec![])];
    let offered: Vec<&Procedure> = offers.iter().collect();
    for _ in 0..2 {
        let _chosen = embedded.choose(SHIP, &offered);
        assert_eq!(embedded.kept(), 2);
    }
    for kept in 1..MOST_KEPT {
        embedded.keep(&kept.to_string(), Arc::from([]));
    }
    assert_eq!(embedded.kept(), 1, "past the most, the rest were dropped");
}

/// The real model, as `OLEAPH_INFER_EMBEDDER` and its digest
/// `OLEAPH_INFER_EMBEDDER_SHA256` name it.
fn real() -> Result<Arc<Embedder>, Box<dyn Error>> {
    let path = env::var("OLEAPH_INFER_EMBEDDER")?;
    let digest: Digest = env::var("OLEAPH_INFER_EMBEDDER_SHA256")?.parse()?;
    Ok(Arc::new(Embedder::open(&ModelFile::new(path, digest))?))
}

/// The procedure `routed` goes to, if any.
fn procedure_of(routed: &Routed) -> &str {
    match routed {
        Routed::Call(chosen) => chosen.procedure(),
        Routed::NeedsInput(asking) => asking.procedure(),
        Routed::Abstained | _ => "",
    }
}

/// The probe [`NEAR_ENOUGH`] was chosen on.
#[test]
#[ignore = "needs the bekko-embedding-v1-a8m image (OLEAPH_INFER_EMBEDDER)"]
fn a_model_routes_across_languages() {
    let router = Router::embedded(real().expect("the model OLEAPH_INFER_EMBEDDER names"));
    let player = || {
        vec![Parameter::new(
            "player".to_owned(),
            "The player's name".to_owned(),
            Kind::Text,
            Need::Required,
        )]
    };
    let topic = || {
        vec![Parameter::new(
            "topic".to_owned(),
            "What the notes are about".to_owned(),
            Kind::Text,
            Need::Required,
        )]
    };
    let stamina = card("left", "How much stamina a player has left.", player());
    let notes = card("about", "Find the notes I wrote about a topic", topic());
    let answered = [
        ("how much stamina does alice have left?", "left"),
        ("アリスのスタミナはあといくつ？", "left"),
        ("スタミナの残りを教えて", "left"),
        ("find my notes about gardening", "about"),
        ("庭仕事についてのメモを探して", "about"),
        ("ボブのスタミナ残量", "left"),
        ("スタミナあとどれくらい？", "left"),
        ("先週の会議のメモ", "about"),
    ];
    for (question, procedure) in answered {
        for offers in [
            vec![stamina.clone(), notes.clone()],
            vec![if procedure == "left" {
                stamina.clone()
            } else {
                notes.clone()
            }],
        ] {
            let went = router.route(question, &offers);
            assert_eq!(procedure_of(&went), procedure, "{question}: {went:?}");
        }
    }
    for question in [
        "how much stamina does Alice have left?",
        "アリスさんのスタミナはあといくつ？",
    ] {
        let Routed::Call(chosen) = router.route(question, std::slice::from_ref(&stamina)) else {
            panic!("{question} names the player");
        };
        assert_eq!(chosen.args().len(), 1, "{question}");
    }
    let unanswered = [
        "who won the world cup in 2018",
        "2018年のワールドカップの優勝は？",
        "明日の東京の天気は？",
        "what is the capital of france",
        "フランスの首都はどこ？",
        "tell me a joke",
        "冗談を言って",
        "今何時？",
        "おすすめの映画は？",
        "パスワードを忘れた",
        "こんにちは",
    ];
    for question in unanswered {
        for offers in [vec![stamina.clone()], vec![notes.clone()]] {
            assert_eq!(
                router.route(question, &offers),
                Routed::Abstained,
                "{question}"
            );
        }
    }
}
