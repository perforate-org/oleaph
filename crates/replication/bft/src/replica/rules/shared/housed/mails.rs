//! Tests of what the apps of the spaces that share a shard ask of daemons.

use oleaph_crypto::Principal;
use oleaph_storage::{
    Command, Deadline, Install, MailId, Mailed, Posting, Response, Span, Window, WriteBatch,
};

use super::{
    GAME, Ledger, Quota, SHOP, ShardId, Shared, Tenant, both, bytes, called, done, giver, holding,
    install, kept_by, landed, me, proof, ran, refusal, says, shown, within,
};
use crate::fixture::committee;
use crate::replica::Settled;
use crate::replica::rules::shared::Errand;
use crate::replica::rules::{Rules as _, Sight};

/// The seconds that a mail to `bot` waits at most, with the hour after.
const GIVEN_UP: u64 = 4 * 24 * 60 * 60 + 60 * 60;

/// Lets the daemons that `named` says into the apps of `tenant`.
fn lets_in(tenant: Tenant, named: &str) -> Command {
    within(tenant, Install::Daemons(named.parse().unwrap()))
}

/// Has the shop of `tenant` ask what `arg` says of a daemon.
fn mail(tenant: Tenant, arg: &str) -> Command {
    called(tenant, "mail", arg)
}

/// The keys that hold the mails of `tenant` to `named` past `after`.
fn span(tenant: Tenant, named: &str, after: Option<MailId>) -> Span {
    let own = Posting::span(&named.parse().unwrap(), after).unwrap();
    tenant.prefix().span(&own).unwrap()
}

/// The mails to `bot` that `ledger` keeps for `tenant`.
fn posted(ledger: &Ledger, tenant: Tenant) -> Vec<Posting> {
    let span = span(tenant, "bot", None);
    let end = span.end().bound();
    let held = ledger
        .kv()
        .range(std::ops::Bound::Included(span.start()), end);
    let read = held.map(|entry| Posting::read(&entry.unwrap().1).unwrap());
    read.collect()
}

/// What `bot` tells that came of `posting`: `body`.
fn came(tenant: Tenant, posting: &Posting, body: &[u8]) -> Command {
    let (posted, home, _) = posting.clone().into_dispatch().into_parts();
    let response = Response::new(200, Vec::new(), body.to_vec());
    let mailed = Mailed::new(posted.id(), home, Ok(response));
    Command::Mailed(mailed).under(&tenant.prefix()).unwrap()
}

/// What the handler of the shop of `tenant` was told last.
fn told(ledger: &Ledger, tenant: Tenant) -> Option<String> {
    let said = kept_by(ledger, tenant, b"said")?;
    Some(String::from_utf8_lossy(&said).into_owned())
}

/// When `ledger` has something to do next, in milliseconds.
fn next(ledger: &Ledger) -> Option<u64> {
    ledger.errand(&committee()).map(Deadline::millis)
}

/// A height in `second` that holds no command.
fn empty(ledger: &mut Ledger, second: u64) {
    assert!(ran(ledger, second, Vec::new()).is_empty());
}

/// Why `ledger` takes no `command` in `second`; nothing when it takes it.
fn why(ledger: &mut Ledger, second: u64, command: Command) -> String {
    match &ran(ledger, second, vec![command])[..] {
        [Settled::Disallowed(why)] => why.to_string(),
        [Settled::Applied(_)] => String::new(),
        other => panic!("{other:?}"),
    }
}

/// A shard both spaces share, each with the shop, where that of `SHOP` asked
/// `bot` something for four days at most.
fn asking() -> Ledger {
    let mut ledger = both();
    let bot = format!("bot={}", me());
    done(
        &mut ledger,
        vec![
            install(SHOP, b"one"),
            install(GAME, b"one"),
            lets_in(SHOP, &bot),
            lets_in(GAME, &bot),
        ],
    );
    let days = GIVEN_UP.saturating_mul(1000).to_string();
    done(&mut ledger, vec![mail(SHOP, &format!("bot {days} 1000"))]);
    ledger
}

