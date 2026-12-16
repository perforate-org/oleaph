use oleaph_resp::Reply;
use oleaph_storage::{Access, Call, Digest, KvState, Library, Registered, Writes, register};

use super::{apply, bulk, call, error, failed, interpreting, replied};

const LIBRARY: &str = "#!lua name=counters
local function bump(keys, args)
    return redis.call('INCRBY', keys[1], args[1])
end
redis.register_function('bump', bump)
redis.register_function{
    function_name = 'peek',
    callback = function(keys) return redis.call('GET', keys[1]) end,
    flags = { 'no-writes' },
    description = 'reads a counter',
}";

fn function(code: &str, name: &str, keys: &[&str], args: &[&str]) -> Call {
    let words = |words: &[&str]| words.iter().map(|word| word.as_bytes().to_vec()).collect();
    Call::function(
        Digest::of(code.as_bytes()),
        name.as_bytes().to_vec(),
        words(keys),
        words(args),
    )
    .with_body(code.as_bytes().to_vec())
}

fn refused(code: &str) -> String {
    interpreting();
    match register(code.as_bytes()) {
        Err(oleaph_storage::Unregistered::Refused(message)) => message,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_library_names_itself_and_its_functions() {
    interpreting();
    assert_eq!(
        register(LIBRARY.as_bytes()),
        Ok(Library::new(
            b"counters".to_vec(),
            LIBRARY.as_bytes().to_vec(),
            vec![
                Registered::new(b"bump".to_vec(), Writes::May),
                Registered::new(b"peek".to_vec(), Writes::Never),
            ],
        ))
    );
}

#[test]
fn a_call_runs_the_function_it_names() {
    let mut state = KvState::default();
    let bump = function(LIBRARY, "bump", &["c"], &["5"]);
    assert_eq!(apply(&mut state, 1, bump), replied(1, &Reply::Integer(5)));
    let peek = function(LIBRARY, "peek", &["c"], &[]);
    assert_eq!(apply(&mut state, 2, peek), replied(2, &bulk("5")));
}

#[test]
fn a_function_sees_no_keys_or_arguments_as_globals() {
    let code = "#!lua name=g
redis.register_function('f', function() return { type(KEYS), type(ARGV) } end)";
    assert_eq!(
        apply(
            &mut KvState::default(),
            1,
            function(code, "f", &["k"], &["a"])
        ),
        replied(1, &Reply::Array(vec![bulk("nil"), bulk("nil")]))
    );
}

#[test]
fn a_function_the_library_lacks_is_not_found() {
    assert_eq!(
        apply(
            &mut KvState::default(),
            1,
            function(LIBRARY, "gone", &["c"], &[])
        ),
        failed(1, &error("ERR Function not found"))
    );
}

#[test]
fn a_function_registers_no_more_once_loaded() {
    let code = "#!lua name=late
redis.register_function('f', function() redis.register_function('g', print) end)";
    assert_eq!(
        apply(&mut KvState::default(), 1, function(code, "f", &[], &[])),
        failed(
            1,
            &error(
                "ERR user_function:1: redis.register_function can only be called on FUNCTION LOAD command"
            )
        )
    );
}

#[test]
fn a_script_cannot_register_functions() {
    let body = "redis.register_function('f', function() end)";
    let call = Call::new(Digest::of(body.as_bytes()), Vec::new(), Vec::new())
        .with_body(body.as_bytes().to_vec());
    let outcome = apply(&mut KvState::default(), 1, call);
    let oleaph_storage::Outcome::Called {
        reply:
            oleaph_storage::Interpreted::Replied(reply) | oleaph_storage::Interpreted::Failed(reply),
        ..
    } = outcome
    else {
        panic!("{outcome:?}");
    };
    assert!(
        String::from_utf8_lossy(&reply).contains("register_function"),
        "{}",
        String::from_utf8_lossy(&reply)
    );
}

#[test]
fn loading_runs_no_commands() {
    let message = refused("#!lua name=x\nredis.call('SET', 'k', 'v')");
    assert!(
        message.starts_with("ERR Error registering functions: user_function:1:"),
        "{message}"
    );
}

#[test]
fn a_library_that_registers_nothing_is_refused() {
    assert_eq!(
        refused("#!lua name=x\nlocal a = 1"),
        "ERR No functions registered"
    );
}

#[test]
fn a_library_that_does_not_compile_is_refused() {
    let message = refused("#!lua name=x\nthis is not lua");
    assert!(
        message.starts_with("ERR Error compiling function: "),
        "{message}"
    );
}

#[test]
fn registering_checks_what_it_is_given() {
    let registering =
        |args: &str| refused(&format!("#!lua name=x\nredis.register_function({args})"));
    let prefix = "ERR Error registering functions: user_function:1: ";
    for (args, said) in [
        (
            "'f', function() end, 1",
            "wrong number of arguments to redis.register_function",
        ),
        (
            "1, function() end",
            "first argument to redis.register_function must be a string",
        ),
        (
            "'f', 1",
            "second argument to redis.register_function must be a function",
        ),
        (
            "'f-g', function() end",
            "Function names can only contain letters, numbers, or underscores(_) and must be at least one character long",
        ),
        (
            "{callback = function() end}",
            "redis.register_function must get a function name argument",
        ),
        (
            "{function_name = 'f'}",
            "redis.register_function must get a callback argument",
        ),
        (
            "{function_name = 'f', callback = function() end, flags = {'fast'}}",
            "unknown flag given",
        ),
        (
            "{function_name = 'f', callback = function() end, other = 1}",
            "unknown argument given to register_function",
        ),
        (
            "{function_name = 1}",
            "function_name argument given to register_function must be a string",
        ),
        (
            "{callback = 1}",
            "callback argument given to register_function must be a function",
        ),
        (
            "{flags = 1}",
            "flags argument to redis.register_function must be a table representing function flags",
        ),
        (
            "{description = 1}",
            "description argument given to register_function must be a string",
        ),
        (
            "{[1] = 1}",
            "named argument key given to register_function is not a string",
        ),
        (
            "1",
            "calling redis.register_function with a single argument is only applicable to Lua table (representing named arguments).",
        ),
    ] {
        assert_eq!(registering(args), format!("{prefix}{said}"), "{args}");
    }
    assert_eq!(
        refused(
            "#!lua name=x\nredis.register_function('f', function() end)\nredis.register_function('f', function() end)"
        ),
        "ERR Error registering functions: user_function:2: Function already exists in the library"
    );
}

#[test]
fn a_library_without_metadata_is_refused() {
    assert_eq!(refused("return 1"), "ERR Missing library metadata");
}

#[test]
fn a_read_only_call_writes_nothing() {
    let mut state = KvState::default();
    let set = call("redis.call('SET', KEYS[1], 'x') return 1", &["k"], &[]);
    assert_eq!(
        apply(&mut state, 1, set.with_access(Access::Read)),
        failed(
            1,
            &error("ERR Write commands are not allowed from read-only scripts.")
        )
    );
    let caught = call(
        "local r = redis.pcall('SET', KEYS[1], 'x') return {r.err, redis.call('GET', KEYS[1])}",
        &["k"],
        &[],
    );
    assert_eq!(
        apply(&mut state, 2, caught.with_access(Access::Read)),
        replied(
            2,
            &Reply::Array(vec![
                bulk("ERR Write commands are not allowed from read-only scripts."),
                Reply::Nil,
            ])
        ),
        "the refused write left nothing"
    );
    let get = call("return redis.call('GET', KEYS[1])", &["k"], &[]);
    assert_eq!(
        apply(&mut state, 3, get.with_access(Access::Read)),
        replied(3, &Reply::Nil)
    );
}
