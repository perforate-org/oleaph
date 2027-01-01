//! What a replica tells of a version of an app that some people get first, and
//! how it reports what it finds of it.

use oleaph_crypto::Principal;
use oleaph_rollout::Phase;
use oleaph_storage::{Debut, Digest, Install, Manifest, Packed, Steer};

use super::super::{Cluster, EXPIRY, Write, put};
use crate::fixture::{caller, ingress, whom};
use crate::order::SignedIngress;
use crate::replica::fixture::shop;
use crate::replica::{Finding, Report, Setting, Terms};

/// The replicas of a shard whose app `shop` has a new version on its way.
fn setting_out() -> Cluster {
    let cluster = Cluster::shaped((
        |ledger| {
            let me = Principal::of(&caller().verifying_key());
            ledger.on(Terms::first().with(Setting::Control(me)))
        },
        |config| config,
    ));
    let app = shop;
    let installs = [
        Install::App {
            app: app(),
            body: b"live".to_vec(),
        },
        Install::Part(Packed::plain(b"next")),
        Install::Assembly {
            app: app(),
            debut: Debut::Trial,
            manifest: Manifest::of(b"next").0,
        },
        Install::Steer {
            app: app(),
            steer: Steer::Begin {
                turn: 1,
                digest: Digest::component(b"next"),
                base: Digest::component(b"live"),
                plan: "5% 10s, 50% 20s".parse().unwrap(),
            },
        },
    ];
    for (nonce, install) in (1..).zip(installs) {
        let command = Write::Install(install).encode();
        let command = command.unwrap().payload().to_vec();
        let signed = SignedIngress::sign(&caller(), &whom(), ingress(EXPIRY, nonce, command));
        cluster.run(1, signed);
    }
    cluster
}

#[test]
fn enough_members_that_report_a_failing_version_stop_it() {
    let cluster = setting_out();
    let phase = |node: u64| {
        let replica = cluster.replica(node);
        let rollout = replica.rollout((None, &shop())).ok().flatten().unwrap();
        assert_eq!(replica.rollouts(), [(None, shop(), rollout.clone())]);
        rollout.phase().clone()
    };
    let other = "other".parse().unwrap();
    let none = cluster.replica(1).rollout((None, &other));
    assert_eq!(none.ok(), Some(None));
    assert!(matches!(phase(1), Phase::Underway(_)));

    let report = Report::new(shop(), 1, Finding::Failing);
    let reports = |node: u64| cluster.finish(cluster.replica(node).report(&report));
    reports(1).unwrap();
    assert!(matches!(phase(1), Phase::Underway(_)), "one alone may lie");
    reports(1).unwrap();
    assert!(matches!(phase(1), Phase::Underway(_)), "it is still one");
    reports(2).unwrap();
    // The shard acts on what they said at its next height.
    cluster.run(1, put(5, "a", b"1"));
    assert_eq!(phase(1), Phase::Stopped);
}
