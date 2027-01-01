//! Four nodes that decide a Byzantine fault tolerant shard together.

use std::path::Path;

use super::super::{client, member_line};
use super::{Console, key_of, own_addr};

/// The members of a committee of four: each keeps its keys in a directory
/// of its own, and its charter there too.
pub(in super::super) struct Four {
    homes: [tempfile::TempDir; 4],
    listens: [String; 4],
}

impl Four {
    pub(in super::super) fn new() -> Self {
        Self {
            homes: std::array::from_fn(|_| tempfile::tempdir().unwrap()),
            listens: std::array::from_fn(|_| own_addr()),
        }
    }

    /// The path of `name` in the directory of each.
    pub(in super::super) fn each(&self, name: &str) -> [String; 4] {
        let path = |home: &tempfile::TempDir| home.path().join(name).to_str().unwrap().to_owned();
        self.homes.each_ref().map(path)
    }

    /// The directory of each.
    pub(in super::super) fn homes(&self) -> impl Iterator<Item = &Path> {
        self.homes.iter().map(tempfile::TempDir::path)
    }

    fn seats(&self) -> impl Iterator<Item = (u64, &Path, &String)> {
        let seats = self.homes.iter().zip(&self.listens);
        (1..)
            .zip(seats)
            .map(|(id, (home, listen))| (id, home.path(), listen))
    }

    /// Starts them all by the charter that begins with `lines`, each told
    /// what `more` says for it, and trusting the client of `client_key`. Each
    /// makes a cluster of its own.
    pub(in super::super) fn start(
        &self,
        lines: &str,
        client_key: &str,
        more: [Vec<&str>; 4],
    ) -> Vec<Console> {
        self.run(
            lines,
            client_key,
            more.map(|told| [&["--found"], &*told].concat()),
        )
    }

    /// The same, where the first makes the cluster that the others are to be
    /// [added](Self::add_to) to.
    pub(in super::super) fn start_together(
        &self,
        lines: &str,
        client_key: &str,
        more: &[&str],
    ) -> Vec<Console> {
        let peers = self.peers();
        let joins: Vec<_> = peers.iter().flat_map(|peer| ["--peer", peer]).collect();
        let joins = [&joins, more].concat();
        let founds = [&["--found"], more].concat();
        self.run(
            lines,
            client_key,
            [founds, joins.clone(), joins.clone(), joins],
        )
    }

    /// Adds the others to the cluster of the `first`.
    pub(in super::super) fn add_to(&self, first: &mut Console) {
        for (id, home, listen) in self.seats().skip(1) {
            first.adds(id, listen, &key_of(home));
        }
    }

    fn run(&self, lines: &str, client_key: &str, more: [Vec<&str>; 4]) -> Vec<Console> {
        let members = self.seats().map(|(id, home, listen)| {
            member_line(
                home,
                shard_of(lines),
                listen,
                (id, &format!("operator-{id}")),
            )
        });
        let charter = format!("{lines}{}", members.collect::<String>());
        let paths = self.each("charter");
        let seats = self.seats().zip(&paths).zip(more);
        seats
            .map(|(((id, home, listen), path), told)| {
                std::fs::write(path, &charter).unwrap();
                let id = id.to_string();
                let run = ["--id", &id, "--listen", listen, "--client", client_key];
                let run = [&run[..], &["--bft", path], &told].concat();
                Console::start(&run, home)
            })
            .collect()
    }

    /// Where each is reached, as `--peer` says so.
    pub(in super::super) fn peers(&self) -> Vec<String> {
        let peer =
            |(id, home, listen): (u64, &Path, &String)| format!("{id}={listen},{}", key_of(home));
        self.seats().map(peer).collect()
    }

    /// What a client with the keys in `keys` gets for `args` on the
    /// space `name`.
    pub(in super::super) fn ask(&self, keys: &Path, name: &str, args: &[&str]) -> String {
        let [charter, ..] = self.each("charter");
        let peers = self.peers();
        let peers = peers.iter().flat_map(|peer| ["--peer", peer.as_str()]);
        let joins = ["--dir", keys.to_str().unwrap(), "--charter", &charter];
        let joins = joins.into_iter().chain(peers);
        let args = ["--space", name].into_iter().chain(args.iter().copied());
        let (done, shown) = client(&joins.chain(args).collect::<Vec<_>>());
        assert!(done, "{shown}");
        shown.lines().next().unwrap_or_default().to_owned()
    }
}

/// The shard that the lines of a charter, which say so first, name.
pub(in super::super) fn shard_of(lines: &str) -> u64 {
    let id = lines.split_whitespace().nth(1);
    id.and_then(|id| id.parse().ok())
        .unwrap_or_else(|| panic!("names a shard: {lines}"))
}
