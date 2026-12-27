//! When a member says that it sits in its epoch.

use std::time::Duration;

use oleaph_consensus::NodeId;

use super::{Message, Table, closed};
use crate::view::{Epoch, Time};

const AT: Time = Time::new(1_000_000_000_000);

#[test]
fn a_member_gives_its_word_again_until_it_is_a_second_old() {
    let mut table = Table::new();
    let member = &mut table.members[1];
    let word = member.presence(AT).unwrap();
    let vouchers = member.vouchers().clone();
    assert_eq!(word.verify(NodeId::new(2), &vouchers), Ok(()));
    assert!(word.is_within(Duration::ZERO, AT), "just now");
    let last = AT.after(Duration::from_secs(1));
    assert_eq!(member.presence(last), Some(word), "the same");
    let after = last.after(Duration::from_nanos(1));
    let next = member.presence(after).unwrap();
    assert!(next.is_within(Duration::ZERO, after), "another");
}

#[test]
fn a_member_says_nothing_between_two_epochs() {
    let mut table = Table::new();
    let before = table.members[0].presence(AT).unwrap();
    table = closed();
    assert_eq!(table.members[0].presence(AT), None, "it closed the epoch");
    for seat in 1..3 {
        let closing = table.members[seat].closing.clone().unwrap();
        let told = Message::Succeeded(Box::new(closing.succession().clone()));
        let from = table.members[seat].node();
        table.tell(0, super::Told::Heard(from, told));
    }
    let member = &mut table.members[0];
    assert_eq!(member.epoch(), Epoch::new(1));
    let word = member.presence(AT).unwrap();
    let vouchers = member.vouchers().clone();
    assert_eq!(word.verify(NodeId::new(1), &vouchers), Ok(()), "the next");
    assert!(before.verify(NodeId::new(1), &vouchers).is_err());
}
