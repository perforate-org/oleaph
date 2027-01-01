//! The charters a client starts from: whom it believes about Byzantine
//! fault tolerant spaces.
//!
//! A region meta tells a client which spaces there are, but no
//! committee signed what it says, so a client takes nothing about a
//! Byzantine fault tolerant space from it. It is given the
//! space's [charter](crate::charter), or the global registry's, and
//! follows the committee from there as it changes. What it follows a
//! shard to it keeps in its directory, so that a later one goes on from
//! there: the members of old committees may be gone by then, and their
//! keys in other hands.
//!
//! The file for a shard, `anchors/<shard>`, holds a magic, a version, the
//! domain the charter's first committee signs in, and where the shard
//! stands, as the registry keeps it. A file another charter of the same
//! shard left, or one that does not read, is passed over.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oleaph_bft::Domain;
use oleaph_client::{Client, Reach, Time};
use oleaph_meta::SpaceName;
use oleaph_meta::global::Standing;
use oleaph_meta::tenants::Naming;
use oleaph_shard::{ShardId, SpaceId};

use crate::Error;
use oleaph_charter::{Charter, Keeps};

/// What a kept anchor starts with: a magic, and the format's version.
const HEADER: &[u8] = b"OLAN\x01";

/// The charters a client starts from, and where it keeps how far it
/// followed the shards they charter.
#[derive(Debug, Clone)]
pub struct Anchors {
    /// Where it keeps that, if anywhere.
    dir: Option<PathBuf>,
    charters: Arc<[Anchor]>,
}

/// What a charter tells a client.
#[derive(Debug, Clone)]
struct Anchor {
    shard: ShardId,
    leads: Leads,
    first: Standing,
}

/// What a client finds in a chartered shard.
#[derive(Debug, Clone)]
enum Leads {
    /// The global registry, which leads to other spaces by name.
    Names,
    /// Every key of a space, which goes by a name.
    Keys(SpaceId, SpaceName),
    /// The directory of the spaces that share shards, by the names it gives
    /// them so.
    Tenants(Naming),
    /// Spaces that the directory leads to.
    Shared,
}

impl Anchor {
    /// What `charter` tells a client, if it charters the registry, the
    /// directory of the spaces that share shards or a shard they share,
    /// or names a space.
    fn of(charter: &Charter) -> Option<Self> {
        let leads = match charter.keeps() {
            Keeps::Registry => Leads::Names,
            Keeps::Directory(tenants) => Leads::Tenants(tenants.naming()),
            Keeps::Shared(_) => Leads::Shared,
            Keeps::Data | _ => {
                let (space, name) = charter.space()?;
                Leads::Keys(*space, name.clone())
            }
        };
        Some(Self {
            shard: charter.shard(),
            leads,
            first: charter.standing(),
        })
    }

    /// The domain the first committee signs in: what tells this charter
    /// from another of the same shard.
    const fn domain(&self) -> Domain {
        self.first.vouchers().domain()
    }

    /// The file it is kept in, in `dir`.
    fn file(&self, dir: &Path) -> PathBuf {
        dir.join(self.shard.get().to_string())
    }

    /// Where the shard stands: as kept in `dir`, if a client followed it
    /// from this charter before, or else as the charter says.
    fn standing(&self, dir: Option<&Path>) -> Standing {
        dir.and_then(|dir| fs::read(self.file(dir)).ok())
            .and_then(|bytes| {
                let kept = bytes
                    .strip_prefix(HEADER)?
                    .strip_prefix(self.domain().as_bytes().as_slice())?;
                Standing::from_bytes(kept).ok()
            })
            .unwrap_or_else(|| self.first.clone())
    }

    /// `client`, believing the shard's committee, from where the one kept
    /// in `dir` got to.
    fn give<R: Reach, T: Time>(&self, client: Client<R, T>, dir: Option<&Path>) -> Client<R, T> {
        let standing = self.standing(dir);
        match &self.leads {
            Leads::Names => client.finding(self.shard, standing),
            Leads::Tenants(naming) => client.listing((self.shard, *naming), standing),
            Leads::Shared => client.sharing(self.shard, standing),
            Leads::Keys(space, name) => client.anchored(name, (*space, self.shard), standing),
        }
    }

    /// Keeps in `dir` where the shard stands by `standings`, if that is
    /// not where a client would start from already.
    fn keep(&self, dir: &Path, standings: &BTreeMap<ShardId, Standing>) -> io::Result<()> {
        let on = standings.get(&self.shard);
        let Some(standing) = on.filter(|standing| **standing != self.standing(Some(dir))) else {
            return Ok(());
        };
        let bytes = [HEADER, self.domain().as_bytes(), &standing.to_bytes()].concat();
        fs::create_dir_all(dir)?;
        let kept = self.file(dir);
        let partial = kept.with_extension("partial");
        fs::write(&partial, bytes)?;
        fs::rename(partial, kept)
    }
}

