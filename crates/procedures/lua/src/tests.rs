use std::sync::Arc;

use oleaph_resp::{Protocol, Refusal, Reply};
use oleaph_storage::{
    Abort, Call, Command, Deadline, Interpreted, KvState, Language, Outcome, Stamp, Version,
    interpret_with,
};

use oleaph_storage::Digest;

use super::{Ground, KEPT, Limits, Lua51};

/// Every test of this process runs scripts with the same interpreter, of
/// a small instruction budget so that a loop that never ends ends soon.
fn interpreting() {
    let _given = interpret_with(Language::Lua, Arc::new(Lua51::new(Limits::new(16 << 20))));
}

fn call(body: &str, keys: &[&str], args: &[&str]) -> Call {
    let words = |words: &[&str]| words.iter().map(|word| word.as_bytes().to_vec()).collect();
    Call::new(Digest::of(body.as_bytes()), words(keys), words(args))
        .with_body(body.as_bytes().to_vec())
}

/// `outcome` but for the fuel it burned, which is the interpreter's own to test.
fn unmetered(mut outcome: Outcome) -> Outcome {
    if let Outcome::Called { burned, .. } = &mut outcome {
        *burned = 0;
    }
    outcome
}

fn apply(state: &mut KvState, version: u64, call: Call) -> Outcome {
    interpreting();
    let outcome = state.apply(Version::new(version), Command::Call(call));
    unmetered(outcome.unwrap_or_else(|never| match never {}))
}

fn replied(at: u64, reply: &Reply) -> Outcome {
    let mut out = Vec::new();
    reply.encode(Protocol::Resp3, &mut out);
    Outcome::Called {
        at: Stamp::new(Version::new(at), Deadline::ZERO),
        reply: Interpreted::Replied(out),
        burned: 0,
    }
}

/// What a script that failed, and so wrote nothing, came to.
fn failed(at: u64, reply: &Reply) -> Outcome {
    let mut out = Vec::new();
    reply.encode(Protocol::Resp3, &mut out);
    Outcome::Called {
        at: Stamp::new(Version::new(at), Deadline::ZERO),
        reply: Interpreted::Failed(out),
        burned: 0,
    }
}

/// `outcome`, of a call the shard answered with its clock at `moment`.
fn at_moment(moment: u64, outcome: Outcome) -> Outcome {
    let Outcome::Called { at, reply, .. } = outcome else {
        panic!("{outcome:?}");
    };
    Outcome::Called {
        at: Stamp::new(at.version(), Deadline::from_millis(moment)),
        reply,
        burned: 0,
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
    assert_eq!(
        apply(&mut state, 2, failing),
        failed(2, &error("ERR user_script:1: boom")),
        "named as Redis names it, without the traceback"
    );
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
    let Outcome::Called {
        reply: Interpreted::Replied(reply) | Interpreted::Failed(reply),
        ..
    } = run("return redis.call('INCR', KEYS[1], 'extra')", &["k"], &[])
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
        let Outcome::Called {
            reply: Interpreted::Replied(reply) | Interpreted::Failed(reply),
            ..
        } = run(body, &[], &[])
        else {
            panic!("{body} replies");
        };
        assert!(
            reply.starts_with(b"-"),
            "{body}: {}",
            String::from_utf8_lossy(&reply)
        );
    }
}

/// What a script replies, or its function, whose library is `body`, when
/// `version` runs it at one moment, on a state of its own.
fn drawn(version: u64, body: &str, function: Option<&str>) -> Interpreted {
    let made = function.map_or_else(
        || call(body, &[], &[]),
        |name| {
            let library = Digest::of(body.as_bytes());
            Call::function(library, name.into(), Vec::new(), Vec::new())
                .with_body(body.as_bytes().to_vec())
        },
    );
    let Outcome::Called { reply, .. } = apply(&mut KvState::default(), version, made) else {
        panic!("{body} replies");
    };
    reply
}

const LIBRARY: &str = "#!lua name=draws
    redis.register_function('draw', function() return math.random(1000000) end)";

#[test]
fn draws_are_the_same_on_every_replica_and_others_for_the_next_call() {
    let script = "return math.random(1000000)";
    for (body, function) in [(script, None), (LIBRARY, Some("draw"))] {
        let first = drawn(1, body, function);
        assert!(matches!(first, Interpreted::Replied(_)), "{first:?}");
        assert_eq!(first, drawn(1, body, function), "every replica draws alike");
        assert_ne!(first, drawn(2, body, function), "the same call again");
    }
}

