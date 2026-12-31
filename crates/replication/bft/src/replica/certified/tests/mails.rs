//! Proofs of the mails for a daemon.

use oleaph_crypto::Principal;
use oleaph_storage::{
    Command, DaemonName, Install, MailId, Mailed, OutcallId, Unanswered, Version, WriteBatch,
};

use super::{only, round_trip};
use crate::fixture::{caller, tick, vouchers};
use crate::replica::certified::{Claim, Proof, Shows, Unproved};
use crate::replica::ledger::Ledger;
use crate::replica::rules::fixture::{called, installed, vouched};

/// A ledger that lets the daemons `bot` and `bot-2` in.
fn letting_in() -> Ledger {
    let me = Principal::of(&caller().verifying_key());
    let daemons = format!("bot={me} bot-2={me}").parse().unwrap();
    let mut ledger = installed();
    applies(
        &mut ledger,
        1,
        vec![Command::Install(Install::Daemons(daemons))],
    );
    ledger
}

fn applies(ledger: &mut Ledger, nonce: u8, commands: Vec<Command>) {
    let _settled = ledger.apply(&tick(nonce, commands), &vouchers());
    assert_eq!(ledger.attested(), ledger.afresh());
}

/// The mails for the daemon `name`, past `after` or all.
fn claim(name: &str, after: Option<OutcallId>) -> Claim {
    Claim::Mails(name.parse().unwrap(), after)
}

const fn at(version: u64) -> OutcallId {
    OutcallId::new(Version::new(version), 0)
}

/// Which mails `proof` shows of those `claim` asks for.
fn read(ledger: &Ledger, proof: &Proof, claim: &Claim) -> Result<Vec<OutcallId>, Unproved> {
    let Claim::Mails(daemon, after) = claim else {
        return Err(Unproved::Content);
    };
    let mails = round_trip(proof).mails(ledger.attested(), daemon, *after)?;
    Ok(mails.into_iter().map(|(id, _)| id).collect())
}

/// Which mails `ledger` proves of those `claim` asks for.
fn shown(ledger: &Ledger, claim: &Claim) -> Vec<OutcallId> {
    read(ledger, &ledger.prove(claim).unwrap(), claim).unwrap()
}

/// Whether the proof that `ledger` gives of `claim` says that there is one,
/// before anything checked it.
fn claims(ledger: &Ledger, claim: &Claim) -> bool {
    let Claim::Mails(daemon, after) = claim else {
        return false;
    };
    vouched(ledger, 1, ledger.prove(claim).unwrap()).claims_mails(daemon, *after)
}

/// The number of the mail sent as `id`.
fn number(ledger: &Ledger, id: OutcallId) -> MailId {
    let sent = ledger.kv().awaited(id).unwrap();
    sent.outcall().mail().unwrap().posted().unwrap().id()
}

/// That nothing came of the mail sent as `id`.
fn failed(ledger: &Ledger, id: OutcallId) -> Command {
    let mailed = Mailed::new(number(ledger, id), Vec::new(), Err(Unanswered::GivenUp));
    Command::Mailed(mailed)
}

#[test]
fn a_proof_shows_every_mail_of_one_daemon_past_one_and_no_other_s() {
    let mut ledger = letting_in();
    assert_eq!(shown(&ledger, &claim("bot", None)), []);
    assert!(!claims(&ledger, &claim("bot", None)));
    let mails = ["bot 9", "bot-2 9", "bot 9 7"].map(|arg| called("mail", arg));
    applies(&mut ledger, 2, mails.to_vec());
    let bot: DaemonName = "bot".parse().unwrap();
    assert_eq!(shown(&ledger, &claim("bot", None)), [at(3), at(5)]);
    assert_eq!(shown(&ledger, &claim("bot-2", None)), [at(4)]);
    assert_eq!(shown(&ledger, &claim("bo", None)), []);
    assert_eq!(shown(&ledger, &claim("bot", Some(at(3)))), [at(5)]);
    assert_eq!(shown(&ledger, &claim("bot", Some(at(5)))), []);
    assert!(claims(&ledger, &claim("bot", None)));
    assert!(!claims(&ledger, &claim("bot", Some(at(5)))));

    let proof = ledger.prove(&claim("bot", None)).unwrap();
    let read_out = proof.mails(ledger.attested(), &bot, None).unwrap();
    let (_, last) = read_out.last().unwrap();
    let (posted, home, request) = last.clone().into_parts();
    assert_eq!(posted.id(), number(&ledger, at(5)));
    assert_eq!(request.body(), [b'.'; 7]);
    assert_eq!(home, b"app/shop/");
    for other in [claim("bot-2", None), claim("bot", Some(at(3)))] {
        assert!(read(&ledger, &proof, &other).is_err(), "{other:?}");
    }
}