//= docs/shared-shards.md#run-apps
//# A request counts as stored until it is answered, and waits for that like a timer.
#[test]
fn an_app_of_a_space_is_told_what_its_daemon_answered() {
    let mut ledger = asking();
    assert_eq!(
        ledger.kv().outbox().count(),
        0,
        "the shard keeps none itself"
    );
    let [mail] = &posted(&ledger, SHOP)[..] else {
        panic!("one mail");
    };
    assert!(posted(&ledger, GAME).is_empty(), "another's");
    let (_, _, request) = mail.clone().into_dispatch().into_parts();
    assert_eq!((request.url(), request.body().len()), ("/", 1000));
    assert_eq!(next(&ledger), Some(GIVEN_UP * 1000), "until it is given up");

    let stored = bytes(&ledger, SHOP);
    assert!(stored > 1000, "it counts as stored");
    let answer = came(SHOP, mail, b"42");
    let elsewhere = came(GAME, mail, b"42");
    says(&refusal(&mut ledger, elsewhere), "no app awaits");
    done(&mut ledger, vec![answer.clone()]);
    assert!(posted(&ledger, SHOP).is_empty());
    assert_eq!(next(&ledger), Some(0), "at once");
    empty(&mut ledger, 1);
    let said = told(&ledger, SHOP).unwrap();
    assert!(said.starts_with("ctx") && said.ends_with("42"), "{said}");
    assert_eq!((told(&ledger, GAME), next(&ledger)), (None, None));
    assert!(bytes(&ledger, SHOP) < stored - 1000);
    says(&why(&mut ledger, 1, answer), "no app awaits");
}

#[test]
fn what_came_of_two_mails_in_one_height_is_told_once_each() {
    let mut ledger = asking();
    let one = posted(&ledger, SHOP).remove(0);
    let settled = ran(
        &mut ledger,
        0,
        vec![came(SHOP, &one, b"1"), came(SHOP, &one, b"2")],
    );
    let refused = super::told(&settled);
    assert_eq!(refused[0], None);
    assert!(refused[1].is_some(), "the first took it off");
    let bytes = came(SHOP, &one, b"1").encode().unwrap();
    let rules = Shared::new(ShardId::new(2));
    assert_eq!(rules.sight(bytes.payload()), Sight::Whole);
    let put = Command::Kv(WriteBatch::new().put(SHOP.key(b"a"), "v"));
    assert_eq!(rules.sight(put.encode().unwrap().payload()), Sight::Apart);
}

#[test]
fn an_answer_that_is_too_long_is_told_to_be() {
    let mut ledger = asking();
    let mail = posted(&ledger, SHOP).remove(0);
    done(&mut ledger, vec![came(SHOP, &mail, &[b'x'; 101])]);
    empty(&mut ledger, 1);
    let longer = told(&ledger, SHOP).unwrap();
    assert!(!longer.contains("xx"), "{longer}");
}

#[test]
fn a_mail_that_nothing_comes_of_is_given_up() {
    let mut ledger = asking();
    empty(&mut ledger, GIVEN_UP - 1);
    assert_eq!(
        (told(&ledger, SHOP), posted(&ledger, SHOP).len()),
        (None, 1)
    );
    empty(&mut ledger, GIVEN_UP);
    assert!(told(&ledger, SHOP).is_some());
    assert_eq!((posted(&ledger, SHOP).len(), next(&ledger)), (0, None));
}

