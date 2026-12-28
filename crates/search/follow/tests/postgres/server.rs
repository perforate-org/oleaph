//! A `PostgreSQL` of a test's own.

use std::ffi::OsStr;
use std::fs::Permissions;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, chown};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU16, Ordering};

use tempfile::TempDir;

/// Who owns the databases of the test: root may not.
const OWNER: &str = "/var/lib/postgresql";

/// Keeps the ports of the servers of one process apart.
static SERVERS: AtomicU16 = AtomicU16::new(0);

/// Stops the server of the directory `$2`, by the program `$1`, and removes it,
/// once the test is done with it or was killed: only then the input ends.
const KEEPER: &str = "read -r _; \"$1\" -D \"$2/data\" -m immediate stop; rm -rf \"$2\"";

/// A server, which stops as it drops, and as the test is killed.
pub(crate) struct Server {
    dir: TempDir,
    bin: PathBuf,
    port: u16,
    keeper: Option<Child>,
}

/// Where the programs of the newest `PostgreSQL` are, if it is installed.
/// `PG_BIN` says so where it is not found.
fn installed() -> Option<PathBuf> {
    if let Some(named) = std::env::var_os("PG_BIN") {
        return Some(named.into());
    }
    let versions = std::fs::read_dir("/usr/lib/postgresql").ok()?;
    let versions = versions.filter_map(|entry| {
        entry
            .ok()?
            .file_name()
            .into_string()
            .ok()?
            .parse::<u32>()
            .ok()
    });
    let bin = Path::new("/usr/lib/postgresql").join(versions.max()?.to_string());
    Some(bin.join("bin"))
}

impl Server {
    /// One whose settings are `settings` besides what it needs, or none
    /// where `PostgreSQL` is not installed; in CI it has to be.
    #[expect(clippy::print_stderr, reason = "tells why nothing was tested")]
    pub(crate) fn start(settings: &str) -> Option<Self> {
        let Some(bin) = installed() else {
            assert!(std::env::var_os("CI").is_none(), "CI has PostgreSQL");
            eprintln!("skipped: PostgreSQL is not installed; PG_BIN names where it is");
            return None;
        };
        let dir = tempfile::Builder::new()
            .prefix("follow")
            .tempdir_in("/tmp")
            .unwrap();
        let count = SERVERS.fetch_add(1, Ordering::Relaxed);
        let process = u16::try_from(std::process::id() % 1500).unwrap();
        let port = process
            .saturating_mul(10)
            .saturating_add(count % 10)
            .saturating_add(12_000);
        let mut server = Self {
            dir,
            bin,
            port,
            keeper: None,
        };
        if let Some(owner) = Self::owner() {
            chown(server.dir.path(), Some(owner), None).unwrap();
        }
        server.keeper = Some(server.kept());
        server.run(
            "initdb",
            [
                "-D",
                &server.data(),
                "-U",
                "owner",
                "-A",
                "trust",
                "--no-sync",
            ],
        );
        let settings = format!(
            "port = {port}\nlisten_addresses = '127.0.0.1'\nunix_socket_directories = '{}'\n\
             wal_level = logical\nfsync = off\nautovacuum = off\n{settings}\n",
            server.dir.path().display()
        );
        server.write("data/postgresql.auto.conf", &settings);
        server.resume();
        Some(server)
    }