#[test]
fn a_script_that_sets_the_seed_draws_what_it_does_on_redis() {
    let seeded = "math.randomseed(42) return {math.random(1000000), math.random(5, 7)}";
    let wanted = Reply::Array(vec![Reply::Integer(744_526), Reply::Integer(6)]);
    assert_eq!(run(seeded, &[], &[]), replied(1, &wanted));
    assert_eq!(drawn(1, seeded, None), drawn(2, seeded, None));
    for alike in ["7", "7.9", "'7'"] {
        let body = format!("math.randomseed({alike}) return math.random(1000000)");
        assert_eq!(
            run(&body, &[], &[]),
            replied(1, &Reply::Integer(266_445)),
            "{alike}"
        );
    }
}

#[test]
fn a_seed_that_a_script_sets_ends_with_it() {
    let mut state = KvState::default();
    let mut next = |version, body: &str| {
        let outcome = apply(&mut state, version, call(body, &[], &[]));
        let Outcome::Called { reply, .. } = outcome else {
            panic!("{outcome:?}");
        };
        reply
    };
    let draw = "return math.random(1000000)";
    let before = drawn(2, draw, None);
    let _seeded = next(1, "math.randomseed(42) return math.random(1000000)");
    assert_eq!(next(2, draw), before, "as with no seed set before");
}

#[test]
fn a_seed_is_a_number() {
    for wrong in ["", "'x'", "{}"] {
        let body = format!("math.randomseed({wrong}) return 1");
        let refused = drawn(1, &body, None);
        assert!(
            matches!(refused, Interpreted::Failed(_)),
            "{body}: {refused:?}"
        );
    }
}

