//! What a shard makes of the words of an app that signs people in, on a shard of
//! another space or its own.

use std::slice;
use std::time::Duration;

use oleaph_codec::Reader;
use oleaph_cow::{Id as _, Lasts as _};
use oleaph_crypto::{Algorithm, Chain, Delegation, Principal, Root, SigningKey, Word, to_hex};
use oleaph_shard::{Applied, Epoch, Shard, ShardId, ShardState};
use oleaph_storage::{
    Call, Caller, Command, Deadline, End, Face, Given, Install, KvState, RequestHead, SignInApp,
    SpaceId, Span, Whereabouts,
};

use super::{Heard, MOST, MOST_OF_ONE, PlaceId, SOONEST, WordId, Words};
use crate::fixture::{Tick, vouchers};
use crate::order::{Asked, Order};
use crate::replica::certified::Claim;
use crate::replica::ledger::{Ledger, Settled};
use crate::replica::rules::apps::letters::Carried;
use crate::replica::rules::fixture::{
    apply, controlling, install, peer, shop, signed_for, vouched,
};
use crate::replica::terms::{Setting, Terms};
use crate::view::Time;

/// The space of the app that signs people in, which shard 3 holds.
const SIGNING: SpaceId = SpaceId::new(7);

const PERSON: [u8; 32] = [5; 32];

/// When the words of the tests end.
const END: Duration = Duration::from_secs(3_600);

fn at(since: Duration) -> Deadline {
    Deadline::ZERO.after(since)
}

/// The shard that holds the whole of `space`.
fn whole(space: SpaceId, id: u64) -> Shard {
    Shard::new(
        space,
        ShardId::new(id),
        Span::new("", End::Unbounded).unwrap(),
        Epoch::ZERO,
    )
}

/// A ledger of `shard` with the app on it, which believes the committee of
/// shard 3.
fn ledger(shard: &Shard) -> Ledger {
    let terms = Terms::first().with(Setting::Peer(ShardId::new(3), SIGNING, peer(3)));
    let state = ShardState::new(shard.clone(), KvState::default());
    let mut ledger = Ledger::new(state).on(controlling(terms)).named("games");
    does(&mut ledger, shard, 1, &install());
    ledger
}

/// Has the ledger of `shard` take `command`, from its controller.
fn does(ledger: &mut Ledger, shard: &Shard, nonce: u8, command: &Command) {
    let order = Order::Command(signed_for(shard, command, nonce)).encode();
    let settled = apply(ledger, order);
    assert!(
        matches!(settled, Settled::Applied(Applied::Data(_))),
        "{settled:?}"
    );
}

/// The app on shard 3 that signs people in.
fn issuer() -> SignInApp {
    SignInApp::new(Whereabouts::new(SIGNING, None), shop())
}

/// The space whose apps take its sign-ins, which shard 1 holds.
fn games() -> Whereabouts {
    Whereabouts::new(SpaceId::DEFAULT, None)
}

fn session() -> SigningKey {
    SigningKey::from_seed(Algorithm::MlDsa65, [3; 32])
}

/// The word of `issuer` to the space at `to` that the session key speaks for the
/// person until `until`.
fn word(issuer: &SignInApp, to: &Whereabouts, until: Duration) -> Word {
    let lasts = Delegation::new(session().verifying_key(), at(until).nanos());
    Word::new(
        (issuer.bytes().unwrap(), to.bytes().unwrap()),
        PERSON,
        lasts,
    )
}

/// Has the app on the ledger of `shard` say that `word` is `given`.
fn gives(ledger: &mut Ledger, shard: &Shard, nonce: u8, (word, given): (&Word, Given)) {
    let area = shop().area();
    let leaf = issuer().leaf(&word.digest());
    let args = vec![
        leaf.strip_prefix(area.as_slice()).unwrap().to_vec(),
        given.leaf().to_vec(),
    ];
    let call = Call::app(shop(), b"keeps".to_vec(), Vec::new(), args);
    does(ledger, shard, nonce, &Command::Call(call));
}

/// Two ledgers: of the space that takes the sign-ins of the other's app, and of
/// that one, where the app gave `word`.
fn given(word: &Word) -> (Ledger, Ledger) {
    let here = whole(SpaceId::DEFAULT, 1);
    let mut games = ledger(&here);
    let listed = issuer().to_string().parse().unwrap();
    does(
        &mut games,
        &here,
        2,
        &Command::Install(Install::SignIns(listed)),
    );
    let there = whole(SIGNING, 3);
    let mut signing = ledger(&there);
    gives(&mut signing, &there, 2, (word, Given::Stands));
    (games, signing)
}

