use std::path::Path;

use oleaph_crypto::Principal;
use oleaph_meta::HostName;

use super::{Guarding, LetIn, Redis};
use crate::args::{Invocation, UsageError, parse};

/// What a node told `options` says of its Redis door.
fn told(options: &str) -> Result<Option<Redis>, UsageError> {
    let line = format!("run --id 4 --dir d --listen [::1]:1 {options}");
    let told = parse(line.split_whitespace().map(str::to_owned))?;
    Ok(if let Invocation::Run(settings) = told {
        settings.redis().cloned()
    } else {
        None
    })
}

/// Whom one lets in that is told `options`, with its door among them.
fn guarding(options: &str) -> Result<Guarding, UsageError> {
    told(options).map(|redis| redis.expect("it answers").guarding().clone())
}

//= docs/redis.md#redis-clients
//# A server that other machines reach does not start until you say who may
//# connect.
#[test]
fn whom_it_lets_in_is_said_where_others_reach_it() {
    for (door, at) in [
        ("--redis", "0.0.0.0:6379"),
        ("--redis", "[::]:6379"),
        ("--redis", "192.0.2.1:6379"),
        ("--redis-cluster", "192.0.2.1:7000"),
    ] {
        let open = UsageError::Open(door, at.parse().unwrap());
        assert_eq!(guarding(&format!("{door} {at}")), Err(open), "{at}");
        let anyone = guarding(&format!("{door} {at} --redis-anyone")).unwrap();
        assert_eq!(anyone.let_in(), &LetIn::Anyone);
        for (option, flag) in [
            ("--redis-passwords p", "--redis-passwords"),
            ("--redis-writer 2vxsx-fae", "--redis-writer"),
        ] {
            let plain = Err(UsageError::Without(flag, "--redis-cert"));
            assert_eq!(guarding(&format!("{door} {at} {option}")), plain);
            let encrypted = format!("{door} {at} {option} --redis-cert c --redis-key k");
            assert!(guarding(&encrypted).unwrap().certificate().is_some());
        }
    }
    for at in [
        "127.0.0.1:1",
        "127.9.9.9:1",
        "[::1]:1",
        "[::ffff:127.0.0.1]:1",
    ] {
        let within = guarding(&format!("--redis {at}")).unwrap();
        assert_eq!(within.let_in(), &LetIn::Anyone, "{at}");
        assert_eq!(within.certificate(), None);
        assert_eq!(within.passwords(), None);
    }
}

#[test]
fn those_it_knows_are_of_a_file_or_have_a_key() {
    let [one, other] = [1, 2].map(|byte| Principal::from_bytes(&[byte]).unwrap());
    let options = format!(
        "--redis-writer {one} --redis-passwords p --redis 127.0.0.1:1 --redis-writer {other}"
    );
    let known = guarding(&options).unwrap();
    assert_eq!(known.passwords(), Some(Path::new("p")));
    let expected = LetIn::Known {
        writers: [one, other].into(),
        passwords: Some("p".into()),
    };
    assert_eq!(known.let_in(), &expected);
    for (option, flag) in [
        ("--redis-passwords p", "--redis-passwords"),
        ("--redis-writer 2vxsx-fae", "--redis-writer"),
    ] {
        let both = guarding(&format!("--redis 127.0.0.1:1 --redis-anyone {option}"));
        assert_eq!(both, Err(UsageError::Both("--redis-anyone", flag)));
    }
    assert!(matches!(
        guarding("--redis 127.0.0.1:1 --redis-writer me"),
        Err(UsageError::Value { option: "--redis-writer", value }) if value == "me"
    ));
    assert_eq!(
        guarding("--redis 127.0.0.1:1 --redis-all"),
        Err(UsageError::Option("--redis-all".to_owned()))
    );
}

#[test]
fn none_of_it_goes_without_the_door_or_half() {
    for (option, flag) in [
        ("--redis-db 1=a", "--redis-db"),
        ("--redis-anyone", "--redis-anyone"),
        ("--redis-writer 2vxsx-fae", "--redis-writer"),
        ("--redis-passwords p", "--redis-passwords"),
        ("--redis-cert c", "--redis-cert"),
        ("--redis-key k", "--redis-key"),
    ] {
        assert_eq!(told(option), Err(UsageError::Without(flag, "--redis")));
    }
    assert_eq!(told(""), Ok(None));
    for (one, other) in [
        ("--redis-cert", "--redis-key"),
        ("--redis-key", "--redis-cert"),
    ] {
        let half = guarding(&format!("--redis 127.0.0.1:1 {one} x"));
        assert_eq!(half, Err(UsageError::Without(one, other)));
    }
}

#[test]
fn a_gateway_takes_the_same() {
    let gateway = |options: &str| {
        let line = format!("redis --dir d --charter c {options}");
        parse(line.split_whitespace().map(str::to_owned))
    };
    let Ok(Invocation::Redis(known)) = gateway("--redis-passwords p") else {
        panic!("parses");
    };
    assert_eq!(known.guarding().passwords(), Some(Path::new("p")));
    let open = UsageError::Open("--listen", "0.0.0.0:1".parse().unwrap());
    assert_eq!(gateway("--listen 0.0.0.0:1"), Err(open));
    assert!(gateway("--listen 0.0.0.0:1 --redis-anyone").is_ok());
}

#[test]
fn a_node_of_a_redis_cluster_has_a_name() {
    let named = told("--redis-cluster-name n1.db --redis-cluster 127.0.0.1:1").unwrap();
    let named = named.expect("it answers");
    assert_eq!(named.served().host().map(HostName::as_str), Some("n1.db"));
    let unnamed = told("--redis-cluster 127.0.0.1:1")
        .unwrap()
        .expect("it answers");
    assert_eq!(unnamed.served().host(), None);
    for (options, needed) in [
        ("--redis-cluster-name n1", "--redis"),
        (
            "--redis-cluster-name n1 --redis 127.0.0.1:1",
            "--redis-cluster",
        ),
    ] {
        let lost = UsageError::Without("--redis-cluster-name", needed);
        assert_eq!(told(options), Err(lost));
    }
    assert!(matches!(
        told("--redis-cluster 127.0.0.1:1 --redis-cluster-name n1:7"),
        Err(UsageError::Value {
            option: "--redis-cluster-name",
            ..
        })
    ));
}
