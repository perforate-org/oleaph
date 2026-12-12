use std::collections::BTreeSet;

use oleaph_storage::{Answer as Said, Draw};

use super::{Membered, combined, reply_gathered, reply_popped, sampled, seed};
use crate::command::{Combine, Gathered, Many, Sample};
use crate::pattern::Pattern;
use crate::refusal::Refusal;
use crate::reply::Reply;

fn set(members: &[&str]) -> BTreeSet<Vec<u8>> {
    members
        .iter()
        .map(|member| member.as_bytes().to_vec())
        .collect()
}

#[test]
fn sets_combine_as_redis_combines_them() {
    let sets = || {
        vec![
            set(&["a", "b", "c"]),
            set(&["b", "c", "d"]),
            set(&["c", "e"]),
        ]
    };
    assert_eq!(combined(Combine::Inter, sets()), set(&["c"]));
    assert_eq!(
        combined(Combine::Union, sets()),
        set(&["a", "b", "c", "d", "e"])
    );
    assert_eq!(combined(Combine::Diff, sets()), set(&["a"]));
    assert_eq!(combined(Combine::Inter, Vec::new()), set(&[]));
    assert_eq!(
        combined(Combine::Inter, vec![set(&["a"]), set(&[])]),
        set(&[]),
        "a set a name does not hold is empty"
    );
}

#[test]
fn a_read_of_sets_replies_as_its_command_asks() {
    let bulk = |text: &str| Reply::Bulk(text.as_bytes().to_vec());
    let members = || set(&["ann", "bob", "amy"]);
    assert_eq!(
        reply_gathered(members(), Gathered::Members),
        Reply::Array(vec![bulk("amy"), bulk("ann"), bulk("bob")])
    );
    assert_eq!(
        reply_gathered(members(), Gathered::Count(None)),
        Reply::Integer(3)
    );
    assert_eq!(
        reply_gathered(members(), Gathered::Count(Some(2))),
        Reply::Integer(2)
    );
    assert_eq!(
        reply_gathered(members(), Gathered::Count(Some(5))),
        Reply::Integer(3)
    );
    assert_eq!(
        reply_gathered(members(), Gathered::Page(Some(Pattern::new(b"a*")))),
        Reply::Array(vec![
            Reply::text("0"),
            Reply::Array(vec![bulk("amy"), bulk("ann")])
        ])
    );
    assert_eq!(
        reply_gathered(members(), Gathered::Page(None)),
        Reply::Array(vec![
            Reply::text("0"),
            Reply::Array(vec![bulk("amy"), bulk("ann"), bulk("bob")])
        ])
    );
}

#[test]
fn a_member_counts_only_while_its_set_is_there() {
    let head = Some(b"2".to_vec());
    let member = Some(Vec::new());
    let kinds = |set: Option<Vec<u8>>| vec![None, None, None, set, None];
    let read = |set: Option<Vec<u8>>, members: &[Option<Vec<u8>>]| {
        let mut values = kinds(set);
        values.extend_from_slice(members);
        values
    };
    assert_eq!(
        Membered::Is.reply(read(head.clone(), std::slice::from_ref(&member))),
        Ok(Reply::Integer(1))
    );
    assert_eq!(
        Membered::Is.reply(read(head.clone(), &[None])),
        Ok(Reply::Integer(0))
    );
    assert_eq!(
        Membered::Is.reply(read(None, std::slice::from_ref(&member))),
        Ok(Reply::Integer(0)),
        "left behind by a set that is gone"
    );
    assert_eq!(
        Membered::Are.reply(read(head.clone(), &[member, None])),
        Ok(Reply::Array(vec![Reply::Integer(1), Reply::Integer(0)]))
    );
    assert_eq!(
        Membered::Count.reply(read(head, &[])),
        Ok(Reply::Integer(2))
    );
    assert_eq!(Membered::Count.reply(kinds(None)), Ok(Reply::Integer(0)));
    let string = vec![Some(b"v".to_vec()), None, None, None];
    assert_eq!(Membered::Count.reply(string), Err(Refusal::WrongType));
}

fn members(names: &[&str]) -> Vec<Vec<u8>> {
    names.iter().map(|name| name.as_bytes().to_vec()).collect()
}

fn bulk(name: &str) -> Reply {
    Reply::Bulk(name.as_bytes().to_vec())
}

#[test]
fn a_sample_draws_as_its_count_says() {
    let abc = members(&["a", "b", "c"]);
    let at = |place: u64| Reply::Bulk(abc[usize::try_from(place).unwrap()].clone());
    let draw = Draw::new(11);
    let mut again = draw;
    assert_eq!(sampled(&abc, Sample::One, draw), at(again.upto(2)), "one");
    assert_eq!(sampled(&[], Sample::One, draw), Reply::Nil);
    let distinct = draw.places(3, 2).into_iter().map(at).collect();
    assert_eq!(
        sampled(&abc, Sample::Distinct(2), draw),
        Reply::Array(distinct)
    );
    assert_eq!(
        sampled(&abc, Sample::Distinct(9), draw),
        Reply::Array(vec![bulk("a"), bulk("b"), bulk("c")])
    );
    let mut repeated = draw;
    let drawn = (0..5).map(|_| at(repeated.upto(2))).collect();
    assert_eq!(
        sampled(&abc, Sample::Repeated(5), draw),
        Reply::Array(drawn)
    );
    assert_eq!(
        sampled(&members(&["a"]), Sample::Repeated(2), draw),
        Reply::Array(vec![bulk("a"), bulk("a")])
    );
    assert_eq!(
        sampled(&[], Sample::Repeated(2), draw),
        Reply::Array(Vec::new())
    );
}

#[test]
fn a_pop_replies_what_its_pick_took() {
    let took = [Said::Values(members(&["a", "b"])), Said::Integer(0)];
    assert_eq!(reply_popped(Many::One, &took), Ok(bulk("a")));
    assert_eq!(
        reply_popped(Many::Many, &took),
        Ok(Reply::Array(vec![bulk("a"), bulk("b")]))
    );
    let none = [Said::Values(Vec::new())];
    assert_eq!(reply_popped(Many::One, &none), Ok(Reply::Nil));
    assert_eq!(
        reply_popped(Many::Many, &none),
        Ok(Reply::Array(Vec::new()))
    );
    assert!(reply_popped(Many::One, &[Said::Integer(1)]).is_err());
    assert!(reply_popped(Many::One, &[]).is_err());
}

#[test]
fn seeds_differ_from_draw_to_draw() {
    let seeds: BTreeSet<u64> = (0..8).map(|_| seed()).collect();
    assert!(seeds.len() > 1, "{seeds:?}");
}
