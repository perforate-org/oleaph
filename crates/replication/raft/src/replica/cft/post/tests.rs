use std::future::Future as _;
use std::pin::pin;
use std::task::{Context, Poll};

use futures_util::FutureExt as _;
use futures_util::task::noop_waker_ref;
use oleaph_cft::{
    Append, Disk, Entry, Incarnation, Index, Mail, Message, Payload, Position, Term, Verdict,
};

use super::{LOAD, Outbox, Pile, QUEUED, loads};

fn mail(term: u64) -> Mail {
    Mail::Core(Message::Vote {
        term: Term::new(term),
        verdict: Verdict::Granted(Disk::Kept),
        testimony: Vec::new(),
        asked: Incarnation::new(0),
    })
}

/// What `outbox` gives a courier that lets the other tasks go first
/// once, or `Pending` while it waits for mail.
fn taken(outbox: &Outbox) -> Poll<Option<Vec<Mail>>> {
    let mut take = pin!(outbox.take());
    let mut cx = Context::from_waker(noop_waker_ref());
    match take.as_mut().poll(&mut cx) {
        Poll::Ready(taken) => Poll::Ready(taken),
        Poll::Pending => take.as_mut().poll(&mut cx),
    }
}

#[test]
fn a_courier_takes_everything_queued_at_once() {
    let outbox = Outbox::default();
    assert_eq!(taken(&outbox), Poll::Pending, "it waits for mail");
    outbox.push(mail(1));
    outbox.push(mail(2));
    assert_eq!(taken(&outbox), Poll::Ready(Some(vec![mail(1), mail(2)])));
    assert_eq!(taken(&outbox), Poll::Pending, "nothing is left");
}

#[test]
fn a_courier_lets_others_queue_more_before_it_takes() {
    let outbox = Outbox::default();
    outbox.push(mail(1));
    let mut take = pin!(outbox.take());
    let mut cx = Context::from_waker(noop_waker_ref());
    assert_eq!(
        take.as_mut().poll(&mut cx),
        Poll::Pending,
        "it lets others go"
    );
    outbox.push(mail(2));
    assert_eq!(
        take.now_or_never(),
        Some(Some(vec![mail(1), mail(2)])),
        "what they queued goes with it"
    );
}

#[test]
fn a_full_outbox_drops_its_oldest_mail() {
    let outbox = Outbox::default();
    let sent = u64::try_from(QUEUED).unwrap() + 1;
    for term in 1..=sent {
        outbox.push(mail(term));
    }
    let Poll::Ready(Some(taken)) = taken(&outbox) else {
        panic!("the outbox holds mail");
    };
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

/// An append of one entry that weighs `bytes`.
fn heavy(bytes: usize) -> Mail {
    let entry = |command| Entry::new(Term::new(1), Payload::Command(vec![0; command].into()));
    let beside = Mail::Core(Message::Append(Append::new(
        Term::new(1),
        Position::ORIGIN,
        vec![entry(0)],
        Index::ZERO,
    )))
    .weight();
    Mail::Core(Message::Append(Append::new(
        Term::new(1),
        Position::ORIGIN,
        vec![entry(bytes.saturating_sub(beside))],
        Index::ZERO,
    )))
}

#[test]
fn a_courier_sends_more_than_a_load_in_several_messages() {
    let half = || heavy(LOAD >> 1);
    let mails = vec![
        mail(1),
        half(),
        half(),
        mail(2),
        half(),
        heavy(LOAD + 1),
        mail(3),
    ];
    assert_eq!(
        loads(mails).collect::<Vec<_>>(),
        [
            vec![mail(1), half(), half(), mail(2)],
            vec![half()],
            vec![heavy(LOAD + 1)],
            vec![mail(3)],
        ],
        "each as full as may be, one too heavy alone"
    );
    assert_eq!(loads(Vec::new()).count(), 0, "nothing to send");
}
