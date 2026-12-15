use super::{code, name};

#[test]
fn the_first_line_names_the_library() {
    assert_eq!(name(b"#!lua name=mylib\nreturn 1"), Ok(b"mylib".to_vec()));
    assert_eq!(name(b"#!LUA  name=a_1 "), Ok(b"a_1".to_vec()));
}

#[test]
fn a_library_without_metadata_is_refused() {
    let refused = |text: &[u8]| name(text).unwrap_err();
    assert_eq!(refused(b"return 1"), "ERR Missing library metadata");
    assert_eq!(
        refused(b"#!lua name=x other=y"),
        "ERR Invalid metadata value given: other=y"
    );
    assert_eq!(refused(b"#!lua"), "ERR Library name was not given");
    assert_eq!(refused(b"#!js name=x"), "ERR Engine 'js' not found");
    assert_eq!(
        refused(b"#!lua name=a-b"),
        "ERR Library names can only contain letters, numbers, or underscores(_) and must be at least one character long"
    );
    assert_eq!(
        refused(b"#!lua name="),
        "ERR Library names can only contain letters, numbers, or underscores(_) and must be at least one character long"
    );
}

#[test]
fn lua_runs_all_but_the_first_line() {
    assert_eq!(code(b"#!lua name=x\nreturn 1\n"), b"return 1\n");
    assert_eq!(code(b"#!lua name=x"), b"");
    assert_eq!(code(b"#!lua name=x\n"), b"");
}