impl Anchors {
    /// The charters in `files`, each of a shard that keeps the global
    /// registry, the directory of the spaces that share shards, or
    /// spaces, and those of `kept`, which a node keeps,
    /// that lead a client somewhere: a node may keep a shard that no
    /// client is routed to. For a client that keeps its own files in
    /// `dir`: without one it starts from the charters each time.
    ///
    /// # Errors
    ///
    /// When a charter cannot be read, or leads a client nowhere.
    pub fn read(dir: Option<&Path>, files: &[PathBuf], kept: &[Charter]) -> Result<Self, Error> {
        let named = files.iter().map(|file| {
            Anchor::of(&Charter::read(file)?).ok_or_else(|| Error::Aimless(file.clone()))
        });
        let kept = kept.iter().filter_map(Anchor::of).map(Ok);
        let charters = named.chain(kept).collect::<Result<_, _>>()?;
        Ok(Self {
            dir: dir.map(|dir| dir.join("anchors")),
            charters,
        })
    }

    /// Those of `texts`, each a charter that leads a client somewhere. Such a
    /// client keeps no files: it starts from the charters each time.
    ///
    /// # Errors
    ///
    /// As [`Self::read`]: the charters go by their places, from `charter 1` on.
    pub fn parse(texts: &[String]) -> Result<Self, Error> {
        let charters = (1_u32..).zip(texts).map(|(place, text)| {
            let path = PathBuf::from(format!("charter {place}"));
            let charter = Charter::parse(text);
            let charter = charter.map_err(|error| oleaph_charter::Error::Charter {
                path: path.clone(),
                error,
            })?;
            Anchor::of(&charter).ok_or(Error::Aimless(path))
        });
        Ok(Self {
            dir: None,
            charters: charters.collect::<Result<_, _>>()?,
        })
    }

