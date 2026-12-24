use crate::command::{Combine, Command, Gathered, Many, Sample, Unsorted};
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
    assert_eq!(
        read("SINTERCARD 1 a LIMIT -1"),
        Err(Refusal::Negative("LIMIT"))
    );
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
    assert_eq!(read("SSCAN s 0 COUNT 1"), read("SSCAN s 0"), "the least");
    assert_eq!(read("SSCAN s 7"), Err(Refusal::Cursor), "never handed out");
    assert_eq!(read("SSCAN s 0 COUNT 0"), Err(Refusal::Syntax));
    assert_eq!(read("SSCAN s 0 TYPE set"), Err(Refusal::Syntax));
    assert_eq!(read("SSCAN s 0 MATCH"), Err(Refusal::Syntax));
}

#[test]
fn spop_takes_one_or_a_count() {
    let pop = |count, take| {
        Ok(Command::Unsorted(Unsorted::Pop {
            key: bytes("s"),
            count,
            take,
        }))
    };
    assert_eq!(read("SPOP s"), pop(Many::One, 1));
    assert_eq!(read("SPOP s 3"), pop(Many::Many, 3));
    assert_eq!(read("SPOP s 0"), pop(Many::Many, 0));
    assert_eq!(read("SPOP s -1"), Err(Refusal::Positive));
    assert_eq!(read("SPOP s x"), Err(Refusal::NotInteger));
    assert_eq!(read("SPOP s 1 2"), Err(Refusal::Syntax));
    assert_eq!(read("SPOP"), Err(Refusal::Arity("spop")));
}

#[test]
fn srandmember_draws_one_distinct_or_repeated() {
    let sample = |sample| Ok(reading(&["s"], Combine::Union, Gathered::Sample(sample)));
    assert_eq!(read("SRANDMEMBER s"), sample(Sample::One));
    assert_eq!(read("SRANDMEMBER s 4"), sample(Sample::Distinct(4)));
    assert_eq!(read("SRANDMEMBER s 0"), sample(Sample::Distinct(0)));
    assert_eq!(read("SRANDMEMBER s -4"), sample(Sample::Repeated(4)));
    assert_eq!(
        read(&format!("SRANDMEMBER s -{}", super::MOST_SAMPLES)),
        sample(Sample::Repeated(super::MOST_SAMPLES))
    );
    assert_eq!(
        read(&format!("SRANDMEMBER s -{}", super::MOST_SAMPLES + 1)),
        Err(Refusal::NotInteger)
    );
    assert_eq!(read("SRANDMEMBER s 1 2"), Err(Refusal::Syntax));
    assert_eq!(read("SRANDMEMBER"), Err(Refusal::Arity("srandmember")));
}

#[test]
fn stores_and_moves_name_their_keys() {
    assert_eq!(
        read("SINTERSTORE d a b"),
        Ok(Command::Unsorted(Unsorted::Store {
            destination: bytes("d"),
            keys: all(&["a", "b"]),
            combine: Combine::Inter,
        }))
    );
    assert_eq!(
        read("sunionstore d a"),
        Ok(Command::Unsorted(Unsorted::Store {
            destination: bytes("d"),
            keys: all(&["a"]),
            combine: Combine::Union,
        }))
    );
    assert_eq!(
        read("SDIFFSTORE d a"),
        Ok(Command::Unsorted(Unsorted::Store {
            destination: bytes("d"),
            keys: all(&["a"]),
            combine: Combine::Diff,
        }))
    );
    assert_eq!(read("SDIFFSTORE d"), Err(Refusal::Arity("sdiffstore")));
    assert_eq!(
        read("SMOVE a b m"),
        Ok(Command::Unsorted(Unsorted::Move {
            source: bytes("a"),
            destination: bytes("b"),
            member: bytes("m"),
        }))
    );
    assert_eq!(read("SMOVE a b"), Err(Refusal::Arity("smove")));
    assert_eq!(read("SMOVE a b m n"), Err(Refusal::Arity("smove")));
}
