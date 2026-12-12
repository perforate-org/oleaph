use crate::command::{Combine, Command, Gathered, Many, Unsorted};
use crate::frame::Request;
use crate::pattern::Pattern;
use crate::refusal::Refusal;

fn read(line: &str) -> Result<Command, Refusal> {
    let words = line
        .split(' ')
        .map(|word| word.as_bytes().to_vec())
        .collect();
    crate::read(Request::new(words))
}

fn bytes(text: &str) -> Vec<u8> {
    text.as_bytes().to_vec()
}

fn all(texts: &[&str]) -> Vec<Vec<u8>> {
    texts.iter().map(|text| bytes(text)).collect()
}

fn reading(keys: &[&str], combine: Combine, gathered: Gathered) -> Command {
    Command::Unsorted(Unsorted::Read {
        keys: all(keys),
        combine,
        gathered,
    })
}

#[test]
fn set_writes_name_their_members() {
    assert_eq!(
        read("SADD s a b"),
        Ok(Command::Unsorted(Unsorted::Add {
            key: bytes("s"),
            members: all(&["a", "b"]),
        }))
    );
    assert_eq!(read("SADD s"), Err(Refusal::Arity("sadd")));
    assert_eq!(
        read("srem s a"),
        Ok(Command::Unsorted(Unsorted::Rem {
            key: bytes("s"),
            members: all(&["a"]),
        }))
    );
    assert_eq!(read("SREM s"), Err(Refusal::Arity("srem")));
}

#[test]
fn set_reads_name_their_members() {
    assert_eq!(
        read("SISMEMBER s a"),
        Ok(Command::Unsorted(Unsorted::Has {
            key: bytes("s"),
            members: all(&["a"]),
            many: Many::One,
        }))
    );
    assert_eq!(read("SISMEMBER s a b"), Err(Refusal::Arity("sismember")));
    assert_eq!(
        read("SMISMEMBER s a b"),
        Ok(Command::Unsorted(Unsorted::Has {
            key: bytes("s"),
            members: all(&["a", "b"]),
            many: Many::Many,
        }))
    );
    assert_eq!(read("SMISMEMBER s"), Err(Refusal::Arity("smismember")));
    assert_eq!(
        read("SCARD s"),
        Ok(Command::Unsorted(Unsorted::Card(bytes("s"))))
    );
    assert_eq!(
        read("SMEMBERS s"),
        Ok(reading(&["s"], Combine::Union, Gathered::Members))
    );
    assert_eq!(read("SMEMBERS s t"), Err(Refusal::Arity("smembers")));
}

#[test]
fn sets_combine_as_their_command_says() {
    assert_eq!(
        read("SINTER a b"),
        Ok(reading(&["a", "b"], Combine::Inter, Gathered::Members))
    );
    assert_eq!(
        read("SUNION a"),
        Ok(reading(&["a"], Combine::Union, Gathered::Members))
    );
    assert_eq!(
        read("SDIFF a b c"),
        Ok(reading(&["a", "b", "c"], Combine::Diff, Gathered::Members))
    );
    assert_eq!(read("SDIFF"), Err(Refusal::Arity("sdiff")));
    assert_eq!(
        read("SINTERCARD 2 a b LIMIT 5"),
        Ok(reading(
            &["a", "b"],
            Combine::Inter,
            Gathered::Count(Some(5))
        ))
    );
    assert_eq!(
        read("SINTERCARD 1 a LIMIT 0"),
        Ok(reading(&["a"], Combine::Inter, Gathered::Count(None))),
        "0 counts every member"
    );
    assert_eq!(
        read("SINTERCARD 1 a"),
        Ok(reading(&["a"], Combine::Inter, Gathered::Count(None)))
    );
    assert_eq!(read("SINTERCARD 0 a"), Err(Refusal::NumKeys));
    assert_eq!(read("SINTERCARD 3 a b"), Err(Refusal::NumKeys));
    assert_eq!(read("SINTERCARD x a"), Err(Refusal::NotInteger));
    assert_eq!(read("SINTERCARD 1 a LIMIT -1"), Err(Refusal::Limit));
    assert_eq!(read("SINTERCARD 1 a CAP 1"), Err(Refusal::Syntax));
    assert_eq!(
        read("SINTERCARD 1 a LIMIT"),
        Err(Refusal::Arity("sintercard"))
    );
    assert_eq!(
        read("SINTERCARD 1 a LIMIT 1 b"),
        Err(Refusal::Arity("sintercard"))
    );
}

#[test]
fn sscan_reads_the_set_whole() {
    assert_eq!(
        read("SSCAN s 0 MATCH a* COUNT 10"),
        Ok(reading(
            &["s"],
            Combine::Union,
            Gathered::Page(Some(Pattern::new(b"a*")))
        ))
    );
    assert_eq!(
        read("SSCAN s 0"),
        Ok(reading(&["s"], Combine::Union, Gathered::Page(None)))
    );
    assert_eq!(read("SSCAN s 7"), Err(Refusal::Cursor), "never handed out");
    assert_eq!(read("SSCAN s 0 COUNT 0"), Err(Refusal::Syntax));
    assert_eq!(read("SSCAN s 0 TYPE set"), Err(Refusal::Syntax));
    assert_eq!(read("SSCAN s 0 MATCH"), Err(Refusal::Syntax));
}
