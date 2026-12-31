//! Tests of the daemons that call the apps of the spaces that share a shard.

use oleaph_crypto::Principal;
use oleaph_shard::ShardId;
use oleaph_storage::{Call, Command, DaemonCall, DaemonTurn, Install, Span, Window, WriteBatch};

use super::{
    GAME, Ledger, Quota, SHOP, Shared, Tenant, both, done, giver, holding, install, kept_by,
    landed, me, proof, refusal, says, shop, shown, within,
};
use crate::replica::rules::shared::Errand;

/// Lets the daemon `bot` in to the apps of `SHOP`, by the key of `principal`.
fn lets_in(principal: &Principal) -> Command {
    let daemons = format!("bot={principal}").parse().unwrap();
    within(SHOP, Install::Daemons(daemons))
}

/// The first call that the daemon `named` makes in its first turn, which adds
/// to what the shop of `tenant` counts.
fn adds(tenant: Tenant, named: &str) -> Command {
    let turn = DaemonTurn::new(1, 1, 1);
    let number = DaemonCall::new(named.parse().unwrap(), turn, [1; 32]);
    let args = vec![b"1".to_vec(), b"n".to_vec()];
    let call = Call::app(shop(), b"adds".to_vec(), Vec::new(), args)
        .from_daemon(named.parse().unwrap(), Some(number));
    Command::Call(call).under(&tenant.prefix()).unwrap()
}

/// How often the shop of `SHOP` was added to.
fn count(ledger: &Ledger) -> usize {
    kept_by(ledger, SHOP, b"n").map_or(0, |counted| counted.len())
}

#[test]
fn a_space_lets_in_daemons_of_its_own() {
    let mut ledger = both();
    done(
        &mut ledger,
        vec![install(SHOP, b"one"), install(GAME, b"two")],
    );
    let barred = "lets no daemon of that name in";
    says(&refusal(&mut ledger, adds(SHOP, "bot")), barred);
    let another = Principal::from_bytes(b"bob").unwrap();
    done(&mut ledger, vec![lets_in(&another)]);
    says(&refusal(&mut ledger, adds(SHOP, "bot")), barred);
    done(&mut ledger, vec![lets_in(&me()), adds(SHOP, "bot")]);
    assert_eq!(count(&ledger), 1, "it is in");
    says(&refusal(&mut ledger, adds(SHOP, "other")), barred);
    says(&refusal(&mut ledger, adds(GAME, "bot")), barred);
    assert_eq!(count(&ledger), 1);
}

#[test]
fn a_call_of_a_daemon_runs_once_wherever_the_space_is() {
    let mut giver = giver();
    let rules = Shared::new(ShardId::new(2)).on(Quota::new(1_000_000, 0));
    let mut taker = holding(1, rules, WriteBatch::new());
    let commands = vec![install(SHOP, b"one"), lets_in(&me())];
    done(&mut giver, commands);
    let twice = || vec![adds(SHOP, "bot"), adds(SHOP, "bot")];
    done(&mut giver, twice());
    assert_eq!(count(&giver), 1, "once");

    let errand = Window::from(Span::only(&Errand::key(ShardId::new(1), 0)));
    let begin = (Vec::new(), proof(&giver, 2, &errand));
    assert_eq!(shown(&mut taker, begin), "");
    assert_eq!(super::bring(&mut taker, &giver, b"one"), "");
    assert_eq!(landed(&mut taker, &giver), "");
    let record = Span::only(&SHOP.record()).into();
    let near = (SHOP.landing(), proof(&taker, 1, &record));
    assert_eq!(shown(&mut giver, near), "", "it lets go");
    assert_eq!(landed(&mut taker, &giver), "");
    done(&mut taker, twice());
    assert_eq!(count(&taker), 1, "nor does it there");
}
