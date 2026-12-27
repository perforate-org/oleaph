use oleaph_client::Error;

use crate::connection::eval::tests::{bulk, run};
use crate::connection::{Connection, Server};
use crate::keyspace::memory::{Crossing, Memory};
use crate::refusal::Refusal;
use crate::reply::Reply;

fn text(text: &str) -> Reply {
    bulk(text)
}

fn listed(name: &str, functions: &[(&str, bool)], code: Option<&str>) -> Reply {
    let functions = functions
        .iter()
        .map(|&(function, never)| {
            let flags = if never {
                vec![text("no-writes")]
            } else {
                Vec::new()
            };
            Reply::Map(vec![
                (text("name"), text(function)),
                (text("description"), Reply::Nil),
                (text("flags"), Reply::Array(flags)),
            ])
        })
        .collect();
    let mut pairs = vec![
        (text("library_name"), text(name)),
        (text("engine"), text("LUA")),
        (text("functions"), Reply::Array(functions)),
    ];
    if let Some(code) = code {
        pairs.push((text("library_code"), text(code)));
    }
    Reply::Map(pairs)
}

#[test]
fn a_loaded_library_runs_its_functions() {
    let memory = Memory::default();
    let server = Server::default();
    let mut connection = Connection::new(&memory, &server, 0);
    assert_eq!(
        run(&mut connection, "FUNCTION LOAD lib=set,echo~"),
        bulk("lib")
    );
    assert_eq!(run(&mut connection, "FCALL set 1 k v"), Reply::OK);
    assert_eq!(run(&mut connection, "GET k"), bulk("v"));
    assert_eq!(
        run(&mut connection, "FCALL_RO echo 1 a b"),
        Reply::Array(vec![bulk("a"), bulk("b")])
    );
    assert_eq!(
        run(&mut connection, "FCALL_RO set 1 k v"),
        Reply::from(Refusal::WritingFunction)
    );
    assert_eq!(
        run(&mut connection, "FCALL nothing 0"),
        Reply::from(Refusal::NoFunction)
    );
    assert_eq!(
        run(&mut connection, "FCALL echo 2 a"),
        Reply::from(Refusal::KeysPastArgs)
    );
    assert_eq!(
        run(&mut connection, "KEYS *"),
        Reply::Array(vec![bulk("k")]),
        "the libraries are no key of a name"
    );
}

#[test]
fn a_load_keeps_names_apart() {
    let memory = Memory::default();
    let server = Server::default();
    let mut connection = Connection::new(&memory, &server, 0);
    assert_eq!(
        run(&mut connection, "FUNCTION LOAD lib=set,echo~"),
        bulk("lib")
    );
    assert_eq!(
        run(&mut connection, "FUNCTION LOAD lib=set"),
        Reply::from(Refusal::LibraryExists("lib".to_owned()))
    );
    assert_eq!(
        run(&mut connection, "FUNCTION LOAD other=echo"),
        Reply::from(Refusal::FunctionExists("echo".to_owned()))
    );
    assert_eq!(
        run(&mut connection, "FUNCTION LOAD REPLACE lib=set"),
        bulk("lib")
    );
    assert_eq!(
        run(&mut connection, "FCALL echo 0"),
        Reply::from(Refusal::NoFunction),
        "the library it replaced registered it"
    );
    assert_eq!(
        run(&mut connection, "FUNCTION LOAD other=echo~"),
        bulk("other")
    );
    assert_eq!(
        run(&mut connection, "FUNCTION LOAD bad"),
        Reply::from(Refusal::Scripted("ERR bad library".to_owned()))
    );
}

#[test]
fn libraries_are_listed_deleted_and_flushed() {
    let memory = Memory::default();
    let server = Server::default();
    let mut connection = Connection::new(&memory, &server, 0);
    assert_eq!(
        run(&mut connection, "FUNCTION LIST"),
        Reply::Array(Vec::new())
    );
    assert_eq!(
        run(&mut connection, "FUNCTION LOAD lib=set,echo~"),
        bulk("lib")
    );
    assert_eq!(
        run(&mut connection, "FUNCTION LOAD other=get"),
        bulk("other")
    );
    assert_eq!(
        run(&mut connection, "FUNCTION LIST"),
        Reply::Array(vec![
            listed("lib", &[("set", false), ("echo", true)], None),
            listed("other", &[("get", false)], None),
        ])
    );
    assert_eq!(
        run(&mut connection, "FUNCTION LIST WITHCODE LIBRARYNAME o*"),
        Reply::Array(vec![listed("other", &[("get", false)], Some("other=get"))])
    );
    assert_eq!(run(&mut connection, "FUNCTION DELETE lib"), Reply::OK);
    assert_eq!(
        run(&mut connection, "FUNCTION DELETE lib"),
        Reply::from(Refusal::NoLibrary)
    );
    assert_eq!(
        run(&mut connection, "FUNCTION LIST"),
        Reply::Array(vec![listed("other", &[("get", false)], None)])
    );
    assert_eq!(run(&mut connection, "FUNCTION FLUSH SYNC"), Reply::OK);
    assert_eq!(
        run(&mut connection, "FUNCTION LIST"),
        Reply::Array(Vec::new())
    );
}

