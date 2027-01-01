//! What the transactions of spaces that share a shard tell.

use oleaph_codec::put_bytes;
use oleaph_storage::{Abort, Command, Draft, Finished, Telling, Version};

use super::{both, ran, sharing, tenancy, told};
use crate::replica::rules::apps::Posting;
use crate::replica::{Ledger, Quota, Tenant};

use super::{GAME, SHOP};

/// A transaction of `tenant` that tells `message`.
fn telling(tenant: Tenant, message: impl Into<Vec<u8>>) -> Command {
    let mut draft = Draft::new(Version::ZERO);
    draft.tell(Telling::new("home", message).unwrap());
    let Finished::Writes(transaction) = draft.finish() else {
        panic!("it tells");
    };
    let under = Command::Txn(transaction).under(&tenant.prefix());
    under.unwrap()
}

fn joined(messages: &[&str]) -> Vec<u8> {
    let mut joined = Vec::new();
    for message in messages {
        put_bytes(&mut joined, message.as_bytes()).unwrap();
    }
    joined
}

#[test]
fn what_each_space_told_at_a_height_goes_as_one() {
    let mut ledger = both();
    let commands = vec![
        telling(GAME, "a"),
        telling(SHOP, "b"),
        telling(GAME, "c"),
        telling(GAME, "a"),
    ];
    assert_eq!(told(&ran(&mut ledger, 0, commands)), vec![None; 4]);
    let posted = ledger.take_posted().into_iter().map(|posted| {
        let Posting::Told(said) = posted.posting().clone() else {
            panic!("no app said it: {posted:?}");
        };
        let order = posted.order();
        assert_eq!(order.0, ledger.height());
        (order.1, posted.area().cloned(), said)
    });
    let expected = [
        (0, Some(SHOP.prefix()), joined(&["b"])),
        (1, Some(GAME.prefix()), joined(&["a", "c", "a"])),
    ];
    assert_eq!(posted.collect::<Vec<_>>(), expected);
}

#[test]
fn a_space_tells_nothing_as_another() {
    let mut ledger = sharing(Quota::DEFAULT);
    let refused = told(&ran(&mut ledger, 0, vec![telling(GAME, "a")]));
    assert!(
        matches!(&refused[..], [Some(Abort::Barred(_))]),
        "{refused:?}"
    );
    assert_eq!(ledger.take_posted(), []);
}

#[test]
fn a_space_pays_for_what_every_member_tells_every_node() {
    let used = |message: Vec<u8>| {
        let mut ledger: Ledger = both();
        let ended = ran(&mut ledger, 0, vec![telling(SHOP, message)]);
        assert_eq!(told(&ended), [None]);
        tenancy(&ledger, SHOP).usage().total()
    };
    let (short, long) = (used(vec![0; 1 << 10]), used(vec![0; 1 << 16]));
    assert!(long >= short * 16, "{short} and {long}");
}
