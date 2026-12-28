//! What the pages for users say of the command line and of the console, held
//! to what the program takes.
#![expect(
    clippy::unwrap_used,
    reason = "test code: a failure should panic with context"
)]

use std::fs;
use std::path::{Path, PathBuf};

/// The page that lists every command and option.
const PAGE: &str = include_str!("../../../docs/commands.md");

/// The words that `page` has in backticks, or in blocks of code.
fn words(page: &str) -> Vec<&str> {
    let codes = page.split('`').skip(1).step_by(2);
    codes
        .flat_map(|code| code.split(|c: char| !c.is_alphanumeric() && c != '-'))
        .collect()
}

/// The files below `src` of this crate at `place`, which is one or a
/// directory of them.
fn files(place: &Path) -> Vec<PathBuf> {
    fs::read_dir(place).map_or_else(
        |_| vec![place.to_owned()],
        |entries| {
            let below = entries.map(|entry| entry.unwrap().path());
            below.flat_map(|path| files(&path)).collect()
        },
    )
}

/// The Rust code at `place` in this crate, without its tests.
fn code(place: &str) -> String {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let files = files(&src.join(place)).into_iter();
    let code = files.filter(|file| {
        !file
            .iter()
            .any(|part| part == "tests" || part == "tests.rs")
    });
    code.map(|file| {
        let text = fs::read_to_string(file).unwrap();
        let own = text.split("#[cfg(test)]").next();
        own.unwrap_or_default().to_owned()
    })
    .collect()
}

/// What `code` has between quotes where a line starts with `start`, which
/// ends in the first of them.
fn quoted<'code>(code: &'code str, start: &str) -> Vec<&'code str> {
    let lines = code.lines().filter_map(|line| line.strip_prefix(start));
    lines
        .filter_map(|rest| Some(rest.split_once('"')?.0))
        .collect()
}

#[test]
fn every_command_is_documented() {
    let args = code("args.rs");
    let commands = quoted(&args, "        Some(\"");
    assert!(commands.len() > 20, "{commands:?}");
    for command in commands {
        assert!(PAGE.contains(&format!("`oleaph {command}")), "{command}");
    }
}

#[test]
fn every_option_is_documented() {
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
    let pages = files(&docs).into_iter();
    let pages: Vec<String> = pages
        .map(|page| fs::read_to_string(page).unwrap())
        .collect();
    let told: Vec<&str> = pages.iter().flat_map(|page| words(page)).collect();
    let args = [code("args.rs"), code("args")].concat();
    let options = args.split('"').filter(|text| {
        let name = text.strip_prefix("--");
        name.is_some_and(|name| name.starts_with(char::is_alphanumeric) && !name.contains(' '))
    });
    let options: Vec<&str> = options.collect();
    assert!(options.len() > 60, "{options:?}");
    for option in options {
        assert!(told.contains(&option), "{option}");
    }
}

#[test]
fn every_command_of_the_console_is_documented() {
    let (console, installation) = (code("console.rs"), code("args/installation.rs"));
    let mut commands = quoted(&console, "            [\"");
    commands.extend(quoted(&installation, "            (\""));
    assert!(commands.len() > 60, "{commands:?}");
    let told = words(PAGE);
    for command in commands {
        // `versions` is one of `oleaph apps` alone.
        assert!(
            command == "versions" || told.contains(&command),
            "{command}"
        );
    }
}
