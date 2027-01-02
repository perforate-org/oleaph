//! What a replica takes from those who bring versions of apps, and tells of the
//! keys that it saw.

use oleaph_crypto::{Algorithm, ResistantKey};
use oleaph_jobs::{
    Ask, Contents, Grant, Issuer, Machine, Publisher, PublisherId, Reach, Right, ServiceKey,
    Source as From, Token, Trigger, Work,
};
use oleaph_storage::{Digest, Manifest, Packed};

use super::super::*;
use crate::{Commission, Delivered, Delivery, Pass};

/// The jobs of a repository at GitHub, which may put candidates.
fn jobs() -> Publisher {
    let grant = Grant::Candidates(From::Branch("main".to_owned()));
    Publisher::new(Issuer::github(), 1, 2, "deploy.yml".to_owned(), grant).unwrap()
}

/// A cluster whose shard has an app that `publisher` may put versions of.
fn published(publisher: &Publisher) -> Cluster {
    let controlled: Shape = (
        |ledger| {
            let me = Principal::of(&caller().verifying_key());
            ledger.on(Terms::first().with(Setting::Control(me)))
        },
        |config| config,
    );
    let cluster = Cluster::shaped(controlled);
    let app = Install::App {
        app: "shop".parse().unwrap(),
        body: b"one".to_vec(),
    };
    let enrolment = Install::Enrolment {
        app: "shop".parse().unwrap(),
        publisher: [1; 16],
        bucket: None,
        line: publisher.to_string().into(),
    };
    for (nonce, install) in (1..).zip([app, enrolment]) {
        let command = Write::Install(install).encode().unwrap();
        let ingress = ingress(EXPIRY, nonce, command.payload().to_vec());
        cluster.run(1, SignedIngress::sign(&caller(), &whom(), ingress));
    }
    cluster
}

#[test]
fn what_the_shard_has_no_use_for_goes_in_no_block() {
    let cluster = published(&jobs());
    let replica = cluster.replica(1);
    let (height, sent) = (replica.height(), cluster.sent(1));
    let unknown = Delivery::Version(Pass::new([9; 32]));
    let told = replica.deliver(unknown).now_or_never();
    let told = told.expect("at once").unwrap();
    assert!(matches!(told, Delivered::Refused(_)), "{told:?}");
    cluster.carry();
    assert_eq!((replica.height(), cluster.sent(1)), (height, sent));
}

#[test]
fn a_replica_tells_how_long_ago_it_saw_a_key() {
    let cluster = published(&jobs());
    let [one, other] = [1, 2].map(|node| cluster.replica(node));
    let issuer = Issuer::github();
    assert_eq!(one.issuers(), std::slice::from_ref(&issuer));
    let seen = ServiceKey::new("k".to_owned(), vec![0xff; 256]).unwrap();
    assert_eq!(one.since_saw(&issuer, &seen), None, "it said nothing yet");
    cluster
        .finish(one.saw(issuer.clone(), seen.clone()))
        .unwrap();
    let at_first = one.since_saw(&issuer, &seen).unwrap();
    let passes = Duration::from_micros(1);
    let _before = cluster.net.clock.fetch_add(1_000, Ordering::Relaxed);
    let later = one.since_saw(&issuer, &seen).unwrap();
    let since = later.saturating_sub(at_first);
    // The clock moves on a little each time that it is read.
    assert!((passes..passes * 2).contains(&since), "{since:?}");
    assert_eq!(other.since_saw(&issuer, &seen), None, "not its own word");
}

#[test]
fn a_replica_tells_who_may_put_versions_and_how_often_the_live_one_changed() {
    let cluster = published(&jobs());
    for node in 1..=4 {
        let replica = cluster.replica(node);
        let publishers: Vec<_> = replica.publishers().iter().map(|(id, _)| id).collect();
        assert_eq!(publishers, [PublisherId::new([1; 16])], "{node}");
        let turns = ["shop", "none"].map(|app| replica.turn(&app.parse().unwrap()));
        assert_eq!(turns, [1, 0], "{node}");
        assert_eq!(replica.lacked_for(Pass::new([9; 32])), None, "{node}");
        let history = replica.history((None, &"shop".parse().unwrap())).unwrap();
        assert_eq!(history.iter().len(), 1, "{node}");
    }
}

#[test]
fn a_replica_tells_what_a_version_lacks_until_it_is_there() {
    let secret = SigningKey::from_seed(Algorithm::MlDsa65Ed25519, [3; 32]);
    let public = ResistantKey::new(secret.verifying_key()).unwrap();
    let code = Trigger::Branch("main".to_owned());
    let work = Work::new("ours".to_owned(), code, "a".to_owned()).unwrap();
    let machine = Machine::new(secret, work).unwrap();
    let cluster = published(&Publisher::machine(machine.principal(), Reach::Live));
    let replica = cluster.replica(1);
    let (manifest, parts) = Manifest::of(b"two");
    let body = Digest::component(b"two").bytes().try_into().unwrap();
    let contents = Contents::new(body, [7; 32]);
    let ask = Ask::new(PublisherId::new([1; 16]), Right::Live, contents, 1);
    let token = machine.token(&ask, [1; 16], 0);
    let vouched = Token::read(&token)
        .unwrap()
        .check_own(&machine.principal(), &public);
    let pass = Pass::new(vouched.unwrap().fingerprint());
    let brings = |delivery: Delivery| cluster.finish(replica.deliver(delivery)).unwrap();

    let commission = Commission::new(token, Some(public), ask, manifest);
    let commissioned = brings(Delivery::Token(Box::new(commission)));
    assert_eq!(commissioned, Delivered::Taken);
    assert_eq!(replica.lacked_for(pass).unwrap().len(), parts.len());
    for part in parts {
        let told = brings(Delivery::Part(pass, Packed::plain(part)));
        assert_eq!(told, Delivered::Taken);
    }
    assert_eq!(replica.lacked_for(pass), Some(Vec::new()));
    let placed = brings(Delivery::Version(pass));
    assert!(matches!(placed, Delivered::Applied(_)), "{placed:?}");
    assert_eq!(replica.turn(&"shop".parse().unwrap()), 2);
}
