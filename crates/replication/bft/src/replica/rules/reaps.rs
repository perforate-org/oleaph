//! Removing values whose lifetimes have ended.
//!
//! No read sees such a value any more, but it takes room, and whoever it
//! belongs to pays for that. A shard does nothing by itself: somebody has it
//! remove them, by a script of nothing but [`Op::Reap`], which finds by the
//! shard's own clock whether the value has expired and else does nothing. So
//! anyone may send one, whoever may write there: that takes nothing from
//! anyone, and none pays for it. As it is free, one names a few keys at most.

use oleaph_storage::{Command, Op, Script};

/// Commands that remove values which expired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Reaps;

impl Reaps {
    /// The most keys that one names.
    pub const MOST: usize = 256;

    /// How long the keys that one names are at most, together, unless it
    /// names a single one: a quarter of what is signed at once, so that a few
    /// go together.
    pub const LONGEST: usize = 30 << 10;

    /// Those that remove what `keys` hold, if that expired.
    #[must_use]
    pub fn of(keys: Vec<Vec<u8>>) -> Vec<Command> {
        let mut scripts = Vec::new();
        let (mut script, mut count, mut long) = (Script::new(), 0_usize, 0_usize);
        for key in keys {
            let longer = key.len().saturating_add(long);
            if count == Self::MOST || (count > 0 && longer > Self::LONGEST) {
                scripts.push(Command::Script(std::mem::take(&mut script)));
                (count, long) = (0, 0);
            }
            count = count.saturating_add(1);
            long = key.len().saturating_add(long);
            script = script.then(Op::Reap { key });
        }
        if count > 0 {
            scripts.push(Command::Script(script));
        }
        scripts
    }

    /// Whether `command` is one.
    pub(crate) fn are(command: &Command) -> bool {
        matches!(command, Command::Script(script) if Self::is_one(script))
    }

    /// Whether `script` is one.
    pub(crate) fn is_one(script: &Script) -> bool {
        script.only_reaps() && script.ops().len() <= Self::MOST
    }
}

#[cfg(test)]
mod tests {
    use oleaph_storage::{Command, Op, Script};

    use super::Reaps;

    /// How many keys each of those for as many keys, each of `long` bytes,
    /// names.
    fn counts(keys: usize, long: usize) -> Vec<usize> {
        let commands = Reaps::of(vec![vec![7; long]; keys]);
        let scripts = commands.iter().map(|command| {
            assert!(Reaps::are(command) && command.only_removes(), "{command:?}");
            if let Command::Script(script) = command {
                script.ops().len()
            } else {
                panic!("{command:?}")
            }
        });
        scripts.collect()
    }

    #[test]
    fn each_names_as_many_keys_as_it_may() {
        assert_eq!(counts(0, 1), [0; 0], "nothing to do");
        assert_eq!(counts(Reaps::MOST, 1), [Reaps::MOST]);
        assert_eq!(counts(Reaps::MOST + 1, 1), [Reaps::MOST, 1]);
        assert_eq!(counts(5, Reaps::LONGEST >> 1), [2, 2, 1], "long ones");
        assert_eq!(counts(2, Reaps::LONGEST + 1), [1, 1], "longer still");
    }

    #[test]
    fn one_does_nothing_else() {
        let reap = |script: Script| script.then(Op::Reap { key: vec![7] });
        let are = |script| Reaps::are(&Command::Script(script));
        assert!(are(reap(Script::new())));
        assert!(!are(Script::new()), "nothing at all");
        assert!(!are(reap(Script::new()).get("a")), "a read");
        let many = (0..=Reaps::MOST).fold(Script::new(), |script, _| reap(script));
        assert!(!are(many), "too many");
        assert!(!Reaps::are(&Command::Tick));
    }
}
