use oleaph_storage::Answer as Said;

use super::Listed;
use crate::command::Many;
use crate::refusal::Refusal;
use crate::reply::Reply;

fn bulk(text: &str) -> Reply {
    Reply::Bulk(text.as_bytes().to_vec())
}

#[test]
fn edits_reply_as_redis_does() {
    let integer = |number| [Said::Integer(number)];
    assert_eq!(
        Listed::Integer.reply_ran(&integer(3)),
        Ok(Reply::Integer(3))
    );
    assert_eq!(Listed::Overwritten.reply_ran(&integer(1)), Ok(Reply::OK));
    assert_eq!(
        Listed::Overwritten.reply_ran(&integer(0)),
        Err(Refusal::IndexRange)
    );
    assert_eq!(
        Listed::Overwritten.reply_ran(&integer(-1)),
        Err(Refusal::NoSuchKey)
    );
    assert_eq!(Listed::Trimmed.reply_ran(&integer(2)), Ok(Reply::OK));
    assert_eq!(
        Listed::Moved.reply_ran(&[Said::Value(Some(b"v".to_vec()))]),
        Ok(bulk("v"))
    );
    assert_eq!(
        Listed::Moved.reply_ran(&[Said::Value(None)]),
        Ok(Reply::Nil)
    );
    assert!(Listed::Integer.reply_ran(&[Said::Value(None)]).is_err());
    assert!(Listed::Length.reply_ran(&integer(1)).is_err());
}

#[test]
fn pops_reply_one_many_or_nil() {
    let some = [Said::Values(vec![b"a".to_vec(), b"b".to_vec()])];
    let none = [Said::Values(Vec::new())];
    assert_eq!(Listed::Popped(Many::One, 1).reply_ran(&some), Ok(bulk("a")));
    assert_eq!(
        Listed::Popped(Many::One, 1).reply_ran(&none),
        Ok(Reply::Nil)
    );
    assert_eq!(
        Listed::Popped(Many::Many, 2).reply_ran(&some),
        Ok(Reply::Array(vec![bulk("a"), bulk("b")]))
    );
    assert_eq!(
        Listed::Popped(Many::Many, 2).reply_ran(&none),
        Ok(Reply::NilArray)
    );
    assert_eq!(
        Listed::Popped(Many::Many, 0).reply_ran(&none),
        Ok(Reply::Array(Vec::new()))
    );
}

#[test]
fn a_length_is_read_from_the_head_of_a_list_alone() {
    let kinds = |at: usize| {
        let mut kinds = vec![None; crate::part::KINDS];
        if let Some(kind) = kinds.get_mut(at) {
            *kind = Some(b"3".to_vec());
        }
        kinds
    };
    assert_eq!(Listed::length(&kinds(4)), Ok(Reply::Integer(3)));
    assert_eq!(Listed::length(&kinds(9)), Ok(Reply::Integer(0)));
    assert_eq!(Listed::length(&kinds(1)), Err(Refusal::WrongType));
}
