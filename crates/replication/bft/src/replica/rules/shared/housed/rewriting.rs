//! Tests of the apps of the spaces that share a shard as they rewrite what they
//! keep.

use std::sync::Arc;

use oleaph_data::{Format, unmarked};
use oleaph_storage::{Abort, Command, Deadline, Digest, Install, Span, Window, WriteBatch};

use super::{
    Errand, GAME, Ledger, Quota, Residence, SHOP, ShardId, Shared, Tenancy, Tenant, bytes, done,
    giver, holding, install, landed, me, proof, ran, shown, tenancy, told, within,
};
use crate::fixture::committee;
use crate::replica::rules::fixture::{ANEW, FOR_GOOD, shop};

/// How many values the shop of each space keeps.
const KEPT: usize = 100;

/// The key of a value of the shop of `tenant`.
fn key(tenant: Tenant, number: usize) -> Vec<u8> {
    tenant.key(format!("app/shop/m{number:03}").as_bytes())
}

/// `batch`, which also puts as many values of the shop of `tenant`, each in the
/// first format.
fn old(batch: WriteBatch, tenant: Tenant) -> WriteBatch {
    (0..KEPT).fold(batch, |batch, number| batch.put(key(tenant, number), "a"))
}

/// A shard on `quota` that both spaces share, whose shops keep as many values
/// in the first format, and run a version that knows of the next.
fn keeping(quota: Quota) -> Ledger {
    let opened = Residence::opened(Tenancy::new([me()]));
    let batch = [SHOP, GAME].iter().fold(WriteBatch::new(), |batch, space| {
        let batch = opened.clone().put(*space, batch).unwrap();
        old(batch, *space)
    });
    let mut ledger = holding(1, Shared::new(ShardId::new(2)).on(quota), batch);
    for tenant in [SHOP, GAME] {
        done(&mut ledger, vec![install(tenant, b"asks")]);
        done(&mut ledger, vec![install(tenant, ANEW)]);
    }
    ledger
}

/// Has the shop of `tenant` write the next format from now on.
fn goes_on(tenant: Tenant) -> Command {
    let (app, with) = (shop(), Digest::component(ANEW));
    within(tenant, Install::Format { app, with })
}

/// How many values of the shop of `tenant` are in the next format.
fn anew(ledger: &Ledger, tenant: Tenant) -> usize {
    let is_anew = |number: &usize| {
        let value = ledger.kv().get(&key(tenant, *number)).unwrap().unwrap();
        unmarked(&value).unwrap().0 != Format::FIRST
    };
    (0..KEPT).filter(is_anew).count()
}

/// How many heights in `second` it takes until none is to come at once.
fn heights(ledger: &mut Ledger, second: u64) -> usize {
    let is_due = |ledger: &Ledger| {
        let next = ledger.errand(&committee());
        next.is_some_and(|due| due.millis() <= second.saturating_mul(1000))
    };
    let mut ran_empty = 0;
    while is_due(ledger) {
        assert!(ran(ledger, second, Vec::new()).is_empty());
        ran_empty += 1;
        assert!(ran_empty < 20, "it never ends");
    }
    ran_empty
}

//= docs/shared-shards.md#run-apps
//# The shard's members rewrite the data of an app that changed its format bit by bit, and each step
//# costs what a call does.
#[test]
fn the_members_rewrite_what_an_app_of_a_space_keeps() {
    let mut ledger = keeping(Quota::new(1_000_000, 0));
    assert_eq!(ledger.errand(&committee()), None);
    let stored = bytes(&ledger, SHOP);
    let units = |ledger: &Ledger| tenancy(ledger, SHOP).usage().total();
    done(&mut ledger, vec![goes_on(SHOP)]);
    assert_eq!(anew(&ledger, SHOP), 0);
    assert!(ledger.errand(&committee()).is_some());
    let before = units(&ledger);
    let took = heights(&mut ledger, 0);
    assert!((2..6).contains(&took), "some at a height: {took}");
    assert_eq!((anew(&ledger, SHOP), anew(&ledger, GAME)), (KEPT, 0));
    assert_eq!(ledger.errand(&committee()), None);
    let steps = u64::try_from(took).unwrap();
    assert_eq!(units(&ledger), before + steps);
    assert!(bytes(&ledger, SHOP) > stored, "a value tells its format");

    // The one of before cannot read it.
    let back = Install::Switch {
        app: shop(),
        digest: Digest::component(b"asks"),
    };
    let refused = told(&ran(&mut ledger, 0, vec![within(SHOP, back)]));
    assert!(
        matches!(refused[..], [Some(Abort::Outdated(_))]),
        "{refused:?}"
    );
}

