use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use oleaph_storage::{
    Access, Allowance, AppName, Body, Call, Calling, Card, Digest, Interpret, Interpreted, Kind,
    Language, Library, Need, Parameter, interpret_with,
};

use oleaph_client::Routed;

use crate::{Installed, Procedure, Router};

fn app() -> AppName {
    "notes".parse().expect("a plain name")
}

/// A card of the notes app that reads, finding notes about a topic.
fn notes_about() -> Procedure {
    let card = Card::new(
        "about".to_owned(),
        "Find the notes I wrote about a topic".to_owned(),
        Access::Read,
        vec![b"note/".to_vec()],
    )
    .taking(vec![Parameter::new(
        "topic".to_owned(),
        "What the notes are about".to_owned(),
        Kind::Text,
        Need::Required,
    )])
    .answering(vec!["note".to_owned()]);
    Procedure::new(app(), card)
}

/// The same card, but one that writes.
fn writing(offer: &Procedure) -> Procedure {
    let card = offer.card();
    Procedure::new(
        app(),
        Card::new(
            card.name().to_owned(),
            card.description().to_owned(),
            Access::Write,
            card.prefixes().to_vec(),
        )
        .taking(card.parameters().to_vec()),
    )
}

fn router() -> Router {
    Router::new().expect("glev's models load")
}

#[test]
fn a_question_goes_to_the_card_that_answers_it_with_its_argument() {
    let Routed::Call(chosen) = router().route("find my notes about gardening", &[notes_about()])
    else {
        panic!("the question should go to the notes");
    };
    assert_eq!(chosen.app(), &app());
    assert_eq!(chosen.procedure(), "about");
    assert_eq!(chosen.prefixes(), [b"note/".to_vec()]);
    assert_eq!(chosen.args(), [b"gardening".to_vec()]);
}

#[test]
fn a_question_that_leaves_out_a_required_argument_asks_for_it() {
    let route = router().route("find my notes", &[notes_about()]);
    let Routed::NeedsInput(asking) = route else {
        panic!("the question should ask for the topic, not {route:?}");
    };
    assert_eq!(asking.procedure(), "about");
    assert_eq!(asking.missing(), ["topic".to_owned()]);
}

#[test]
fn a_question_no_card_answers_abstains() {
    assert_eq!(
        router().route("who won the world cup in 2018", &[notes_about()]),
        Routed::Abstained
    );
}

#[test]
fn a_procedure_that_writes_is_never_offered() {
    let offer = notes_about();
    assert_eq!(
        router().route("find my notes about gardening", &[writing(&offer)]),
        Routed::Abstained
    );
}

#[test]
fn no_offers_abstain() {
    assert_eq!(
        router().route("find my notes about gardening", &[]),
        Routed::Abstained
    );
}

/// How many times the interpreter read the cards of each version.
static READ: Mutex<BTreeMap<Digest, usize>> = Mutex::new(BTreeMap::new());

fn reads_of(digest: Digest) -> usize {
    READ.lock()
        .unwrap()
        .get(&digest)
        .copied()
        .unwrap_or_default()
}

/// Says the notes app's card for the body `notes`, and cannot say any
/// for another.
struct Saying;

impl Interpret for Saying {
    fn interpret(
        &self,
        _body: Body<'_>,
        _call: &Call,
        _session: &mut Calling<'_, '_>,
    ) -> Interpreted {
        Interpreted::Failed(Vec::new())
    }

    fn register(&self, _code: &[u8]) -> Result<Library, String> {
        Err("no libraries".to_owned())
    }

    fn catalog(&self, body: Body<'_>) -> Result<Vec<Card>, String> {
        if let Ok(mut read) = READ.lock() {
            let count = read.entry(body.digest()).or_default();
            *count = count.saturating_add(1);
        }
        if body.bytes() == b"notes" {
            Ok(vec![notes_about().card().clone()])
        } else {
            Err("no cards".to_owned())
        }
    }
}

/// The notes app, installed at the version `digest`, with `body` if the
/// router does not know its cards.
fn installed(router: &Router, digest: Digest, body: &[u8]) -> Vec<Installed> {
    let _given = interpret_with(Language::Wasm, Arc::new(Saying));
    let body = (!router.knows(digest)).then(|| (body.to_vec(), Allowance::DEFAULT));
    vec![Installed::new(app(), digest, body)]
}

