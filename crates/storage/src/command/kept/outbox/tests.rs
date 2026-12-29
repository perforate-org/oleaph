use std::time::Duration;

use oleaph_codec::{DecodeError, Reader};

use super::{MOST_BYTES, MOST_DAEMONS, MOST_MAILS, Outbox};
use crate::across::Deadline;
use crate::command::outcall::mail::{LIFE, Mail, MailId};
use crate::command::outcall::{Method, Outcall, OutcallId, Recipient, Request, Sent};
use crate::outcome::Abort;
use crate::span::{End, Span};
use crate::version::Version;

const NOW: Deadline = Deadline::from_millis(1_000);

/// A mail to `daemon` that takes `bytes`, whose answer a handler takes that declares
/// `key` of its app.
fn mail(daemon: &str, key: &str, bytes: usize) -> Outcall {
    let request = Request::new(Method::Post, "", 100).with_body(vec![b'x'; bytes]);
    let mail = Mail::new(daemon.parse().unwrap(), request);
    Outcall::to(Recipient::Daemon(mail), b"heard").with_prefixes(vec![key.as_bytes().to_vec()])
}

/// Puts `outcalls` of the app `shop` in `outbox` at version `at`.
fn put(outbox: &mut Outbox, at: u64, outcalls: impl IntoIterator<Item = Outcall>) {
    let sent = outcalls.into_iter().map(|outcall| {
        let sent = Sent::new("shop".parse().unwrap(), outcall);
        (b"home".to_vec(), sent)
    });
    outbox.put((Version::new(at), NOW), sent);
}

/// The mails of `outbox` that `daemon` is asked, in order.
fn numbers(outbox: &Outbox, daemon: &str) -> Vec<MailId> {
    let mails = outbox.iter().filter_map(|(_, sent)| sent.outcall().mail());
    mails
        .filter(|mail| mail.daemon().to_string() == daemon)
        .map(|mail| mail.posted().unwrap().id())
        .collect()
}

/// Whether `outbox` finds each of its mails by its number, and nothing else
/// by that of one of `gone`.
fn finds(outbox: &Outbox, gone: &[MailId]) -> bool {
    let mails = outbox
        .iter()
        .filter_map(|(id, sent)| Some((id, sent.outcall().mail()?.posted()?.id())));
    let mut mails = mails.map(|(id, mail)| outbox.mail(mail) == Some(id));
    mails.all(|found| found) && gone.iter().all(|id| outbox.mail(*id).is_none())
}

fn encoded(outbox: &Outbox) -> Vec<u8> {
    let mut out = Vec::new();
    outbox.encode(&mut out).unwrap();
    out
}

#[test]
fn a_shard_numbers_its_mails_to_each_daemon() {
    let mut outbox = Outbox::default();
    let timer = Outcall::to(Recipient::Later(NOW), b"rang");
    put(
        &mut outbox,
        1,
        [mail("bot", "a", 1), timer, mail("clerk", "a", 1)],
    );
    put(&mut outbox, 2, [mail("bot", "b", 1)]);
    let [one, two] = numbers(&outbox, "bot")[..] else {
        panic!("two mails");
    };
    assert_eq!((one.number(), two.number()), (1, 2));
    assert_eq!(one.line(), two.line());
    let [other] = numbers(&outbox, "clerk")[..] else {
        panic!("one mail");
    };
    assert_eq!(other.number(), 1);
    assert_ne!(other.line(), one.line(), "a line for each daemon");

    outbox.forget(OutcallId::new(Version::new(2), 0));
    put(&mut outbox, 3, [mail("bot", "b", 1)]);
    let last = numbers(&outbox, "bot").pop().unwrap();
    assert_eq!(last, MailId::new(one.line(), 3), "none has a number again");
    assert!(finds(&outbox, &[two]));
    let sent = outbox.get(OutcallId::new(Version::new(3), 0)).unwrap();
    let posted = sent.outcall().mail().unwrap().posted().unwrap();
    let four_days = Duration::from_hours(96);
    assert_eq!(posted.until(), NOW.after(four_days));
}

#[test]
fn a_mail_waits_as_long_as_its_app_says_and_no_longer_than_any_may() {
    let mut outbox = Outbox::default();
    let brief = Duration::from_secs(5);
    for (life, waits) in [(brief, brief), (LIFE.saturating_mul(2), LIFE)] {
        let mail = Mail::new("brief".parse().unwrap(), Request::new(Method::Get, "", 1));
        let asked = Outcall::to(Recipient::Daemon(mail.within(life)), b"");
        assert!(!asked.is_followed(), "nobody takes the answer");
        put(&mut outbox, 4, [asked]);
        let sent = outbox.get(OutcallId::new(Version::new(4), 0)).unwrap();
        let posted = sent.outcall().mail().unwrap().posted().unwrap();
        assert_eq!(posted.until(), NOW.after(waits), "{life:?}");
        assert!(!sent.outcall().is_followed());
    }
    assert!(mail("bot", "a", 1).is_followed(), "`heard` does");
}

