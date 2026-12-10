use futures_util::FutureExt as _;
use oleaph_cft::{Mail, Message, Term, Verdict};

use super::{Outbox, Pile, QUEUED};

fn mail(term: u64) -> Mail {
    Mail::Core(Message::Vote {
        term: Term::new(term),
        verdict: Verdict::Granted,
        testimony: Vec::new(),
    })
}

#[test]
fn a_courier_takes_everything_queued_at_once() {
    let outbox = Outbox::default();
    assert_eq!(outbox.take().now_or_never(), None, "it waits for mail");
    outbox.push(mail(1));
    outbox.push(mail(2));
    assert_eq!(
        outbox.take().now_or_never(),
        Some(Some(vec![mail(1), mail(2)]))
    );
    assert_eq!(outbox.take().now_or_never(), None, "nothing is left");
}

#[test]
fn a_full_outbox_drops_its_oldest_mail() {
    let outbox = Outbox::default();
    let sent = u64::try_from(QUEUED).unwrap() + 1;
    for term in 1..=sent {
        outbox.push(mail(term));
    }
    let taken = outbox.take().now_or_never().flatten().unwrap();
    assert_eq!(taken.len(), QUEUED);
    assert_eq!(taken.first(), Some(&mail(2)), "the first went");
    assert_eq!(taken.last(), Some(&mail(sent)));
}

#[test]
fn a_closed_outbox_ends_its_courier() {
    let outbox = Outbox::default();
    outbox.push(mail(1));
    outbox.close();
    assert_eq!(
        outbox.take().now_or_never(),
        Some(None),
        "even with mail queued"
    );
}

#[test]
fn a_pile_shows_how_much_it_holds() {
    let pile = Pile::<u8>::default();
    assert_eq!(format!("{pile:?}"), "Pile { items: 0, open: Open }");
}
