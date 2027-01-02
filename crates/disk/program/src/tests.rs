use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use oleaph_vault::Directory;

use super::*;

fn hash(bytes: &[u8]) -> String {
    hex(Sha256::new_with_prefix(bytes))
}

struct Room(tempfile::TempDir);

impl Room {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn files(&self) -> Directory {
        Directory::new(self.0.path().join("files"))
    }

    /// A program of these bytes.
    fn program(&self, bytes: &str) -> Program {
        let path = self.0.path().join("oleaph");
        // Whoever has the one before open goes on with that.
        drop(fs::remove_file(&path));
        fs::write(&path, bytes).unwrap();
        Program::at(&path).unwrap()
    }

    /// Has the only file that `folder` has for this platform whose name ends
    /// with the hash of `bytes` be of `then`.
    fn date(&self, folder: &str, bytes: &str, then: SystemTime) {
        let file = File::options().write(true).open(self.place(folder, bytes));
        file.unwrap().set_modified(then).unwrap();
    }

    fn place(&self, folder: &str, bytes: &str) -> PathBuf {
        let folder = self.0.path().join("files").join(folder).join(platform());
        folder.join(format!("{RELEASE}-{}", hash(bytes.as_bytes())))
    }
}

#[test]
fn a_program_is_there_as_it_was_when_it_started() {
    let room = Room::new();
    let files = room.files();
    let programs = Programs::of(&files);
    assert_eq!(programs.kept().unwrap(), []);
    let first = room.program("first");
    // Another release is put in its place while it runs.
    let _second = room.program("second");
    programs.note(&first).unwrap();
    programs.note(&first).unwrap();
    let kept = programs.kept().unwrap();
    let [kept] = kept.as_slice() else {
        panic!("one program: {kept:?}");
    };
    assert_eq!(programs.take(kept).unwrap(), b"first");
    assert_eq!(kept.sha256(), hash(b"first"));
    assert!(kept.runs_here());
    let told = format!("Oleaph {RELEASE} for {}", platform());
    assert_eq!(kept.to_string(), told);
    let elsewhere = Kept::of("pdp11-unix", &kept.name(), kept.used()).unwrap();
    assert!(!elsewhere.runs_here());
}

#[test]
fn a_program_is_put_once_and_its_use_again_and_again() {
    let room = Room::new();
    let files = room.files();
    let programs = Programs::of(&files);
    let program = room.program("a");
    programs.note(&program).unwrap();
    let long_ago = SystemTime::UNIX_EPOCH + Duration::from_hours(1);
    room.date(PROGRAMS, "a", long_ago);
    room.date(USES, "a", long_ago);
    assert_eq!(programs.kept().unwrap()[0].used(), long_ago);
    programs.note(&program).unwrap();
    assert!(programs.kept().unwrap()[0].used() > long_ago);
    let put = fs::metadata(room.place(PROGRAMS, "a")).unwrap();
    assert_eq!(put.modified().unwrap(), long_ago);
}

//= docs/backup.md#restore-what-another-release-wrote
//# A program that no node runs any more stays as long as the moments do.
//# The last one always stays.
#[test]
fn a_program_goes_once_it_was_not_used_for_long_unless_none_was_later() {
    let room = Room::new();
    let files = room.files();
    let programs = Programs::of(&files);
    let hour = |n| SystemTime::UNIX_EPOCH + Duration::from_hours(n);
    for (bytes, used) in [("old", 1), ("older", 2), ("new", 3)] {
        programs.note(&room.program(bytes)).unwrap();
        room.date(PROGRAMS, bytes, hour(0));
        room.date(USES, bytes, hour(used));
    }
    let left = |before| {
        programs.trim(before).unwrap();
        let kept = programs.kept().unwrap();
        let bytes = kept.iter().map(|kept| programs.take(kept).unwrap());
        bytes
            .map(|bytes| String::from_utf8(bytes).unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(left(hour(1)), ["old", "older", "new"]);
    assert_eq!(left(hour(2)), ["older", "new"]);
    assert!(!room.place(USES, "old").exists());
    assert_eq!(left(hour(9)), ["new"]);
}

#[test]
fn an_excerpt_has_the_program_that_was_used_last() {
    let room = Room::new();
    let files = room.files();
    let programs = Programs::of(&files);
    for (bytes, used) in [("new", 2), ("old", 1)] {
        programs.note(&room.program(bytes)).unwrap();
        let used = SystemTime::UNIX_EPOCH + Duration::from_hours(used);
        room.date(PROGRAMS, bytes, used);
        room.date(USES, bytes, used);
    }
    let mut excerpt = Excerpt::default();
    programs.add(&mut excerpt).unwrap();
    let named: Vec<_> = excerpt.files().collect();
    let (folder, name) = (format!("{PROGRAMS}/{}", platform()), hash(b"new"));
    let name = format!("{RELEASE}-{name}");
    assert_eq!(named, [(folder.as_str(), name.as_str(), None)]);
    assert!(excerpt.read(&files, &folder, &name).is_ok());
    fs::write(room.place(PROGRAMS, "new"), "new").unwrap();
    assert!(excerpt.read(&files, &folder, &name).is_err());
}

#[test]
fn another_program_under_its_name_is_not_taken_for_it() {
    let room = Room::new();
    let files = room.files();
    let programs = Programs::of(&files);
    programs.note(&room.program("a")).unwrap();
    let kept = programs.kept().unwrap().remove(0);
    let place = room.place(PROGRAMS, "a");
    for swapped in [zstd::encode_all(&b"b"[..], 1).unwrap(), b"a".to_vec()] {
        fs::write(&place, swapped).unwrap();
        let error = programs.take(&kept).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(error.to_string(), format!("{} is damaged", place.display()));
    }
    fs::remove_file(&place).unwrap();
    let error = programs.take(&kept).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
}

#[test]
fn what_runs_says_which_program_it_is() {
    let own = fs::read(current_exe().unwrap()).unwrap();
    let name = format!("{RELEASE}-{}", hash(&own));
    assert_eq!(Program::own().unwrap().name().unwrap(), name);
    let (processor, system) = (consts::ARCH, consts::OS);
    assert_eq!(platform(), format!("{processor}-{system}"));
}
