use oleaph_storage::{Access, AppName, Card, Kind, Need, Parameter};

use oleaph_client::Routed;

use crate::{Offer, Router};

fn app() -> AppName {
    "notes".parse().expect("a plain name")
}

/// A card of the notes app that reads, finding notes about a topic.
fn notes_about() -> Offer {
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
    Offer::new(app(), card)
}

/// The same card, but one that writes.
fn writing(offer: &Offer) -> Offer {
    let card = &offer.card;
    Offer::new(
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