/// The proof from `signing` of what it says of `words`.
fn proof(signing: &Ledger, words: &[Word]) -> Carried {
    let leaves = words.iter().map(|word| issuer().leaf(&word.digest()));
    let proof = signing.prove(&Claim::Newest(leaves.collect())).unwrap();
    Carried::Words(words.to_vec(), vouched(signing, 3, proof))
}

/// What became of `carried` alone in the next block of `ledger`, whose state
/// another member reads as it is.
fn carry(ledger: &mut Ledger, carried: &Carried) -> Settled {
    let bytes = carried.encode().unwrap();
    assert_eq!(Carried::decode(&bytes).as_ref(), Ok(carried));
    let foretold = ledger.takes(&bytes);
    let settled = apply(ledger, Order::Carry(bytes).encode());
    if let Err(why) = foretold {
        assert_eq!(settled, Settled::Disallowed(why.told()));
    }
    assert_eq!(ledger.attested(), ledger.afresh());
    settled
}

/// Why `carried` brought `ledger` nothing.
fn refused(ledger: &mut Ledger, carried: &Carried) -> String {
    let settled = carry(ledger, carried);
    let Settled::Disallowed(why) = settled else {
        panic!("taken: {settled:?}");
    };
    why.to_string()
}

/// A call of the app that the session key signed, by what `word` says.
fn asked(word: &Word) -> Call {
    let root = Root::Word(Box::new(word.clone()));
    let request = RequestHead::new(
        ("GET", "node", "/games/shop/tells?arg=1"),
        Vec::new(),
        Deadline::from_millis(60_000),
    )
    .sign(b"", Chain::from_root(root, Vec::new()), &session())
    .unwrap();
    oleaph_web::proven(request, b"", ("games", &shop().into()), Face::Procedures).unwrap()
}

/// Whether the shard of `ledger` takes what the session key signs.
fn lets_in(ledger: &Ledger, word: &Word) -> bool {
    let asks = Asked::default();
    let credence = ledger.credence(&asks);
    credence
        .vouches(ledger.kv(), &asked(word), Deadline::ZERO)
        .is_ok()
}

#[test]
fn a_shard_takes_a_key_once_it_heard_the_app_s_word_on_it() {
    let word = word(&issuer(), &games(), END);
    let (mut games, signing) = given(&word);
    assert!(!lets_in(&games, &word), "unheard");
    assert_eq!(
        carry(&mut games, &proof(&signing, slice::from_ref(&word))),
        Settled::Carried
    );
    assert!(lets_in(&games, &word));
    let person = Principal::of_person(&issuer().bytes().unwrap(), &PERSON);
    assert_eq!(asked(&word).caller(), Caller::Principal(person));
}

#[test]
fn a_word_holds_only_where_and_while_the_space_takes_the_app() {
    let heard = word(&issuer(), &games(), END);
    let (mut games, mut signing) = given(&heard);
    let here = whole(SpaceId::DEFAULT, 1);
    // For another space.
    let elsewhere = word(&issuer(), &Whereabouts::new(SpaceId::new(8), None), END);
    gives(
        &mut signing,
        &whole(SIGNING, 3),
        3,
        (&elsewhere, Given::Stands),
    );
    let why = refused(&mut games, &proof(&signing, &[elsewhere]));
    assert!(why.contains("no space here"), "{why}");
    assert_eq!(
        carry(&mut games, &proof(&signing, slice::from_ref(&heard))),
        Settled::Carried
    );
    let none = Command::Install(Install::SignIns("none".parse().unwrap()));
    does(&mut games, &here, 3, &none);
    assert!(!lets_in(&games, &heard), "taken no longer");
    assert!(refused(&mut games, &proof(&signing, &[heard])).contains("no space here"));
}