//= docs/shared-shards.md#run-apps
//# A daemon that the owner lets in no more gets none of them. The app is told `unknown` at
//# once.
#[test]
fn only_a_daemon_that_the_space_lets_in_is_asked() {
    let mut ledger = asking();
    done(&mut ledger, vec![mail(SHOP, "other 9")]);
    assert_eq!(next(&ledger), Some(0), "refused at once");
    empty(&mut ledger, 1);
    let refused = told(&ledger, SHOP).unwrap();
    assert_eq!(posted(&ledger, SHOP).len(), 1);

    // One that is let in no more is not waited for.
    let bob = format!("other={}", Principal::from_bytes(b"bob").unwrap());
    assert_eq!(why(&mut ledger, 1, lets_in(SHOP, &bob)), "");
    let mail = posted(&ledger, SHOP).remove(0);
    let barred = why(&mut ledger, 1, came(SHOP, &mail, b"42"));
    says(&barred, "lets no daemon of that name in");
    empty(&mut ledger, 2);
    let unknown = told(&ledger, SHOP).unwrap();
    assert!(unknown != refused && !unknown.ends_with("42"), "{unknown}");
    assert_eq!((posted(&ledger, SHOP).len(), next(&ledger)), (0, None));
}

#[test]
fn a_daemon_reads_the_mails_to_it_and_nothing_else_of_a_space() {
    let mut ledger = asking();
    let bot = Principal::from_bytes(b"bot").unwrap();
    let bob = Principal::from_bytes(b"bob").unwrap();
    done(
        &mut ledger,
        vec![lets_in(SHOP, &format!("bot={bot} bot-2={bob}"))],
    );
    let rules = Shared::new(ShardId::new(2));
    let reads = |guest, span: Span| rules.shows(ledger.kv(), Some(guest), &[span]).is_ok();
    let mail = posted(&ledger, SHOP).remove(0).mail();
    assert!(reads(bot, span(SHOP, "bot", None)));
    assert!(reads(bot, span(SHOP, "bot", Some(mail))), "those after one");
    assert!(reads(bob, span(SHOP, "bot-2", None)));
    for (guest, closed) in [
        (bob, span(SHOP, "bot", None)),
        (bot, span(SHOP, "bot-2", None)),
        (bot, span(GAME, "bot", None)),
        (bot, SHOP.prefix().span(&Span::FULL).unwrap()),
        (bot, Span::only(&SHOP.record())),
        (bot, Span::only(&SHOP.key(b"app/shop/said"))),
    ] {
        assert!(!reads(guest, closed.clone()), "{closed:?}");
    }
}

//= docs/shared-shards.md#run-apps
//# A request that waits goes along when the space moves, and is answered once all the same.
#[test]
fn a_mail_goes_where_its_space_goes_and_the_next_is_numbered_after_it() {
    let mut giver = giver();
    let rules = Shared::new(ShardId::new(2)).on(Quota::new(1_000_000, 0));
    let mut taker = holding(1, rules, WriteBatch::new());
    let commands = vec![
        install(SHOP, b"one"),
        lets_in(SHOP, &format!("bot={}", me())),
        mail(SHOP, "bot 9000"),
    ];
    done(&mut giver, commands);
    let before = posted(&giver, SHOP);

    let errand = Window::from(Span::only(&Errand::key(ShardId::new(1), 0)));
    let begin = (Vec::new(), proof(&giver, 2, &errand));
    assert_eq!(shown(&mut taker, begin), "");
    assert_eq!(super::bring(&mut taker, &giver, b"one"), "");
    assert_eq!(landed(&mut taker, &giver), "");
    let record = Span::only(&SHOP.record()).into();
    let near = (SHOP.landing(), proof(&taker, 1, &record));
    assert_eq!(shown(&mut giver, near), "", "it lets go");
    assert_eq!(landed(&mut taker, &giver), "");
    assert_eq!(posted(&taker, SHOP), before);

    done(&mut taker, vec![mail(SHOP, "bot 9000")]);
    let [one, two] = &posted(&taker, SHOP)[..] else {
        panic!("two mails");
    };
    assert_eq!(one.mail().line(), two.mail().line());
    assert_eq!([one, two].map(|mail| mail.mail().number()), [1, 2]);
    done(&mut taker, vec![came(SHOP, one, b"42")]);
    empty(&mut taker, 1);
    assert!(told(&taker, SHOP).unwrap().ends_with("42"));
}
