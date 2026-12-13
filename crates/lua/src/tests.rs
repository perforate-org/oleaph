use std::sync::Arc;

use oleaph_resp::{Protocol, Refusal, Reply};
use oleaph_storage::{Abort, Call, Command, KvState, Outcome, Version, interpret_with};

use oleaph_storage::Digest;

use super::{Limits, Lua51};

/// Every test of this process runs scripts with the same interpreter, of
/// a small instruction budget so that a loop that never ends ends soon.
fn interpreting() {
    let _given = interpret_with(Arc::new(Lua51::new(Limits::new(1_000_000, 16 << 20))));
}

fn call(body: &str, keys: &[&str], args: &[&str]) -> Call {
    let words = |words: &[&str]| words.iter().map(|word| word.as_bytes().to_vec()).collect();
    Call::new(Digest::of(body.as_bytes()), words(keys), words(args))
        .with_body(body.as_bytes().to_vec())
}

fn apply(state: &mut KvState, version: u64, call: Call) -> Outcome {
    interpreting();
    state
        .apply(Version::new(version), Command::Call(call))
        .unwrap_or_else(|never| match never {})
}

fn replied(at: u64, reply: &Reply) -> Outcome {
    let mut out = Vec::new();
    reply.encode(Protocol::Resp3, &mut out);
    Outcome::Called {
        at: Version::new(at),
        reply: out,
    }
}

fn bulk(text: &str) -> Reply {
    Reply::Bulk(text.as_bytes().to_vec())
}

fn error(text: &str) -> Reply {
    Reply::Refused(Refusal::Scripted(text.to_owned()))
}

/// The reply of `body` run on a new state with `keys` and `args`.
fn run(body: &str, keys: &[&str], args: &[&str]) -> Outcome {
    apply(&mut KvState::default(), 1, call(body, keys, args))
}

#[test]
fn a_script_runs_commands_on_its_keys_and_sees_its_own_writes() {
    let body = "redis.call('SET', KEYS[1], ARGV[1])
        redis.call('INCRBY', KEYS[1], 5)
        return redis.call('GET', KEYS[1])";
    assert_eq!(run(body, &["k"], &["10"]), replied(1, &bulk("15")));
}

#[test]
fn what_a_script_wrote_stays_for_the_next() {
    let mut state = KvState::default();
    let first = call(
        "return redis.call('HSET', KEYS[1], 'f', ARGV[1])",
        &["h"],
        &["v"],
    );
    assert_eq!(apply(&mut state, 1, first), replied(1, &Reply::Integer(1)));
    let second = call("return redis.call('HGETALL', KEYS[1])", &["h"], &[]);
    assert_eq!(
        apply(&mut state, 2, second),
        replied(2, &Reply::Array(vec![bulk("f"), bulk("v")])),
        "a map crosses as its keys and values in turn"
    );
}

#[test]
fn values_cross_as_redis_converts_them() {
    let body = "return {1, 2.9, 'x', true, false, {ok='fine'}, redis.call('GET', KEYS[1])}";
    assert_eq!(
        run(body, &["missing"], &[]),
        replied(
            1,
            &Reply::Array(vec![
                Reply::Integer(1),
                Reply::Integer(2),
                bulk("x"),
                Reply::Integer(1),
                Reply::Nil,
                Reply::Status("fine".into()),
                Reply::Nil,
            ])
        ),
        "false and a missing key's GET are nil"
    );
    assert_eq!(
        run("return {ok='fine'}", &[], &[]),
        replied(1, &Reply::Status("fine".into()))
    );
}

#[test]
fn an_error_reply_keeps_the_writes_and_a_failure_drops_them() {
    let mut state = KvState::default();
    let replying = call(
        "redis.call('SET', KEYS[1], '1') return redis.error_reply('MINE went wrong')",
        &["k"],
        &[],
    );
    assert_eq!(
        apply(&mut state, 1, replying),
        replied(1, &error("MINE went wrong"))
    );
    let failing = call("redis.call('SET', KEYS[1], '2') error('boom')", &["k"], &[]);
    let Outcome::Called { reply, .. } = apply(&mut state, 2, failing) else {
        panic!("a failure replies");
    };
    assert!(reply.starts_with(b"-ERR") && reply.windows(4).any(|w| w == b"boom"));
    let reading = call("return redis.call('GET', KEYS[1])", &["k"], &[]);
    assert_eq!(
        apply(&mut state, 3, reading),
        replied(3, &bulk("1")),
        "the failed SET"
    );
}

#[test]
fn a_refused_command_raises_unless_called_in_protection() {
    let body = "redis.call('SET', KEYS[1], 'x')
        local caught = redis.pcall('INCR', KEYS[1])
        return caught['err']";
    assert_eq!(
        run(body, &["k"], &[]),
        replied(1, &bulk("ERR value is not an integer or out of range"))
    );
    let Outcome::Called { reply, .. } =
        run("return redis.call('INCR', KEYS[1], 'extra')", &["k"], &[])
    else {
        panic!("a refusal replies");
    };
    assert!(
        reply.starts_with(b"-ERR"),
        "{}",
        String::from_utf8_lossy(&reply)
    );
}

#[test]
fn a_script_touches_only_the_keys_it_declares() {
    assert_eq!(
        run("return redis.pcall('GET', 'other')", &["k"], &[]),
        Outcome::Aborted(Abort::Undeclared(oleaph_storage::group::key(
            b"other", b"s"
        ))),
    );
}

#[test]
fn a_script_reads_no_clock_file_or_process() {
    for body in [
        "return os.time()",
        "return io.read()",
        "return debug.traceback()",
        "return loadstring('return 1')()",
        "print('x')",
    ] {
        let Outcome::Called { reply, .. } = run(body, &[], &[]) else {
            panic!("{body} replies");
        };
        assert!(
            reply.starts_with(b"-"),
            "{body}: {}",
            String::from_utf8_lossy(&reply)
        );
    }
}

#[test]
fn draws_are_the_same_for_the_same_call_at_the_same_moment() {
    let body = "math.randomseed(42) return {math.random(1000000), math.random(5, 7), math.floor(math.random() * 1000)}";
    let first = run(body, &[], &["a"]);
    assert_eq!(first, run(body, &[], &["a"]), "every replica draws alike");
    assert_ne!(
        first,
        run(body, &[], &["b"]),
        "another call draws otherwise"
    );
}

#[test]
fn a_script_stops_at_its_instruction_limit() {
    let Outcome::Called { reply, .. } = run("while true do end", &[], &[]) else {
        panic!("a script that never ends fails");
    };
    assert!(
        reply.starts_with(b"-ERR script ran past its instruction limit"),
        "{}",
        String::from_utf8_lossy(&reply)
    );
}

#[test]
fn scripts_are_named_as_redis_names_them() {
    assert_eq!(
        Digest::of(b"").hex(),
        "da39a3ee5e6b4b0d3255bfef95601890afd80709"
    );
    assert_eq!(
        run("return redis.sha1hex('')", &[], &[]),
        replied(1, &bulk("da39a3ee5e6b4b0d3255bfef95601890afd80709"))
    );
}
