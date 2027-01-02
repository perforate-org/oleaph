use oleaph_beacon::{Draws, Root, Word};
use oleaph_consensus::NodeId;

use super::{Chances, pass, sitting, statement};
use crate::checkpoint::Height;
use crate::committee::{Endorsement, Vouchers};
use crate::fixture::{dealt, key, keyed, vouchers};
use crate::order::{Docket, Order};
use crate::view::Epoch;

fn root() -> Root {
    dealt(1).0
}

/// The order in which `by` says `word`, signed by `signer`.
fn says((by, signer): (u64, u64), word: Vec<u8>) -> Docket {
    let signature = key(signer).sign(&statement(&word, vouchers().domain()));
    let by = Endorsement::new(NodeId::new(by), signature);
    Docket::new(Order::Deal(word, by).encode())
}

/// Has `draws` read a height with `commands`, and returns whether that took a
/// place.
fn reads(draws: &mut Draws, commands: &[Docket], vouchers: &Vouchers) -> bool {
    let at = (draws, &sitting(vouchers));
    pass(at, (Height::new(7), commands), vouchers).is_some()
}

#[test]
fn a_word_counts_only_as_the_member_that_signed_it_says_it() {
    let mut draws = Draws::default();
    assert!(!reads(&mut draws, &[], &vouchers()));
    let before = draws.clone();
    let word = Word::Deals(0, root()).encode();
    let another = {
        let signed = Endorsement::new(NodeId::new(1), key(1).sign(&word));
        Docket::new(Order::Deal(word.clone(), signed).encode())
    };
    let garbage = says((1, 1), vec![7; 41]);
    for wrong in [
        says((1, 2), word.clone()),
        says((5, 5), word.clone()),
        another,
        garbage,
    ] {
        assert!(!reads(&mut draws, &[wrong], &vouchers()));
        assert_eq!(draws, before);
    }
    assert!(!reads(&mut draws, &[says((1, 1), word)], &vouchers()));
    assert_ne!(draws, before);
}

#[test]
fn a_height_takes_a_place_if_it_asks_or_an_order_has_one_beside_it() {
    let dealt = Chances::dealt(&vouchers()).draws().clone();
    let other = Docket::new(Order::Tick.encode());
    let takes = |commands: &[Docket]| reads(&mut dealt.clone(), commands, &vouchers());
    assert!(!takes(&[]));
    assert!(!takes(std::slice::from_ref(&other)));
    assert!(takes(&[other.clone(), Docket::new(Order::Ask.encode())]));
    assert!(takes(&[other.asking()]));
}

#[test]
fn what_is_signed_is_of_one_word_in_one_domain() {
    let domain = vouchers().domain();
    let signed = [domain.as_bytes(), &b"oleaph-beacon word"[..], b"it"].concat();
    assert_eq!(statement(b"it", domain), signed);
}

#[test]
fn ledgers_that_read_other_deals_are_not_alike() {
    let dealt = Chances::dealt(&vouchers());
    assert_ne!(dealt, Chances::default());
    let mut later = dealt.clone();
    let passed = later.pass((Height::new(1), &[]), &vouchers(), None);
    assert_eq!(passed, Some(()));
    assert_eq!(
        later, dealt,
        "the height that runs does not tell them apart"
    );
}

#[test]
fn nothing_dealt_counts_for_another_committee() {
    let mut draws = Chances::dealt(&vouchers()).draws().clone();
    let later = Vouchers::new(Epoch::new(2), keyed([2; 4]), vouchers().domain());
    let ask = [Docket::new(Order::Ask.encode())];
    assert!(reads(&mut draws.clone(), &ask, &vouchers()));
    assert!(!reads(&mut draws, &ask, &later));
}
