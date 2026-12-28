//! A committee that hands its shard on to itself under other keys.

use std::num::NonZeroU64;
use std::time::Duration;

use oleaph_bft::Epoch;
use oleaph_bft::dag::{Course, Track};
use oleaph_consensus::NodeId;
use oleaph_meta::global::{
    Mutation, Refusal, Registry, Requirements, RequirementsCertificate, Share, Shortfall, Standby,
    Term,
};
use oleaph_shard::ShardId;

use super::fixture::{change, key, pledging, signed};
use super::{Meta, charter, closed, domain_of, handover, refused, requiring};

/// The first epoch as it goes when every one of `members` keeps its turns.
fn keeping(members: &[u64]) -> Course {
    let kept = Track::new(8, 0).unwrap();
    let tracks = members.iter().map(|node| (NodeId::new(*node), kept));
    Course::new(Epoch::FIRST, tracks.collect())
}

//= docs/bft.md#replacing-members-automatically
//# the members renew their keys when the key period ends
#[test]
fn the_same_committee_goes_on_under_other_keys_once_its_term_is_over() {
    let mut meta = Meta::new();
    let (seven, members) = (ShardId::new(7), [11, 12, 13, 14]);
    let _settled = meta.make(&charter(7, &members, &[1, 2, 3], &members));
    let due = |held: &Meta, age| {
        let standby = Standby::kept(held.ledger.kv()).unwrap();
        standby
            .change(seven, &keeping(&members).lasting(age))
            .unwrap()
    };
    let week = Term::WEEK.length();
    let short = week.saturating_sub(Duration::from_nanos(1));
    assert_eq!(due(&meta, short), None, "not yet");
    let again = due(&meta, week).unwrap();
    let first = change(0, &members);
    assert_eq!(again.epoch(), Epoch::new(1), "the epoch after");
    assert_eq!(
        (again.committee(), again.peers()),
        (first.committee(), first.peers()),
        "the same members, before any said another key"
    );
    // The registry's committee sets another term.
    let brief = Term::new(NonZeroU64::new(60).unwrap());
    let none = Requirements::none();
    let set = Requirements::new(
        1,
        none.least(),
        none.region(),
        none.datacenter(),
        none.lapses(),
    )
    .renewing_after(brief);
    let statement = set.statement(super::meta().domain());
    let set = RequirementsCertificate::new(set, signed(&[1, 2, 3], &statement));
    assert_eq!(meta.make(&Mutation::Require(set)), meta.applied(2));
    assert!(due(&meta, brief.length()).is_some(), "past a minute");
    assert_eq!(due(&meta, Duration::from_secs(59)), None, "within it");
}

//= docs/bft.md#replacing-members-automatically
//# A member that lost its vote key gets its seat back through the key it posted
//# to the registry.
#[test]
fn a_member_that_lost_its_key_goes_on_under_the_one_it_pledged() {
    let mut meta = Meta::new();
    let (seven, members) = (ShardId::new(7), [11, 12, 13, 14]);
    let _settled = meta.make(&charter(7, &members, &[1, 2, 3], &members));
    let pledge = pledging(12, &key(95), &key(12), super::meta().domain());
    assert_eq!(meta.make(&pledge), meta.applied(2));
    let twelve = NodeId::new(12);
    let anew = Standby::kept(meta.ledger.kv())
        .unwrap()
        .change(seven, &keeping(&members).lasting(Term::WEEK.length()))
        .unwrap()
        .unwrap();
    assert_eq!(
        anew.committee().key(twelve),
        Some(&key(95).verifying_key()),
        "what it pledged"
    );
    assert_eq!(
        anew.committee().key(NodeId::new(11)),
        change(0, &members).committee().key(NodeId::new(11)),
        "the others as they are"
    );
    // Once a committee seated it so, the key seats it nowhere else.
    let handed = Mutation::Change {
        shard: seven,
        succession: closed(anew, domain_of(7, &members), &[11, 13, 14]),
    };
    assert_eq!(meta.make(&handed), meta.applied(3));
    assert_eq!(Registry::pledged(meta.ledger.kv(), twelve), Ok(None));
}

//= docs/bft.md#requirements
//# A committee that does not meet it is not recorded, except when the same
//# members only change their keys.
#[test]
fn a_committee_keeps_its_seats_when_the_registry_requires_more_of_others() {
    let mut meta = Meta::new();
    let members = [11, 12, 13, 14];
    let _settled = meta.make(&charter(7, &members, &[1, 2, 3], &members));
    let strict = requiring(1, 999, [Share::Any, Share::Any], &[1, 2, 3]);
    assert_eq!(meta.make(&strict), meta.applied(2));
    let fewer = handover(7, domain_of(7, &members), 1, &[11, 12, 13], &[11, 13, 14]);
    let short = Shortfall::Underpowered(NodeId::new(11));
    assert_eq!(meta.make(&fewer), refused(&Refusal::Unfit(short)));
    let same = handover(7, domain_of(7, &members), 1, &members, &[11, 13, 14]);
    assert_eq!(meta.make(&same), meta.applied(3), "under other keys");
}