    /// Whether there are none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.charters.is_empty()
    }

    /// `client`, starting from the charters, or from where a client before
    /// it followed them to.
    #[must_use]
    pub fn give<R: Reach, T: Time>(&self, client: Client<R, T>) -> Client<R, T> {
        self.charters.iter().fold(client, |client, anchor| {
            anchor.give(client, self.dir.as_deref())
        })
    }

    /// Has `client` follow each chartered shard on, and keeps where it got
    /// to for the clients after it.
    ///
    /// # Errors
    ///
    /// When a file cannot be written.
    pub async fn follow<R: Reach, T: Time>(&self, client: &Client<R, T>) -> io::Result<()> {
        let _heard = client.follow_on().await;
        let Some(dir) = &self.dir else {
            return Ok(());
        };
        let standings = client.standings();
        self.charters
            .iter()
            .try_for_each(|anchor| anchor.keep(dir, &standings))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::future::Future;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use oleaph_bft::{Epoch, Vouchers};
    use oleaph_client::{Client, Reach, Reply, Request, Time};
    use oleaph_consensus::{NodeId, Peer};
    use oleaph_crypto::{KeyPurpose, NodeSecret};
    use oleaph_meta::global::Standing;
    use oleaph_shard::{ShardId, SpaceId};
    use oleaph_storage::Deadline;

    use super::Anchors;
    use crate::Error;
    use oleaph_charter::Charter;

    /// A network on which no one answers.
    #[derive(Debug)]
    struct Silent;

    impl Reach for Silent {
        async fn reach(
            &self,
            _node: NodeId,
            _peer: &Peer,
            _request: &Request,
        ) -> io::Result<Reply> {
            Err(io::Error::other("silent"))
        }
    }

    /// A clock that never waits.
    #[derive(Debug)]
    struct Still;

    impl Time for Still {
        fn now(&self) -> Deadline {
            Deadline::from_millis(1)
        }

        async fn pause(&self, _length: Duration) {}

        async fn within<F>(&self, _limit: Duration, future: F) -> Option<F::Output>
        where
            F: Future + Send,
            F::Output: Send,
        {
            Some(future.await)
        }
    }

    /// A charter of shard 40, with `lines`, whose one member is node `id`.
    fn charter(id: u8, lines: &str) -> String {
        let secret = NodeSecret::from_seed([id; 32]);
        let transport = secret.public_key(KeyPurpose::Transport);
        let consensus = secret.public_key(KeyPurpose::Enrolment);
        format!("shard 40\n{lines}\nmember {id} 127.0.0.1:7001 {transport} {consensus} alice\n")
    }

    /// `text`, in the file `name` of `dir`.
    fn written(dir: &Path, name: &str, text: &str) -> PathBuf {
        let file = dir.join(name);
        std::fs::write(&file, text).unwrap();
        file
    }

    /// A client of no one, given `anchors`.
    fn given(anchors: &Anchors) -> Client<Silent, Still> {
        anchors.give(Client::new(Silent, Still, BTreeMap::new(), 7))
    }

    /// Where a client given `anchors` believes shard 40 stands.
    fn standing(anchors: &Anchors) -> Option<Standing> {
        given(anchors).standings().remove(&ShardId::new(40))
    }

    #[test]
    fn a_client_without_files_starts_from_the_charters_it_is_told() {
        let text = charter(1, "space 7 ledger");
        let anchors = Anchors::parse(std::slice::from_ref(&text)).unwrap();
        let first = Charter::parse(&text).unwrap().standing();
        assert_eq!(standing(&anchors), Some(first), "by the charter");
        assert!(Anchors::parse(&[]).unwrap().is_empty(), "none");

        let bad = Anchors::parse(&[text, "junk".to_owned()]).unwrap_err();
        let told = bad.to_string();
        assert!(told.contains("charter 2"), "{told}");
        let aimless = Anchors::parse(&[charter(1, "")]).unwrap_err();
        assert!(matches!(aimless, Error::Aimless(_)), "{aimless}");
    }

    #[tokio::test]
    async fn a_client_starts_from_where_the_one_before_it_got_to() {
        let dir = tempfile::tempdir().unwrap();
        let text = charter(1, "space 7 ledger");
        let ledger = written(dir.path(), "ledger", &text);
        let anchors = Anchors::read(Some(dir.path()), &[ledger], &[]).unwrap();
        assert!(!anchors.is_empty(), "one");
        let first = Charter::parse(&text).unwrap().standing();
        assert_eq!(standing(&anchors), Some(first.clone()), "by the charter");
        let client = given(&anchors);
        assert_eq!(
            client.space(&"ledger".parse().unwrap()),
            Some(SpaceId::new(7)),
            "by its name"
        );
        let kept = dir.path().join("anchors").join("40");
        anchors.follow(&client).await.unwrap();
        assert!(!kept.exists(), "no further than the charter");

        let (committee, domain) = (first.vouchers().committee(), first.vouchers().domain());
        let vouchers = Vouchers::new(Epoch::new(3), committee.clone(), domain);
        let on = Standing::new(vouchers, first.peers().clone());
        let at = (SpaceId::new(7), ShardId::new(40));
        let client = client.anchored(&"ledger".parse().unwrap(), at, on.clone());
        anchors.follow(&client).await.unwrap();
        assert_eq!(standing(&anchors), Some(on.clone()), "where it got to");

        // Another charter of the shard's id starts where it says itself.
        let other = charter(2, "space 7 ledger");
        let elsewhere = written(dir.path(), "other", &other);
        let others = Anchors::read(Some(dir.path()), &[elsewhere], &[]).unwrap();
        let theirs = Charter::parse(&other).unwrap().standing();
        assert_eq!(standing(&others), Some(theirs), "another charter");

        let mut cut = std::fs::read(&kept).unwrap();
        let _last = cut.pop();
        std::fs::write(&kept, cut).unwrap();
        assert_eq!(standing(&anchors), Some(first), "one cut short");
    }

    #[test]
    fn a_client_takes_only_charters_that_lead_somewhere() {
        let dir = tempfile::tempdir().unwrap();
        let bare = charter(1, "");
        let file = written(dir.path(), "bare", &bare);
        let refused = Anchors::read(Some(dir.path()), std::slice::from_ref(&file), &[]);
        assert!(
            matches!(refused, Err(Error::Aimless(at)) if at == file),
            "neither a space nor the registry"
        );
        let none = Anchors::read(Some(dir.path()), &[], &[]).unwrap();
        assert!(none.is_empty(), "none");
        // A node keeps the shard of a charter no client is routed to.
        let kept = [
            Charter::parse(&bare).unwrap(),
            Charter::parse(&charter(1, "registry")).unwrap(),
        ];
        let anchors = Anchors::read(Some(dir.path()), &[], &kept).unwrap();
        assert!(!anchors.is_empty(), "the registry's");
        assert_eq!(standing(&anchors), Some(kept[1].standing()), "to find in");
    }
}
