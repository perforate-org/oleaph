//! Tests of what is told of the versions of the apps of the spaces that share a
//! shard.

use std::ops::Bound;

use oleaph_storage::{End, Installed, Pausing, Span, WriteBatch};

use super::{
    Command, Errand, GAME, Install, Ledger, Quota, SHOP, ShardId, Shared, both, bring, bytes, done,
    entry_of, giver, holding, in_all, install, landed, proof, ran, recounted, refusal, says, shop,
    shown, within,
};
use crate::rejection::Undone;

/// Nobody may ask anything of the app until then.
const PAUSED: &str = "paused:/@1767225600000";

/// How many keys of what is told of apps `ledger` has for `SHOP`.
fn keys(ledger: &Ledger) -> usize {
    let start = Installed::history(&SHOP.prefix());
    let past = End::past_prefix(&start);
    let range = ledger.kv().range(Bound::Included(&start), past.bound());
    range.map(Result::unwrap).count()
}

fn pause(pausing: &str) -> Command {
    let pausing: Pausing = pausing.parse().unwrap();
    within(
        SHOP,
        Install::Pause {
            app: shop(),
            pausing,
        },
    )
}

//= docs/shared-shards.md#run-apps
//# of its apps itself, the last 32 changes of each.
#[test]
fn a_space_tells_who_gave_its_apps_which_versions() {
    let mut ledger = both();
    done(&mut ledger, vec![install(SHOP, b"one")]);
    assert_eq!(
        recounted(&ledger, SHOP),
        [entry_of("live", b"one", "controller")]
    );
    assert_eq!(recounted(&ledger, GAME), []);
    let (held, all) = (bytes(&ledger, SHOP), in_all(&ledger));

    done(&mut ledger, vec![install(SHOP, b"one"), pause(PAUSED)]);
    done(&mut ledger, vec![pause(PAUSED), pause("unpaused:/")]);
    let told = [
        entry_of("unpaused:/", b"one", "controller"),
        entry_of(PAUSED, b"one", "controller"),
        entry_of("live", b"one", "controller"),
    ];
    assert_eq!(
        recounted(&ledger, SHOP),
        told,
        "none of what changes nothing"
    );
    assert!(bytes(&ledger, SHOP) > held, "it counts");
    assert_eq!(
        in_all(&ledger).checked_sub(all),
        bytes(&ledger, SHOP).checked_sub(held)
    );

    for _ in 0..3 {
        let turns = [b"two", b"one"].map(|body| install(SHOP, body));
        let turns = turns.iter().cycle().take(14).cloned().collect();
        done(&mut ledger, turns);
    }
    let last = recounted(&ledger, SHOP);
    assert_eq!((last.len(), keys(&ledger)), (32, 32));
    assert_eq!(last.first(), Some(&entry_of("live", b"one", "controller")));
    assert_eq!(last.get(1), Some(&entry_of("live", b"two", "controller")));
    assert!(
        last.iter().all(|(change, ..)| change == "live"),
        "the newest"
    );
}

#[test]
fn nothing_is_told_of_an_app_that_is_gone() {
    let mut ledger = both();
    done(&mut ledger, vec![install(SHOP, b"one")]);
    let app = "shop-too".parse().unwrap();
    let body = b"two".to_vec();
    done(&mut ledger, vec![within(SHOP, Install::App { app, body })]);
    assert_eq!(keys(&ledger), 2);
    done(&mut ledger, vec![within(SHOP, Install::Removal(shop()))]);
    assert_eq!((recounted(&ledger, SHOP), keys(&ledger)), (vec![], 1));
    done(&mut ledger, vec![install(SHOP, b"two")]);
    assert_eq!(
        recounted(&ledger, SHOP),
        [entry_of("live", b"two", "controller")]
    );
}

#[test]
fn what_is_told_goes_where_the_space_goes() {
    let mut giver = giver();
    let rules = Shared::new(ShardId::new(2)).on(Quota::new(1_000_000, 0));
    let mut taker = holding(1, rules, WriteBatch::new());
    done(&mut giver, vec![install(SHOP, b"one")]);
    let expect = Span::only(&Errand::key(ShardId::new(1), 0)).into();
    let begin = (Vec::new(), proof(&giver, 2, &expect));
    assert_eq!(shown(&mut taker, begin), "");
    assert_eq!(bring(&mut taker, &giver, b"one"), "");
    assert_eq!(landed(&mut taker, &giver), "");
    let record = Span::only(&SHOP.record()).into();
    let near = (SHOP.landing(), proof(&taker, 1, &record));
    assert_eq!(shown(&mut giver, near), "", "it lets go");
    assert_eq!(landed(&mut taker, &giver), "");
    done(&mut taker, vec![install(SHOP, b"two")]);
    let told = [
        entry_of("live", b"two", "controller"),
        entry_of("live", b"one", "controller"),
    ];
    assert_eq!(recounted(&taker, SHOP), told);
}

#[test]
fn what_is_garbled_is_told_as_such() {
    let key = [
        Installed::history(&SHOP.prefix()).as_slice(),
        b"shop/\0\0\0\0",
    ]
    .concat();
    let rules = Shared::new(ShardId::new(2)).on(Quota::new(1_000_000, 0));
    let ledger = holding(1, rules, WriteBatch::new().put(key, "said"));
    let area = SHOP.prefix();
    let told = ledger.apps().history(ledger.kv(), (Some(&area), &shop()));
    let Err(Undone::Refused(why)) = told else {
        panic!("{told:?}");
    };
    says(&why.to_string(), "garbled");
}

#[test]
fn nobody_but_the_shard_writes_what_is_told() {
    let mut ledger = both();
    done(&mut ledger, vec![install(SHOP, b"one")]);
    let key = [Installed::history(&SHOP.prefix()).as_slice(), b"shop/none"].concat();
    let write = Command::Kv(WriteBatch::new().put(key.clone(), "said"));
    let ended = ran(&mut ledger, 0, vec![write]);
    assert!(ledger.kv().get(&key).unwrap().is_none(), "{ended:?}");
    says(&refusal(&mut ledger, install(SHOP, b"two")), "");
    assert_eq!(recounted(&ledger, SHOP).len(), 2);
}