#[test]
fn a_proof_of_keys_says_before_it_is_checked_whether_there_are_any() {
    let mut ledger = letting_in();
    applies(
        &mut ledger,
        2,
        vec![Command::Kv(WriteBatch::new().put("a", "1"))],
    );
    let claims = |key: &[u8]| {
        let window = only(key);
        let proof = ledger.prove(&Claim::Keys(window.clone())).unwrap();
        vouched(&ledger, 1, proof).claims_any(&window)
    };
    assert!(claims(b"a"));
    assert!(!claims(b"b"));
}

#[test]
fn a_mail_answered_is_shown_no_more_but_at_the_heights_before() {
    let mut ledger = letting_in();
    let mails = ["bot 9", "bot 9"].map(|arg| called("mail", arg));
    applies(&mut ledger, 2, mails.to_vec());
    let (before, then) = (ledger.height(), ledger.attested());
    let answered = failed(&ledger, at(3));
    applies(&mut ledger, 3, vec![answered, called("mail", "bot 9")]);
    assert_eq!(shown(&ledger, &claim("bot", None)), [at(4), at(6)]);

    let bot = "bot".parse().unwrap();
    let back = |after| ledger.prove_back(before, &claim("bot", after)).unwrap();
    assert_eq!(back(None), None, "what the first asked is forgotten");
    let shown = back(Some(at(3))).unwrap();
    let earlier = shown.mails(then, &bot, Some(at(3))).unwrap();
    let ids: Vec<_> = earlier.into_iter().map(|(id, _)| id).collect();
    assert_eq!(ids, [at(4)], "none sent since");
}

#[test]
fn a_proof_of_many_mails_ends_early_and_says_where() {
    let mut ledger = letting_in();
    applies(&mut ledger, 2, vec![called("mail", "bot 9 100000"); 5]);
    let all = claim("bot", None);
    assert_eq!(shown(&ledger, &all), [at(3), at(4), at(5)], "in bytes");
    let between = shown(&ledger, &claim("bot", Some(at(3))));
    assert_eq!(
        between,
        [at(4), at(5), at(6)],
        "past one, and not to the last"
    );
    assert_eq!(shown(&ledger, &claim("bot", Some(at(5)))), [at(6), at(7)]);

    let proof = ledger.prove(&all).unwrap();
    let Shows::Mails(leaves, through) = &proof.shows else {
        panic!("{proof:?}");
    };
    assert_eq!(*through, Some(at(5)));
    for said in [None, Some(at(4)), Some(at(6)), Some(at(2))] {
        let shows = Shows::Mails(leaves.clone(), said);
        let forged = Proof {
            shows,
            ..proof.clone()
        };
        assert!(read(&ledger, &forged, &all).is_err(), "{said:?}");
    }
}

#[test]
fn a_proof_shows_so_many_mails_at_most() {
    let mut ledger = letting_in();
    for arg in ["bot 9", "bot 8"] {
        applies(&mut ledger, 2, vec![called("mail", arg); 129]);
    }
    let first = shown(&ledger, &claim("bot", None));
    assert_eq!(first.len(), 256);
    let last = first.last().copied();
    assert_eq!(shown(&ledger, &claim("bot", last)).len(), 2);
}

#[test]
fn a_proof_that_ends_at_a_mail_that_is_not_there_says_nothing() {
    let ledger = letting_in();
    let all = claim("bot", None);
    let proof = ledger.prove(&all).unwrap();
    let Shows::Mails(leaves, None) = &proof.shows else {
        panic!("{proof:?}");
    };
    let shows = Shows::Mails(leaves.clone(), Some(at(9)));
    let forged = Proof { shows, ..proof };
    assert!(read(&ledger, &forged, &all).is_err());
    let after = claim("bot", Some(at(9)));
    assert!(read(&ledger, &forged, &after).is_err(), "nor past itself");
}
