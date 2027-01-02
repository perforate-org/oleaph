//! Plays what the nodes of other tests did again (`console/doors/recording.rs`),
//! to see whether it comes to the same here: on another processor, or with another
//! release than the one that recorded it.
#![expect(
    clippy::unwrap_used,
    clippy::unwrap_in_result,
    reason = "test code: a failure should panic with context"
)]

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;

use oleaph_storage::CommandKind;

const OLEAPH: &str = env!("CARGO_BIN_EXE_oleaph");

/// The file that says what each entry of a recording came to.
const CAME_TO: &str = "came-to.txt";

/// Plays each recording in the folder that `OLEAPH_RECORDINGS` names, and
/// writes what each entry came to beside it. Where that is there already,
/// whoever recorded it wrote it, and it has to be the same. Those of this very
/// version, where nothing is yet, have every kind of command.
#[test]
#[ignore = "it needs a folder of recordings"]
fn what_was_recorded_plays_to_what_it_was() {
    let root = std::env::var_os("OLEAPH_RECORDINGS").unwrap();
    let recordings = fs::read_dir(root).unwrap();
    let recordings: Vec<_> = recordings.map(|entry| entry.unwrap().path()).collect();
    let is_new = !recordings.iter().any(|one| one.join(CAME_TO).exists());
    let at_once = std::thread::available_parallelism().unwrap();
    let shares = recordings.chunks(recordings.len().div_ceil(at_once.get()).max(1));
    let ended = std::thread::scope(|all| {
        let mut going = Vec::new();
        for share in shares {
            going.push(all.spawn(|| share.iter().map(|one| played(one)).collect::<Vec<_>>()));
        }
        let ended = going.into_iter().map(|share| share.join().unwrap());
        ended.collect::<Vec<_>>()
    });
    let (mut kinds, mut astray) = (BTreeSet::new(), Vec::new());
    for (recording, came) in recordings.iter().zip(ended.concat()) {
        match came {
            Ok(came_to) => kinds.extend(came_to.split_whitespace().map(str::to_owned)),
            Err(error) => astray.push(format!("{}: {error}", recording.display())),
        }
    }
    assert!(astray.is_empty(), "{}", astray.join("\n"));
    let lacking = CommandKind::ALL.map(|kind| kind.to_string());
    let lacking: Vec<_> = lacking
        .iter()
        .filter(|kind| !kinds.contains(*kind))
        .collect();
    assert!(
        !is_new || lacking.is_empty(),
        "no recording has one: {lacking:?}"
    );
}

/// What each entry of `recording` comes to.
fn played(recording: &Path) -> Result<String, String> {
    let mut replay = Command::new(OLEAPH);
    let _replay = replay
        .arg("replay")
        .arg(recording.join("archive"))
        .arg("--each");
    for charter in fs::read_dir(recording.join("charters")).unwrap() {
        let charter = charter.unwrap().path();
        // Beside them lie the states that some start from.
        if charter.extension().is_none() {
            let _asked = replay.arg("--charter").arg(charter);
        }
    }
    let output = replay.output().unwrap();
    if !output.status.success() {
        return Err(String::from_utf8(output.stderr).unwrap());
    }
    let came_to = String::from_utf8(output.stdout).unwrap();
    let kept = recording.join(CAME_TO);
    let Ok(then) = fs::read_to_string(&kept) else {
        fs::write(&kept, &came_to).unwrap();
        return Ok(came_to);
    };
    let differ = then
        .lines()
        .zip(came_to.lines())
        .find(|(was, is)| was != is);
    match differ {
        Some((was, is)) => Err(format!("it was\n  {was}\nand is\n  {is}")),
        None if then.len() != came_to.len() => Err("one has more entries".to_owned()),
        None => Ok(came_to),
    }
}
