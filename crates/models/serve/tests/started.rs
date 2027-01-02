//! The program `oleaph-models`, started as its users do.

use std::process::Command;

#[test]
fn one_who_names_no_model_is_told_how_it_is_called() {
    let program = env!("CARGO_BIN_EXE_oleaph-models");
    let ended = Command::new(program).output().unwrap();
    assert!(!ended.status.success());
    let said = String::from_utf8(ended.stderr).unwrap();
    let why = "the directory of a model is wanted";
    assert!(said.contains(why), "{said}");
    assert!(said.contains("usage: oleaph-models <directory>"), "{said}");
}