#[test]
fn halves_keep_the_numbers_and_number_apart() {
    let mut low = Outbox::default();
    put(&mut low, 1, [mail("bot", "a", 1), mail("bot", "z", 1)]);
    let [first, second] = numbers(&low, "bot")[..] else {
        panic!("two mails");
    };
    let mut high = low.split_off(b"app/shop/m");
    assert_eq!(numbers(&low, "bot"), [first]);
    assert_eq!(numbers(&high, "bot"), [second]);
    assert!(finds(&low, &[second]) && finds(&high, &[first]));

    put(&mut low, 2, [mail("bot", "a", 1)]);
    put(&mut high, 2, [mail("bot", "z", 1)]);
    let third = numbers(&low, "bot").pop().unwrap();
    assert_eq!(third, MailId::new(first.line(), 3));
    let apart = numbers(&high, "bot").pop().unwrap();
    assert_eq!(apart.number(), 1);
    assert_ne!(apart.line(), first.line());

    low.join(&high, Version::new(3));
    assert_eq!(numbers(&low, "bot"), [first, third, second, apart]);
    assert!(finds(&low, &[]), "where they are now");
    let read = Outbox::decode(&mut Reader::new(&encoded(&low))).unwrap();
    assert!(finds(&read, &[]));
    put(&mut low, 4, [mail("bot", "z", 1)]);
    let last = numbers(&low, "bot").pop().unwrap();
    assert_eq!(last, MailId::new(first.line(), 4), "in the line it had");
}

#[test]
fn an_outcall_is_from_where_its_handler_first_key_is() {
    let mut outbox = Outbox::default();
    put(&mut outbox, 1, [mail("bot", "m", 1)]);
    let from = |start: &str| Span::new(start, End::Unbounded).unwrap();
    assert!(outbox.is_from(&from("app/shop/m")));
    assert!(!outbox.is_from(&from("app/shop/n")));
}

#[test]
fn a_half_knows_the_daemons_that_its_keys_asked() {
    let mut low = Outbox::default();
    put(&mut low, 1, [mail("bot", "z", 1)]);
    low.forget(OutcallId::new(Version::new(1), 0));
    let high = low.split_off(b"app/shop/m");
    let mut other = Outbox::default();
    other.join(&high, Version::new(5));
    for outbox in [&low, &high, &other] {
        let daemons: Vec<_> = outbox.daemons().map(ToString::to_string).collect();
        assert_eq!(daemons, ["bot"]);
    }
}

//= docs/apps.md#ask-a-daemon
//# A shard keeps 10,000 unanswered requests, or 64 MiB of them.
#[test]
fn there_is_room_for_so_many_mails_and_bytes() {
    let mut outbox = Outbox::default();
    let timer = Outcall::to(Recipient::Later(NOW), b"rang");
    let half = MOST_BYTES.div_euclid(2);
    put(&mut outbox, 1, [mail("bot", "a", half)]);
    let (fits, over) = (mail("bot", "z", half), mail("bot", "z", half + 1));
    assert_eq!(outbox.admits([&fits]), Ok(()));
    assert_eq!(outbox.admits([&over]), Err(Abort::Overposted));
    put(&mut outbox, 2, [over]);
    assert_eq!(outbox.admits([&timer]), Ok(()), "no mail");
    let small = mail("bot", "a", 0);
    assert_eq!(outbox.admits([&small]), Err(Abort::Overposted));

    let mut high = outbox.split_off(b"app/shop/m");
    assert_eq!(outbox.admits([&fits]), Ok(()), "half of it went");
    assert_eq!(high.admits([&fits]), Err(Abort::Overposted));
    high.forget(OutcallId::new(Version::new(2), 0));
    assert_eq!(high.admits([&fits, &fits]), Ok(()));
    put(&mut high, 3, [fits]);
    outbox.join(&high, Version::new(3));
    assert_eq!(outbox.admits([&small]), Ok(()));
    assert_eq!(
        outbox.admits([&mail("bot", "a", 1)]),
        Err(Abort::Overposted)
    );

    let mut many = Outbox::default();
    put(&mut many, 1, (1..MOST_MAILS).map(|_| small.clone()));
    assert_eq!(many.admits([&small]), Ok(()));
    assert_eq!(many.admits([&small, &small]), Err(Abort::Overposted));
}

#[test]
fn an_app_cannot_make_up_daemons_without_end() {
    let mut outbox = Outbox::default();
    let names = 1..MOST_DAEMONS;
    put(
        &mut outbox,
        1,
        names.map(|number| mail(&format!("d{number}"), "a", 0)),
    );
    for (_, sent) in outbox.clone().iter() {
        assert!(sent.outcall().mail().is_some());
    }
    let ids: Vec<_> = outbox.iter().map(|(id, _)| id).collect();
    for id in ids {
        outbox.forget(id);
    }
    let (one, two) = (mail("one", "a", 0), mail("two", "a", 0));
    assert_eq!(outbox.admits([&one, &one]), Ok(()));
    assert_eq!(outbox.admits([&one, &two]), Err(Abort::Overposted));
    assert_eq!(outbox.admits([&one, &mail("d1", "a", 0)]), Ok(()));
}

#[test]
fn it_round_trips_in_order_only() {
    let mut outbox = Outbox::default();
    let decoded = |bytes: &[u8]| Outbox::decode(&mut Reader::new(bytes));
    assert_eq!(decoded(&encoded(&outbox)), Ok(outbox.clone()));
    put(&mut outbox, 1, [mail("bot", "a", 3), mail("clerk", "z", 4)]);
    assert_eq!(decoded(&encoded(&outbox)), Ok(outbox.clone()));
    let high = outbox.split_off(b"app/shop/m");
    assert_eq!(decoded(&encoded(&high)), Ok(high));

    outbox.forget(OutcallId::new(Version::new(1), 0));
    let bytes = encoded(&outbox.split_off(b""));
    let (none, daemons) = bytes.split_at(4);
    assert_eq!(none, [0; 4]);
    let bot = &daemons[4..12];
    let twice = [none, &2_u32.to_le_bytes(), bot, bot].concat();
    assert_eq!(decoded(&twice), Err(DecodeError::Invalid));
}