#[test]
fn nothing_but_a_fresh_proof_of_the_app_s_own_shard_tells_its_word() {
    let unsaid = word(&issuer(), &games(), END / 2);
    let word = word(&issuer(), &games(), END);
    let (mut games, signing) = given(&word);
    // An app of the same name elsewhere says so.
    let proof = proof(&signing, slice::from_ref(&word));
    let mut other = games
        .clone()
        .on(controlling(Terms::first()).with(Setting::Peer(
            ShardId::new(3),
            SpaceId::new(8),
            peer(3),
        )));
    assert!(refused(&mut other, &proof).contains("no app gave"));
    // A committee that no one here knows.
    let mut alone = games.clone().on(controlling(Terms::first()));
    assert!(refused(&mut alone, &proof).contains("no peer"));
    // The app says it of another word.
    let of_other = signing.prove(&Claim::Newest([issuer().leaf(&word.digest())].into()));
    let forged = Carried::Words(vec![unsaid], vouched(&signing, 3, of_other.unwrap()));
    assert!(!lets_in(&games, &word));
    let _why = refused(&mut games, &forged);
    // Too old.
    let later = Time::at(at(Duration::from_secs(11 * 60)));
    let _none = games.apply(&Tick::at(later, Vec::new()), &vouchers());
    let again = Tick::at(later, vec![Order::Carry(proof.encode().unwrap()).encode()]);
    let settled = games.apply(&again, &vouchers()).remove(0);
    let Settled::Disallowed(why) = settled else {
        panic!("taken: {settled:?}");
    };
    assert!(why.to_string().contains("too old"), "{why}");
}

#[test]
fn a_word_lasts_no_longer_than_it_may() {
    let long = word(
        &issuer(),
        &games(),
        oleaph_storage::SignIns::LONGEST + Duration::from_secs(1),
    );
    let (mut games, signing) = given(&long);
    assert!(refused(&mut games, &proof(&signing, &[long])).contains("two days"));
}

#[test]
fn a_word_ends() {
    let short = word(&issuer(), &games(), Duration::from_secs(60));
    let (mut games, signing) = given(&short);
    assert_eq!(
        carry(&mut games, &proof(&signing, slice::from_ref(&short))),
        Settled::Carried
    );
    let kept = games.attested();
    let later = Time::at(at(Duration::from_secs(61)));
    let _none = games.apply(&Tick::at(later, Vec::new()), &vouchers());
    assert!(!lets_in(&games, &short), "forgotten");
    assert_ne!(games.attested(), kept);
}

#[test]
fn the_key_or_the_app_ends_a_word_for_good() {
    let word = word(&issuer(), &games(), END);
    let (games, mut signing) = given(&word);
    let stood = proof(&signing, slice::from_ref(&word));
    let signature = |key: &SigningKey| key.sign(&word.farewell());
    let farewell = |key: &SigningKey| Carried::Farewell(Box::new(word.clone()), signature(key));

    let mut unheard = games.clone();
    let why = refused(&mut unheard, &farewell(&session()));
    assert!(why.contains("not heard"), "{why}");
    let mut by_key = games.clone();
    assert_eq!(carry(&mut by_key, &stood), Settled::Carried);
    let other = SigningKey::from_seed(Algorithm::MlDsa65, [4; 32]);
    assert!(refused(&mut by_key, &farewell(&other)).contains("did not sign"));
    assert!(lets_in(&by_key, &word));
    assert_eq!(carry(&mut by_key, &farewell(&session())), Settled::Carried);
    assert!(!lets_in(&by_key, &word));
    // The proof that it stood says nothing now.
    assert_eq!(carry(&mut by_key, &stood), Settled::Carried);
    assert!(!lets_in(&by_key, &word));

    gives(
        &mut signing,
        &whole(SIGNING, 3),
        3,
        (&word, Given::Withdrawn),
    );
    let withdrawn = proof(&signing, slice::from_ref(&word));
    for mut by_app in [games.clone(), {
        let mut heard = games;
        assert_eq!(carry(&mut heard, &stood), Settled::Carried);
        heard
    }] {
        assert_eq!(carry(&mut by_app, &withdrawn), Settled::Carried);
        assert_eq!(carry(&mut by_app, &stood), Settled::Carried);
        assert!(!lets_in(&by_app, &word));
    }
}

#[test]
fn a_shard_reads_the_words_of_its_own_apps() {
    let here = whole(SIGNING, 3);
    let mut signing = ledger(&here);
    let word = word(&issuer(), issuer().place(), END);
    let own = Carried::Own(vec![word.clone()]);
    assert!(refused(&mut signing, &own).contains("no app gave"));
    gives(&mut signing, &here, 2, (&word, Given::Stands));
    assert!(refused(&mut signing, &own).contains("no space here"));
    let listed = issuer().to_string().parse().unwrap();
    does(
        &mut signing,
        &here,
        3,
        &Command::Install(Install::SignIns(listed)),
    );
    assert_eq!(carry(&mut signing, &own), Settled::Carried);
    assert!(lets_in(&signing, &word));
}

