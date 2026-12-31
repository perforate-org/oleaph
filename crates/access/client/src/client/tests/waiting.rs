//! How long a client waits for the answer to a call.

use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{Access, Command, Deadline, TxnId, Version};

use crate::remote::{Call, Query, Request};
use crate::shards::limits::{ASK_TIMEOUT, CALL_TIMEOUT, RUN_TIMEOUT, once, whole};

/// A call that only reads may run for long, so it is waited for longer than
/// one that writes, or that reads a few keys.
#[test]
fn a_call_that_only_reads_is_waited_for_until_it_may_have_burned_its_fuel() {
    let call = |access| crate::fixture::call("get", &["a"]).with_access(access);
    let limits = |asked: Call| {
        let whole = whole(&asked);
        (whole, once(&Request::Shard(ShardId::FIRST, asked)))
    };
    let through = |access| limits(Call::Propose(Command::Call(call(access))));
    let query = Query::new(Version::ZERO, Deadline::ZERO, call(Access::Read)).unwrap();
    assert_eq!(
        limits(Call::Query(Box::new(query))),
        (RUN_TIMEOUT, RUN_TIMEOUT)
    );
    assert_eq!(through(Access::Read), (RUN_TIMEOUT, RUN_TIMEOUT));
    assert_eq!(through(Access::Write), (CALL_TIMEOUT, ASK_TIMEOUT));
    assert_eq!(limits(Call::Begin), (CALL_TIMEOUT, ASK_TIMEOUT));
    assert_eq!(once(&Request::Map), ASK_TIMEOUT);
}

/// A transaction of many writes takes seconds to apply, wherever it commits.
#[test]
fn a_transaction_of_many_writes_is_waited_for_longer_than_a_small_one() {
    use oleaph_storage::{Draft, Prepare, Primary, Whole};
    let limits = |writes: u32| {
        let mut draft = Draft::new(Version::ZERO);
        for write in 0..writes {
            draft.put(write.to_le_bytes(), "");
        }
        let part = draft.into_part(SpaceId::DEFAULT);
        let (id, deadline) = (TxnId::new(1), Deadline::from_millis(9));
        let primary = || Primary::new(SpaceId::DEFAULT, "a");
        let prepare = Prepare::alone(id, primary(), deadline, part.clone()).unwrap();
        let alone = Whole::new(id, primary(), deadline, part);
        let alone = alone.unwrap().unwrap();
        [Command::Prepare(prepare), Command::Whole(alone)].map(|command| {
            let asked = Call::Propose(command);
            let whole = whole(&asked);
            (whole, once(&Request::Shard(ShardId::FIRST, asked)))
        })
    };
    let (moments, long) = ((CALL_TIMEOUT, ASK_TIMEOUT), (RUN_TIMEOUT, RUN_TIMEOUT));
    assert_eq!(limits((1 << 16) - 1), [moments, moments]);
    assert_eq!(limits(1 << 16), [long, long]);
}
