use std::collections::BTreeSet;

use super::{Membered, combined, reply_gathered};
use crate::command::{Combine, Gathered};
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
    let kinds = |set: Option<Vec<u8>>| vec![None, None, None, set];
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