#[test]
fn another_server_finds_a_library_it_never_read() {
    let memory = Memory::default();
    let loader = Server::default();
    let caller = Server::default();
    let mut loading = Connection::new(&memory, &loader, 0);
    let mut calling = Connection::new(&memory, &caller, 1);
    assert_eq!(
        run(&mut calling, "FCALL echo 0 x"),
        Reply::from(Refusal::NoFunction)
    );
    assert_eq!(run(&mut loading, "FUNCTION LOAD lib=echo"), bulk("lib"));
    assert_eq!(
        run(&mut calling, "FCALL echo 0 x"),
        Reply::Array(vec![bulk("x")]),
        "a function it does not know sends it to read the libraries"
    );
}

#[test]
fn bad_function_commands_are_refused() {
    let memory = Memory::default();
    let server = Server::default();
    let mut connection = Connection::new(&memory, &server, 0);
    for line in [
        "FUNCTION",
        "FUNCTION LOAD",
        "FUNCTION LOAD REPLACE",
        "FUNCTION LOAD a=b c",
        "FUNCTION DELETE",
        "FUNCTION LIST WITHCODE WITHCODE",
        "FUNCTION LIST LIBRARYNAME a LIBRARYNAME b",
        "FUNCTION LIST LIBRARYNAME",
        "FUNCTION LIST OTHER",
        "FUNCTION FLUSH LATER",
        "FUNCTION STATS",
        "FCALL",
        "FCALL f",
    ] {
        assert!(
            matches!(run(&mut connection, line), Reply::Refused(_)),
            "{line}"
        );
    }
}

#[test]
fn a_server_calls_by_the_libraries_it_read_a_moment_ago() {
    let memory = Memory::default();
    let loader = Server::default();
    let caller = Server::default();
    let mut loading = Connection::new(&memory, &loader, 0);
    let mut calling = Connection::new(&memory, &caller, 1);
    assert_eq!(run(&mut loading, "FUNCTION LOAD lib=echo"), bulk("lib"));
    assert_eq!(
        run(&mut calling, "FCALL echo 0 x"),
        Reply::Array(vec![bulk("x")])
    );
    assert_eq!(run(&mut loading, "FUNCTION DELETE lib"), Reply::OK);
    assert_eq!(
        run(&mut loading, "FCALL echo 0 x"),
        Reply::from(Refusal::NoFunction),
        "the server that deleted it knows at once"
    );
    assert_eq!(
        run(&mut calling, "FCALL echo 0 y"),
        Reply::Array(vec![bulk("y")]),
        "the other goes by what it read until it reads again"
    );
}

#[test]
fn the_libraries_lie_in_a_key_of_no_name() {
    let key = super::libraries_key();
    assert_eq!(
        oleaph_storage::group::slot(&key),
        Some(oleaph_storage::group::Slot::of(b"functions"))
    );
    assert_eq!(oleaph_storage::group::split(&key), None);
}

#[test]
fn a_library_loads_though_another_is_loaded_meanwhile() {
    let memory = Memory::default();
    let server = Server::default();
    let mut connection = Connection::new(&memory, &server, 0);
    memory.cross(Crossing::Write);
    let loaded = run(&mut connection, "FUNCTION LOAD lib=set");
    assert_eq!(loaded, bulk("lib"), "it read them again");
    memory.cross(Crossing::Silence);
    let unknown = run(&mut connection, "FUNCTION LOAD other=echo~");
    assert_eq!(unknown, Reply::from(Refusal::from(Error::Unanswered)));
    let missing = run(&mut connection, "FCALL echo 1 a");
    assert_eq!(missing, Reply::from(Refusal::NoFunction), "nor tried again");
}