/// What was heard of the word `nth` for the space `to`, which ends at `until`.
fn heard(to: u8, nth: usize, until: u64, given: Given) -> Heard {
    let mut word = [0; 32];
    word[..8].copy_from_slice(&nth.to_be_bytes());
    Heard {
        to: PlaceId([to; 16]),
        word: WordId(word),
        until,
        given,
    }
}

/// When the word `nth` ends: after those before it.
fn ends(nth: usize) -> u64 {
    u64::try_from(nth).unwrap().saturating_add(10)
}

fn holds(words: &Words, heard: &Heard) -> bool {
    words.known((&heard.to, &heard.word)) == Some(heard)
}

#[test]
fn a_space_leaves_the_others_room_and_loses_its_own_that_end_first() {
    let mut words = Words::default();
    let of = |to, nth: usize| heard(to, nth, ends(nth), Given::Stands);
    assert!(words.hear(of(1, 0)));
    for nth in 0..MOST_OF_ONE {
        assert!(words.hear(of(2, nth)));
    }
    assert_eq!(words.count, MOST_OF_ONE + 1);
    assert!(words.hear(of(2, MOST_OF_ONE)));
    assert_eq!(words.count, MOST_OF_ONE + 1);
    assert!(holds(&words, &of(1, 0)), "the other's stays");
    assert!(!holds(&words, &of(2, 0)) && holds(&words, &of(2, 1)));
    // None that was taken back goes, or it could come back.
    for nth in 1..=SOONEST {
        assert!(words.hear(heard(2, nth, ends(nth), Given::Withdrawn)));
    }
    assert!(!words.hear(of(2, MOST_OF_ONE + 1)), "no room");
}

#[test]
fn a_shard_keeps_so_many_words() {
    let mut words = Words::default();
    let of = |nth: usize| heard(1, nth, ends(nth), Given::Stands);
    for nth in 0..=MOST {
        assert!(words.hear(of(nth)));
    }
    assert_eq!(words.count, MOST);
    assert!(!holds(&words, &of(0)) && holds(&words, &of(1)));
    // One for a space that has none here yet.
    assert!(words.hear(heard(2, 0, 5, Given::Stands)));
    assert_eq!(words.count, MOST);
    assert!(!holds(&words, &of(1)) && holds(&words, &of(2)));
}

#[test]
fn what_either_half_heard_was_taken_back_is_so_in_both() {
    let (stands, gone) = (
        heard(1, 1, 10, Given::Stands),
        heard(1, 1, 10, Given::Withdrawn),
    );
    for (one, other) in [(stands, gone), (gone, stands)] {
        let (mut words, mut joined) = (Words::default(), Words::default());
        assert!(words.hear(one) && joined.hear(other));
        assert!(joined.hear(heard(2, 2, 11, Given::Stands)));
        words.join(&joined);
        assert!(holds(&words, &gone));
        assert_eq!(words.count, 2);
        words.advance(Deadline::from_nanos(11));
        assert_eq!(words.count, 1);
        assert_eq!(
            words.spaces.iter().map(|(_, kept)| kept.until()).min(),
            Some(11)
        );
    }
}

#[test]
fn words_decode_as_they_encode_and_in_order_alone() {
    let mut words = Words::default();
    let all = [
        heard(2, 1, 10, Given::Stands),
        heard(1, 7, 12, Given::Withdrawn),
        heard(1, 3, 11, Given::Stands),
    ];
    for heard in all {
        assert!(words.hear(heard));
    }
    let mut bytes = Vec::new();
    words.encode(&mut bytes).unwrap();
    let decoded = |written: &[u8]| Words::decode(&mut Reader::new(written));
    assert_eq!(decoded(&bytes), Ok(words));
    let (head, entries) = bytes.split_at(4);
    let mut listed: Vec<&[u8]> = entries.chunks(16 + 32 + 8 + 1).collect();
    listed.swap(0, 1);
    assert!(decoded(&[head, &listed.concat()].concat()).is_err());
    assert_eq!(PlaceId::of(&[1; 16]), Some(PlaceId([1; 16])));
    assert_eq!(WordId::of(&[1; 31]), None, "{}", to_hex(&[1]));
}