#[test]
fn the_cards_of_a_version_are_read_once() {
    let router = router();
    let digest = Digest::component(b"notes, once");
    assert!(!router.knows(digest));
    let question = "find my notes about gardening";
    let first = router.route_installed(question, installed(&router, digest, b"notes"));
    assert!(router.knows(digest), "read");
    let again = router.route_installed(question, installed(&router, digest, b"notes"));
    assert!(matches!(first, Routed::Call(_)), "{first:?}");
    assert_eq!(first, again);
    assert_eq!(reads_of(digest), 1);
}

#[test]
fn cards_that_could_not_be_read_are_read_again() {
    let router = router();
    let digest = Digest::component(b"notes, at last");
    let question = "find my notes about gardening";
    let unsaid = router.route_installed(question, installed(&router, digest, b"nothing"));
    assert_eq!(unsaid, Routed::Abstained, "no cards");
    assert!(!router.knows(digest), "not kept");
    assert_eq!(reads_of(digest), 1);
    let said = router.route_installed(question, installed(&router, digest, b"notes"));
    assert!(matches!(said, Routed::Call(_)), "{said:?}");
    assert_eq!(reads_of(digest), 2, "read again");
}

#[test]
fn a_card_that_says_nothing_is_never_offered() {
    let offer = notes_about();
    let blank = Procedure::new(
        app(),
        Card::new(
            offer.card().name().to_owned(),
            " ".to_owned(),
            Access::Read,
            offer.card().prefixes().to_vec(),
        )
        .taking(offer.card().parameters().to_vec()),
    );
    assert_eq!(
        router().route("find my notes about gardening", &[blank]),
        Routed::Abstained
    );
}

#[test]
fn a_procedure_offered_twice_is_offered_once() {
    let route = router().route(
        "find my notes about gardening",
        &[notes_about(), notes_about()],
    );
    assert!(matches!(route, Routed::Call(_)), "{route:?}");
}

#[test]
fn the_router_reads_a_card_as_it_says_itself() {
    let card = Card::new(
        "about".to_owned(),
        "Find notes".to_owned(),
        Access::Read,
        Vec::new(),
    )
    .taking(vec![
        Parameter::new(
            "topic".to_owned(),
            String::new(),
            Kind::Text,
            Need::Required,
        ),
        Parameter::new(
            "hops".to_owned(),
            String::new(),
            Kind::Integer,
            Need::Optional,
        ),
        Parameter::new(
            "deep".to_owned(),
            String::new(),
            Kind::Boolean,
            Need::Optional,
        ),
        Parameter::new("raw".to_owned(), String::new(), Kind::Bytes, Need::Optional),
    ])
    .answering(vec!["note".to_owned()]);
    let operation = crate::operation(&Procedure::new(app(), card));
    assert_eq!(operation.id, "notes/about");
    assert_eq!(operation.description, "Find notes");
    assert_eq!(operation.result, ["note".to_owned()]);
    let read: Vec<(&str, &str, bool)> = operation
        .parameters
        .iter()
        .map(|spec| {
            (
                spec.name.as_str(),
                spec.parameter_type.as_str(),
                spec.required,
            )
        })
        .collect();
    assert_eq!(
        read,
        [
            ("topic", "string", true),
            ("hops", "int", false),
            ("deep", "bool", false),
            ("raw", "bytes", false),
        ]
    );
}

#[test]
fn a_question_glev_s_rule_puts_out_of_scope_abstains() {
    // The hybrid alone would take it to the notes.
    let question = "find my notes about the weather in tokyo";
    assert!(glev_general_router::rule_abstain(question));
    assert_eq!(
        router().route(question, &[notes_about()]),
        Routed::Abstained
    );
}

#[test]
fn a_router_whose_models_did_not_load_says_why() {
    let unloaded = crate::Unloaded(glev_student::HybridError::Student(
        glev_student::ArtifactError::Checksum,
    ));
    let said = unloaded.to_string();
    assert!(
        said.starts_with("the router's models did not load: "),
        "{said}"
    );
    assert!(
        said.ends_with(
            &glev_student::HybridError::Student(glev_student::ArtifactError::Checksum).to_string()
        ),
        "{said}"
    );
}

/// Five cards alike share the probability evenly: the top one's is the
/// threshold itself, at which the router still abstains.
#[test]
fn five_alike_cards_abstain_at_the_threshold() {
    let offers: Vec<Procedure> = ["a", "b", "c", "d", "e"]
        .into_iter()
        .map(|name| {
            let card = notes_about().card().clone();
            Procedure::new(
                app(),
                Card::new(
                    name.to_owned(),
                    card.description().to_owned(),
                    Access::Read,
                    card.prefixes().to_vec(),
                )
                .taking(card.parameters().to_vec()),
            )
        })
        .collect();
    assert_eq!(
        router().route("find my notes about gardening", &offers),
        Routed::Abstained
    );
}