#[test]
fn a_script_stops_at_its_instruction_limit() {
    assert_eq!(
        run("for i = 1, 20000 do end return 1", &[], &[]),
        replied(1, &Reply::Integer(1)),
        "within the limit"
    );
    let Outcome::Called {
        reply: Interpreted::Replied(reply) | Interpreted::Failed(reply),
        ..
    } = run("while true do end", &[], &[])
    else {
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

#[test]
fn numbers_reach_commands_as_redis_writes_them() {
    let body = "redis.call('SET', KEYS[1], ARGV[1] + 0) return redis.call('GET', KEYS[1])";
    for (given, written) in [
        ("3", "3"),
        ("1.5", "1.5"),
        ("-2", "-2"),
        ("0", "0"),
        ("1e7", "10000000"),
        ("1e8", "100000000"),
        ("-0", "0"),
        ("4611686018427387904", "4611686018427387904"),
        ("9223372036854775808", "9223372036854776000"),
        ("1e23", "1e+23"),
        ("1.234567890123e19", "12345678901230000000"),
        ("1.234567890123e20", "1.234567890123e+20"),
        ("0.5", "0.5"),
        ("0.0001234", "1.234e-4"),
        ("0.0012345", "0.0012345"),
        ("1e20", "1e+20"),
        ("-1.25e20", "-1.25e+20"),
        ("0.0001", "0.0001"),
        ("0.00000012", "1.2e-7"),
        ("123.456", "123.456"),
        ("1e-300", "1e-300"),
    ] {
        assert_eq!(
            run(body, &["k"], &[given]),
            replied(1, &bulk(written)),
            "{given}"
        );
    }
}

#[test]
fn no_script_leaves_anything_for_the_next() {
    let mut state = KvState::default();
    let meddle = "x = 1; string.x = 1; rawset(string, 'y', 1); math.floor = nil; \
                  KEYS.z = 1; return type(getmetatable('')) .. type(getfenv) .. type(setfenv)";
    assert_eq!(
        apply(&mut state, 1, call(meddle, &[], &[])),
        replied(1, &bulk("booleannilnil")),
        "the string metatable is hidden, environments out of reach"
    );
    let look = "return {type(x), type(string.x), type(string.y), type(math.floor), \
                type(KEYS.z), type(_G.x)}";
    let types = |names: &[&str]| Reply::Array(names.iter().copied().map(bulk).collect());
    assert_eq!(
        apply(&mut state, 2, call(look, &[], &[])),
        replied(2, &types(&["nil", "nil", "nil", "function", "nil", "nil"])),
    );
}

#[test]
fn a_thread_keeps_a_state_of_the_limits_it_last_ran_with() {
    let small = Ground::new(Limits::new(1 << 20)).unwrap();
    KEPT.with(|kept| *kept.borrow_mut() = Some(small));
    assert_eq!(run("return 1", &[], &[]), replied(1, &Reply::Integer(1)));
    let limits = KEPT.with(|kept| kept.borrow().as_ref().map(Ground::limits));
    assert_eq!(limits, Some(Limits::new(16 << 20)));
}

#[test]
fn a_refused_allocation_cannot_be_caught() {
    for body in [
        "return pcall(string.rep, 'x', 1e9)",
        "return xpcall(function() return string.rep('x', 1e9) end, function(e) return 'caught' end)",
        "local s = 'x' while true do s = s .. s end",
    ] {
        assert_eq!(
            run(body, &[], &[]),
            failed(1, &error("ERR script ran past its memory limit")),
            "{body}"
        );
    }
}

fn texts(texts: &[&str]) -> Reply {
    Reply::Array(texts.iter().copied().map(bulk).collect())
}

#[test]
fn cjson_writes_and_reads_json_as_redis_does() {
    let encoded = |value: &str| format!("cjson.encode({value})");
    let body = [
        "{1, 2, 3}",
        "{a = 1}",
        "{}",
        "'a/b\\n\\127\\1'",
        "0.1",
        "1/3",
        "1e20",
        "123456789012345",
        "-0.00001",
        "{[1] = 1, [3] = 2}",
        "{true, false, cjson.null}",
        "{[2.5] = 'x'}",
    ]
    .map(encoded)
    .join(", ");
    assert_eq!(
        run(&format!("return {{{body}}}"), &[], &[]),
        replied(
            1,
            &texts(&[
                "[1,2,3]",
                r#"{"a":1}"#,
                "{}",
                r#""a\/b\n\u007f\u0001""#,
                "0.1",
                "0.33333333333333",
                "1e+20",
                "1.2345678901234e+14",
                "-1e-05",
                "[1,null,2]",
                "[true,false,null]",
                r#"{"2.5":"x"}"#,
            ])
        )
    );
    for refused in [
        "{[1] = 1, [20] = 2}",
        "0/0",
        "{f = print or type}",
        "{[true] = 1}",
    ] {
        let Outcome::Called {
            reply: Interpreted::Replied(reply) | Interpreted::Failed(reply),
            ..
        } = run(&format!("return {}", encoded(refused)), &[], &[])
        else {
            panic!("replies");
        };
        assert!(reply.starts_with(b"-"), "{refused}");
    }
    let decoded = "local t = cjson.decode('{\"a\":[1,2.5,{\"b\":null}],\"s\":\"x\\/y\"}') \
                   return {type(t.a), tostring(t.a[2]), tostring(t.a[3].b == cjson.null), t.s}";
    assert_eq!(
        run(decoded, &[], &[]),
        replied(1, &texts(&["table", "2.5", "true", "x/y"]))
    );
    let Outcome::Called {
        reply: Interpreted::Replied(reply) | Interpreted::Failed(reply),
        ..
    } = run("return cjson.decode('[1,')", &[], &[])
    else {
        panic!("replies");
    };
    assert!(reply.starts_with(b"-"), "bad JSON fails");
}

#[test]
fn cmsgpack_packs_and_unpacks_as_redis_does() {
    let packed = |values: &str| {
        let Outcome::Called {
            reply: Interpreted::Replied(reply) | Interpreted::Failed(reply),
            ..
        } = run(&format!("return cmsgpack.pack({values})"), &[], &[])
        else {
            panic!("replies");
        };
        reply
    };
    let bulk_of = |bytes: &[u8]| {
        let mut out = Vec::new();
        Reply::Bulk(bytes.to_vec()).encode(Protocol::Resp3, &mut out);
        out
    };
    assert_eq!(
        packed("1, 'a', {1, 2}, {x = 1}, true, -1, -33, 300, 1.5, {}"),
        bulk_of(&[
            0x01, 0xa1, b'a', 0x92, 0x01, 0x02, 0x81, 0xa1, b'x', 0x01, 0xc3, 0xff, 0xd0, 0xdf,
            0xcd, 0x01, 0x2c, 0xca, 0x3f, 0xc0, 0x00, 0x00, 0x90
        ])
    );
    assert_eq!(
        packed("0.1"),
        bulk_of(&[0xcb, 0x3f, 0xb9, 0x99, 0x99, 0x99, 0x99, 0x99, 0x9a])
    );
    let round = "local a, b, c, d = cmsgpack.unpack(cmsgpack.pack(70000, 'x', {5, 6}, -2^40)) \
                 local next, one = cmsgpack.unpack_one(cmsgpack.pack(7, 8)) \
                 local past, two = cmsgpack.unpack_one(cmsgpack.pack(7, 8), next) \
                 return {a, b, c[2], tostring(d), next, one, past, two}";
    assert_eq!(
        run(round, &[], &[]),
        replied(
            1,
            &Reply::Array(vec![
                Reply::Integer(70_000),
                bulk("x"),
                Reply::Integer(6),
                bulk("-1099511627776"),
                Reply::Integer(1),
                Reply::Integer(7),
                Reply::Integer(-1),
                Reply::Integer(8),
            ])
        )
    );
    for bad in [
        "cmsgpack.unpack('\\205')",
        "cmsgpack.unpack('\\193')",
        "cmsgpack.pack()",
    ] {
        let Outcome::Called {
            reply: Interpreted::Replied(reply) | Interpreted::Failed(reply),
            ..
        } = run(&format!("return {bad}"), &[], &[])
        else {
            panic!("replies");
        };
        assert!(reply.starts_with(b"-"), "{bad}");
    }
}

#[test]
fn bit_works_on_32_bit_integers() {
    let body = "return {bit.band(255, 15), bit.bor(1, 2, 4), bit.bxor(5, 1), bit.bnot(0), \
                bit.lshift(1, 31), bit.rshift(-1, 28), bit.arshift(-16, 2), bit.tobit(2^32 + 5), \
                bit.rol(1, 33), bit.ror(1, 1), bit.bswap(1), bit.tohex(255), bit.tohex(255, -2), \
                bit.tobit(2.5), bit.tobit(3.5)}";
    let integers = |numbers: &[i64]| {
        numbers
            .iter()
            .copied()
            .map(Reply::Integer)
            .collect::<Vec<_>>()
    };
    let mut expected: Vec<Reply> = integers(&[
        15,
        7,
        4,
        -1,
        -2_147_483_648,
        15,
        -4,
        5,
        2,
        -2_147_483_648,
        16_777_216,
    ]);
    expected.extend([bulk("000000ff"), bulk("FF")]);
    expected.extend(integers(&[2, 4]));
    assert_eq!(run(body, &[], &[]), replied(1, &Reply::Array(expected)));
}

#[test]
fn a_long_list_crosses_whole() {
    let Outcome::Called {
        reply: Interpreted::Replied(reply) | Interpreted::Failed(reply),
        ..
    } = run(
        "local t = {} for i = 1, 100000 do t[i] = i end return t",
        &[],
        &[],
    )
    else {
        panic!("replies");
    };
    assert!(
        reply.starts_with(b"*100000\r\n:1\r\n"),
        "{:?}",
        reply.get(..20)
    );
}

mod functions;

#[test]
fn a_script_run_again_starts_from_globals_of_its_own() {
    let body = "local seen = counted
        counted = (counted or 0) + 1
        return seen == nil";
    let mut state = KvState::default();
    for version in 1..=3 {
        assert_eq!(
            apply(&mut state, version, call(body, &[], &[])),
            replied(version, &Reply::Integer(1)),
            "the chunk compiled once runs in a new environment each time"
        );
    }
}

#[test]
fn a_library_a_script_erased_stays_erased_and_what_it_added_stays_its_own() {
    let mut state = KvState::default();
    let erase = "local read = math.floor(1.5)
        math = nil
        string = nil
        local erased = string == nil and math == nil and read == 1
        string = { len = function() return 7 end }
        local set = string.len('ab')
        string = nil
        return { erased, set, string == nil }";
    assert_eq!(
        apply(&mut state, 1, call(erase, &[], &[])),
        replied(
            1,
            &Reply::Array(vec![
                Reply::Integer(1),
                Reply::Integer(7),
                Reply::Integer(1)
            ])
        ),
        "a name set to nil reads nil, set again reads what it was set to"
    );
    let add = "local seen = string.extra
        string.extra = 1
        return { seen == nil, string.len('ab') }";
    for version in 2..=3 {
        assert_eq!(
            apply(&mut state, version, call(add, &[], &[])),
            replied(
                version,
                &Reply::Array(vec![Reply::Integer(1), Reply::Integer(2)])
            ),
            "the next script sees the library whole, and not what this one added"
        );
    }
}

#[test]
fn time_in_a_script_is_the_moment_its_shard_applies_it_at() {
    interpreting();
    let mut state = KvState::default();
    let moment = Deadline::from_millis(1_700_000_123_456);
    let outcome = state
        .apply_at(
            Version::new(1),
            moment,
            Command::Call(call("return redis.call('TIME')", &[], &[])),
        )
        .unwrap_or_else(|never| match never {});
    assert_eq!(
        outcome,
        at_moment(
            moment.millis(),
            replied(1, &Reply::Array(vec![bulk("1700000123"), bulk("456000")]))
        ),
        "seconds and microseconds of the leader's stamp, alike on every replica"
    );
}
