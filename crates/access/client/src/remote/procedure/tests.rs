use oleaph_codec::Reader;
use oleaph_shard::ShardId;
use oleaph_storage::{Access, Card, Kind, Need, Parameter};

use super::super::{Call, Reply, Request};
use super::{MOST_PROCEDURES, Procedure, read_procedures};
use crate::{Asking, Chosen, Routed};

fn parameter(name: &str, kind: Kind, need: Need) -> Parameter {
    Parameter::new(name.to_owned(), format!("the {name}"), kind, need)
}

/// The game app's `left`, which takes a player and, if given, a round
/// and more.
fn left() -> Procedure {
    let card = Card::new(
        "left".to_owned(),
        "Stamina left".to_owned(),
        Access::Read,
        vec![b"s/".to_vec(), b"r/".to_vec()],
    )
    .taking(vec![
        parameter("player", Kind::Text, Need::Required),
        parameter("round", Kind::Integer, Need::Optional),
        parameter("live", Kind::Boolean, Need::Optional),
        parameter("raw", Kind::Bytes, Need::Required),
    ])
    .answering(vec!["stamina".to_owned()]);
    Procedure::new("game".parse().unwrap(), card)
}

#[test]
fn procedures_read_back() {
    let bare = Procedure::new(
        "notes".parse().unwrap(),
        Card::new(String::new(), String::new(), Access::Read, Vec::new()),
    );
    for procedures in [Vec::new(), vec![left(), bare]] {
        let reply = Reply::Procedures(procedures);
        assert_eq!(Reply::decode(&reply.encode().unwrap()).unwrap(), reply);
    }
    let asked = Request::Shard(ShardId::FIRST, Call::Procedures);
    assert_eq!(Request::decode(&asked.encode().unwrap()).unwrap(), asked);
}

#[test]
fn a_card_that_writes_reads_back_as_one_that_reads() {
    // Only procedures that read are listed, so the wire says no access.
    let card = Card::new(
        "w".to_owned(),
        "Writes".to_owned(),
        Access::Write,
        Vec::new(),
    );
    let reply = Reply::Procedures(vec![Procedure::new("game".parse().unwrap(), card)]);
    let Reply::Procedures(read) = Reply::decode(&reply.encode().unwrap()).unwrap() else {
        panic!("procedures");
    };
    assert_eq!(read.first().map(|p| p.card().access()), Some(Access::Read));
}

/// What [`super::put_procedures`] wrote of `procedures`, after its tag.
fn written(procedures: &[Procedure]) -> Vec<u8> {
    let mut out = Vec::new();
    super::put_procedures(&mut out, procedures).unwrap();
    out.split_off(1)
}

#[test]
fn what_no_list_writes_does_not_read() {
    let mut over = (MOST_PROCEDURES + 1).to_le_bytes().to_vec();
    for _ in 0..=MOST_PROCEDURES {
        // The app `a`'s procedure of no name, saying and taking nothing.
        over.extend_from_slice(&1u32.to_le_bytes());
        over.push(b'a');
        over.extend_from_slice(&[0; 20]);
    }
    assert!(
        read_procedures(&mut Reader::new(&over)).is_err(),
        "too many"
    );
    let mut one = written(&[left()]);
    let last = one.len() - 1;
    // The tags of the last parameter's kind and need, before the results'
    // count and the one result.
    let need = last - 4 - 4 - b"stamina".len();
    let kind = need - 1;
    for (at, tag) in [(kind, 4), (need, 2)] {
        let mut bad = one.clone();
        bad[at] = tag;
        assert!(
            read_procedures(&mut Reader::new(&bad)).is_err(),
            "{at} {tag}"
        );
    }
    one[need] = 1;
    let read = read_procedures(&mut Reader::new(&one)).unwrap();
    let needs: Vec<Need> = read[0]
        .card()
        .parameters()
        .iter()
        .map(Parameter::need)
        .collect();
    assert_eq!(needs.last(), Some(&Need::Optional));
    let mut many = Vec::new();
    many.extend_from_slice(&1u32.to_le_bytes());
    many.extend_from_slice(&4u32.to_le_bytes());
    many.extend_from_slice(b"game");
    many.extend_from_slice(&[0; 12]);
    many.extend_from_slice(&(MOST_PROCEDURES + 1).to_le_bytes());
    for _ in 0..=MOST_PROCEDURES {
        // A parameter of no name nor description, text and required.
        many.extend_from_slice(&[0; 10]);
    }
    many.extend_from_slice(&0u32.to_le_bytes());
    assert!(
        read_procedures(&mut Reader::new(&many)).is_err(),
        "too many parameters"
    );
}

#[test]
fn arguments_are_given_in_turn() {
    let call = |args: &[&[u8]]| {
        Routed::Call(Chosen::new(
            "game".parse().unwrap(),
            "left".to_owned(),
            vec![b"s/".to_vec(), b"r/".to_vec()],
            args.iter().map(|arg| arg.to_vec()).collect(),
        ))
    };
    let asking = |missing: &[&str]| {
        Routed::NeedsInput(Asking::new(
            "game".parse().unwrap(),
            "left".to_owned(),
            missing.iter().map(|name| (*name).to_owned()).collect(),
        ))
    };
    let all = |parameter: &Parameter| Some(parameter.name().as_bytes().to_vec());
    assert_eq!(
        left().given(all),
        call(&[b"player", b"round", b"live", b"raw"])
    );
    // A gap before a required one: it cannot be given.
    let gap = |parameter: &Parameter| {
        (parameter.name() != "live").then(|| parameter.name().as_bytes().to_vec())
    };
    assert_eq!(left().given(gap), asking(&["raw"]));
    assert_eq!(left().given(|_| None), asking(&["player", "raw"]));
    let optional = Procedure::new(
        "game".parse().unwrap(),
        Card::new(
            "left".to_owned(),
            String::new(),
            Access::Read,
            vec![b"s/".to_vec(), b"r/".to_vec()],
        )
        .taking(vec![
            parameter("a", Kind::Text, Need::Optional),
            parameter("b", Kind::Text, Need::Optional),
        ]),
    );
    let second = |parameter: &Parameter| (parameter.name() == "b").then(|| b"b".to_vec());
    assert_eq!(optional.given(second), call(&[]), "nothing after a gap");
}

#[test]
fn a_list_as_long_as_may_be_reads_back() {
    let most = usize::try_from(MOST_PROCEDURES).unwrap();
    let parameters = vec![parameter("p", Kind::Text, Need::Optional); most];
    let wide = Procedure::new(
        "game".parse().unwrap(),
        Card::new("w".to_owned(), String::new(), Access::Read, Vec::new()).taking(parameters),
    );
    let read = read_procedures(&mut Reader::new(&written(std::slice::from_ref(&wide)))).unwrap();
    assert_eq!(
        read,
        std::slice::from_ref(&wide),
        "as many parameters as may be"
    );
    let all = vec![wide; most];
    let listed = read_procedures(&mut Reader::new(&written(&all))).unwrap();
    assert_eq!(listed.len(), most, "as many procedures as may be");
}
