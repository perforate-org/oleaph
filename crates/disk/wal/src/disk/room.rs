//! How full a disk is.

use std::path::Path;

/// How many bytes a disk has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Room {
    free: u64,
    total: u64,
}

impl Room {
    /// Of `total` bytes, those that are filled and those that may be, `free`
    /// of the latter.
    #[must_use]
    pub const fn new(free: u64, total: u64) -> Self {
        Self { free, total }
    }

    /// That of the disk that `dir` is on, if the system tells: Unix does.
    #[cfg_attr(
        not(unix),
        expect(unused_variables, reason = "only Unix is asked for it")
    )]
    #[must_use]
    pub fn of(dir: &Path) -> Option<Self> {
        #[cfg(unix)]
        {
            let disk = rustix::fs::statvfs(dir).ok()?;
            // Not all that is free may be filled: root keeps some, and there
            // may be a quota. As `df` counts, that is no part of the whole.
            let filled = disk.f_blocks.saturating_sub(disk.f_bfree);
            let total = filled.saturating_add(disk.f_bavail);
            Some(Self::new(
                disk.f_bavail.saturating_mul(disk.f_frsize),
                total.saturating_mul(disk.f_frsize),
            ))
        }
        #[cfg(not(unix))]
        None
    }

    /// Those that may be filled yet.
    #[must_use]
    pub const fn free(self) -> u64 {
        self.free
    }

    /// Those, and the ones that are filled.
    #[must_use]
    pub const fn total(self) -> u64 {
        self.total
    }

    /// How many bytes are missing until so many hundredths are free.
    #[must_use]
    pub const fn lacks(self, hundredths: u64) -> u64 {
        let least = self.total.div_ceil(100).saturating_mul(hundredths);
        least.saturating_sub(self.free)
    }
}

#[cfg(test)]
mod tests {
    use super::Room;

    #[test]
    fn a_unix_tells_the_room_of_a_disk() {
        let room = Room::of(&std::env::temp_dir());
        assert_eq!(room.is_some(), cfg!(unix));
        assert!(room.is_none_or(|room| room.total() > 1 << 20 && room.free() <= room.total()));
        assert_eq!(Room::of(std::path::Path::new("/no/such/directory")), None);
    }

    #[test]
    fn a_disk_lacks_what_is_missing_until_enough_is_free() {
        assert_eq!(Room::new(100, 1_000).lacks(10), 0);
        assert_eq!(Room::new(99, 1_000).lacks(10), 1);
        assert_eq!(Room::new(0, 1_001).lacks(10), 110, "never less");
        assert_eq!(Room::new(99, 1_000).free(), 99);
    }
}
