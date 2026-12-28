//! How much memory this node may use.

/// How many bytes of memory there are for it: all that the machine has, or
/// what whoever runs the node limits it to, if that is less. `None` when
/// the system does not say.
pub(crate) fn usable() -> Option<u64> {
    system::usable()
}

/// On Linux, `/proc` tells the machine's memory, and the control groups that
/// the node is in, as a container or a service is, may each have a limit.
#[cfg(target_os = "linux")]
mod system {
    use std::fs::read_to_string;
    use std::path::Path;

    pub(super) fn usable() -> Option<u64> {
        let machine = total(&read_to_string("/proc/meminfo").ok()?)?;
        let groups = read_to_string("/proc/self/cgroup").unwrap_or_default();
        let limit = limit(&groups, Path::new("/sys/fs/cgroup"));
        Some(limit.map_or(machine, |limit| limit.min(machine)))
    }

    /// The bytes that `meminfo` says there are in all.
    fn total(meminfo: &str) -> Option<u64> {
        let line = meminfo.lines().find_map(|l| l.strip_prefix("MemTotal:"))?;
        let kib: u64 = line.trim().strip_suffix("kB")?.trim_end().parse().ok()?;
        kib.checked_mul(1024)
    }

    /// The least limit of the `groups`, as `/proc/self/cgroup` lists them,
    /// and of those they are in, whose files are below `mount`: both
    /// versions of control groups may be there.
    fn limit(groups: &str, mount: &Path) -> Option<u64> {
        let limits = groups.lines().flat_map(|line| {
            let mut parts = line.splitn(3, ':').skip(1);
            let controllers = parts.next().unwrap_or_default();
            let (root, file) = match controllers {
                "" => (mount.to_path_buf(), "memory.max"),
                _ => (mount.join("memory"), "memory.limit_in_bytes"),
            };
            let is_its = controllers.is_empty() || controllers.split(',').any(|c| c == "memory");
            let own = Path::new(parts.next().unwrap_or_default());
            let above = own.ancestors().filter(move |_| is_its);
            above.filter_map(move |group| {
                let group = root.join(group.strip_prefix("/").ok()?);
                // One without a limit says `max`.
                let limit = read_to_string(group.join(file)).ok()?;
                limit.trim().parse::<u64>().ok()
            })
        });
        limits.min()
    }

    #[cfg(test)]
    mod tests {
        use std::fs::{create_dir_all, write};

        use super::{limit, total, usable};

        #[test]
        fn a_machine_says_how_much_memory_it_has() {
            let meminfo = "MemTotal:       16316412 kB\nMemFree:         1000 kB\n";
            assert_eq!(total(meminfo), Some(16_316_412 * 1024));
            assert_eq!(total("MemFree: 1000 kB\n"), None);
            assert!(usable().is_some_and(|bytes| bytes > 1 << 20));
            assert_eq!(super::super::usable(), usable());
        }

        #[test]
        fn the_least_limit_of_the_groups_above_holds() {
            let mount = tempfile::tempdir().unwrap();
            let mount = mount.path();
            let limits = |group: &str, file: &str, says: &str| {
                create_dir_all(mount.join(group)).unwrap();
                write(mount.join(group).join(file), says).unwrap();
            };
            assert_eq!(limit("0::/a/b\n", mount), None, "it says nothing");
            limits("a/b", "memory.max", "max\n");
            assert_eq!(limit("0::/a/b\n", mount), None, "it has none");
            limits("a", "memory.max", "5000\n");
            limits("a/c", "memory.max", "6000\n");
            assert_eq!(limit("0::/a/b\n", mount), Some(5000), "above");
            assert_eq!(limit("0::/a/c\n", mount), Some(5000), "both");
            assert_eq!(limit("0::/\n", mount), None, "not in it");
            limits("memory/d", "memory.limit_in_bytes", "4000\n");
            let first = "3:cpu,memory:/d\n2:pids:/d\n0::/a\n";
            assert_eq!(limit(first, mount), Some(4000), "of either version");
            assert_eq!(limit("2:pids:/d\n", mount), None, "of something else");
        }
    }
}

/// Elsewhere, what the machine has.
#[cfg(not(target_os = "linux"))]
mod system {
    use std::num::NonZeroU64;

    use sysinfo::{MemoryRefreshKind, RefreshKind, System};

    pub(super) fn usable() -> Option<u64> {
        let memory = MemoryRefreshKind::nothing().with_ram();
        let system = System::new_with_specifics(RefreshKind::nothing().with_memory(memory));
        NonZeroU64::new(system.total_memory()).map(NonZeroU64::get)
    }
}