#[test]
fn two_spaces_rewrite_side_by_side() {
    let mut ledger = keeping(Quota::new(1_000_000, 0));
    done(&mut ledger, vec![goes_on(SHOP), goes_on(GAME)]);
    let _none = ran(&mut ledger, 0, Vec::new());
    let some = anew(&ledger, SHOP);
    assert!((1..KEPT).contains(&some), "{some}");
    assert_eq!(anew(&ledger, GAME), some);
    let _took = heights(&mut ledger, 0);
    assert_eq!((anew(&ledger, SHOP), anew(&ledger, GAME)), (KEPT, KEPT));
}

#[test]
fn a_space_that_used_its_share_rewrites_later() {
    let mut ledger = keeping(Quota::new(1_000_000, 0));
    done(&mut ledger, vec![goes_on(SHOP)]);
    let mut ledger = ledger.ruled(Arc::new(Shared::new(ShardId::new(2)).on(Quota::new(1, 0))));
    let _one = heights(&mut ledger, 1);
    let some = anew(&ledger, SHOP);
    assert!(some < KEPT, "{some}");
    let next = ledger.errand(&committee());
    assert!(next > Some(Deadline::from_millis(1000)), "{next:?}");
    for second in 2..9 {
        let _took = heights(&mut ledger, second);
    }
    assert_eq!(anew(&ledger, SHOP), KEPT);
}

#[test]
fn a_version_that_leaves_a_format_does_so_only_if_that_is_meant() {
    let mut ledger = keeping(Quota::new(1_000_000, 0));
    let refused = told(&ran(&mut ledger, 0, vec![install(SHOP, FOR_GOOD)]));
    assert_eq!(refused, [Some(Abort::Parting(Format::FIRST))]);
    let leaving = Install::Leaving {
        app: shop(),
        body: FOR_GOOD.to_vec(),
        format: Format::FIRST,
    };
    done(&mut ledger, vec![within(SHOP, leaving)]);
    let _took = heights(&mut ledger, 0);
    assert_eq!(anew(&ledger, SHOP), KEPT);
}

//= docs/shared-shards.md#run-apps
//# A space that moves meanwhile goes on where it was.
#[test]
fn a_space_that_moves_goes_on_with_its_data_there() {
    let mut giver = giver();
    let rules = Shared::new(ShardId::new(2)).on(Quota::new(1_000_000, 0));
    let mut taker = holding(1, rules, WriteBatch::new());
    done(&mut giver, vec![Command::Kv(old(WriteBatch::new(), SHOP))]);
    done(&mut giver, vec![install(SHOP, b"asks")]);
    done(&mut giver, vec![install(SHOP, ANEW), goes_on(SHOP)]);
    let _none = ran(&mut giver, 0, Vec::new());
    let some = anew(&giver, SHOP);
    assert!((1..KEPT).contains(&some), "{some}");

    let errand = Window::from(Span::only(&Errand::key(ShardId::new(1), 0)));
    let begin = (Vec::new(), proof(&giver, 2, &errand));
    assert_eq!(shown(&mut taker, begin), "");
    for part in [ANEW, b"asks"] {
        assert_eq!(super::bring(&mut taker, &giver, part), "");
    }
    assert_eq!(landed(&mut taker, &giver), "");
    let record = Span::only(&SHOP.record()).into();
    let near = (SHOP.landing(), proof(&taker, 1, &record));
    assert_eq!(shown(&mut giver, near), "", "it lets go");
    assert_eq!(landed(&mut taker, &giver), "");

    let gone = anew(&giver, SHOP);
    assert_eq!(anew(&taker, SHOP), gone);
    assert_eq!(giver.errand(&committee()), None, "there alone");
    assert!((1..20).contains(&heights(&mut taker, 1)));
    assert_eq!((anew(&taker, SHOP), anew(&giver, SHOP)), (KEPT, gone));
}

#[test]
fn no_one_has_a_step_done_but_the_members() {
    let mut ledger = keeping(Quota::new(1_000_000, 0));
    let step = within(SHOP, Install::Rewriting(shop()));
    let refused = super::refusal(&mut ledger, step);
    super::says(&refused, "without being told");
}