    /// What stops it in the end. Whoever kills the test kills its group, which
    /// this is not of.
    fn kept(&self) -> Child {
        let mut command = Command::new("sh");
        let _same = command
            .args(["-c", KEEPER, "keeper"])
            .args([self.bin.join("pg_ctl").as_path(), self.dir.path()])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);
        if let Some(owner) = Self::owner() {
            let _owned = command.uid(owner).current_dir("/tmp");
        }
        command.spawn().unwrap()
    }

    /// Whom to run the server as: nobody else unless this is root.
    fn owner() -> Option<u32> {
        let own = std::fs::metadata("/proc/self").ok()?.uid();
        (own == 0).then(|| std::fs::metadata(OWNER).unwrap().uid())
    }

    fn data(&self) -> String {
        self.path("data").display().to_string()
    }

    pub(crate) fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// Writes a file of the server.
    pub(crate) fn write(&self, name: &str, text: &str) {
        let path = self.path(name);
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, Permissions::from_mode(0o600)).unwrap();
        if let Some(owner) = Self::owner() {
            chown(&path, Some(owner), None).unwrap();
        }
    }

    fn command<A: AsRef<OsStr>>(
        &self,
        program: &str,
        args: impl IntoIterator<Item = A>,
    ) -> Command {
        let mut command = Command::new(self.bin.join(program));
        let _same = command.args(args).current_dir("/tmp").stdin(Stdio::null());
        if let Some(owner) = Self::owner() {
            let _owned = command.uid(owner);
        }
        command
    }

    fn run<A: AsRef<OsStr>>(&self, program: &str, args: impl IntoIterator<Item = A>) {
        // The server would keep a pipe open.
        let log = std::fs::File::create(self.path("said")).unwrap();
        let mut command = self.command(program, args);
        let ended = command
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .status();
        let said = std::fs::read_to_string(self.path("said")).unwrap();
        assert!(ended.unwrap().success(), "{program}: {said}");
    }

    /// Starts it again.
    pub(crate) fn resume(&self) {
        let log = self.path("log").display().to_string();
        self.run("pg_ctl", ["-D", &self.data(), "-l", &log, "-w", "start"]);
    }

    /// Stops it as a crash does.
    pub(crate) fn crash(&self) {
        self.run(
            "pg_ctl",
            ["-D", &self.data(), "-m", "immediate", "-w", "stop"],
        );
    }

    /// The address by which `user` enters it.
    pub(crate) fn address(&self, user: &str) -> String {
        format!("postgres://{user}@127.0.0.1:{}/postgres", self.port)
    }

    /// A program that has it do `statements`, each by itself.
    pub(crate) fn asking(&self, statements: &str) -> Command {
        let port = self.port.to_string();
        let args = [
            "-X",
            "-q",
            "-A",
            "-t",
            "-h",
            "127.0.0.1",
            "-p",
            &port,
            "-U",
            "owner",
            "-d",
            "postgres",
        ];
        let mut command = self.command("psql", args);
        let statements = statements.split(";;");
        let _same = command.args(statements.flat_map(|statement| ["-c", statement]));
        command
    }

    /// A program that reads the log of `slot`, whose publication has its name.
    pub(crate) fn reading(&self, slot: &str) -> Command {
        let published = format!("publication_names={slot}");
        let address = self.address("owner");
        let mut command = self.command(
            "pg_recvlogical",
            [
                "--start",
                "--no-loop",
                "-d",
                &address,
                "-S",
                slot,
                "-o",
                "proto_version=1",
                "-o",
                &published,
                "-f",
                "/dev/null",
            ],
        );
        let _same = command.stderr(Stdio::null());
        command
    }

    /// Waits until `condition` holds.
    pub(crate) fn until(&self, condition: &str) {
        self.tell(&format!(
            "DO $$ BEGIN
                 FOR i IN 1..200 LOOP
                     EXIT WHEN {condition};
                     PERFORM pg_sleep(0.1);
                 END LOOP;
                 ASSERT {condition};
             END $$"
        ));
    }

    /// Has it do `statements`, parted by `;;`.
    pub(crate) fn tell(&self, statements: &str) {
        let _answer = self.ask(statements);
    }

    /// Has it do `statements`, parted by `;;`, which it has to, and tells
    /// what they answer.
    pub(crate) fn ask(&self, statements: &str) -> String {
        let Output {
            status,
            stdout,
            stderr,
        } = self.asking(statements).output().unwrap();
        let stderr = String::from_utf8_lossy(&stderr);
        assert!(status.success(), "{statements}: {stderr}");
        String::from_utf8(stdout).unwrap().trim_end().to_owned()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(mut keeper) = self.keeper.take() {
            drop(keeper.stdin.take());
            let _ended = keeper.wait();
        }
    }
}
