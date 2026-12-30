//! How far the logs of a space were read on each node, and which of the calls
//! there are new.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs;
use std::io::{self, ErrorKind, Write as _};
use std::path::Path;

use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};
use oleaph_consensus::NodeId;
use oleaph_logs::{Entry, Place};
use oleaph_otlp::{Call, Origin};
use oleaph_wal::disk;

use crate::args::looking::Source;
use crate::client::watch::question::News;

/// What the name of a file begins with that is not whole yet.
const TEMP_PREFIX: &str = ".place-";

/// How many calls are known by what tells them from others: a node may tell of
/// one so many later than the first that ran it.
const KNOWN: usize = 200_000;

/// How far the sources of a node were read.
type Places = BTreeMap<Source, Place>;

/// Someone who reads all that a space logs on, node by node.
#[derive(Debug)]
pub(super) struct Following {
    space: String,
    nodes: BTreeMap<NodeId, Places>,
    known: Known,
}

/// What `node` told that is new.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct New {
    /// The calls no node told of before.
    pub calls: Vec<Call>,
    /// How many it kept nothing of.
    pub lost: u64,
}

impl Following {
    /// One who goes on with the logs of `space` from where the file at `path`
    /// says, or from their start if there is none.
    pub(super) fn from(space: String, path: &Path) -> io::Result<Self> {
        let nodes = match fs::read(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => BTreeMap::new(),
            read => decode(&read?)
                .map_err(|error| io::Error::other(format!("{}: {error}", path.display())))?,
        };
        Ok(Self {
            space,
            nodes,
            known: Known::new(KNOWN),
        })
    }

    /// How far it is, for [`keep`].
    pub(super) fn written(&self) -> io::Result<Vec<u8>> {
        encode(&self.nodes)
    }

    /// How far each source was read on `node`.
    pub(super) fn places(&self, node: NodeId) -> Places {
        self.nodes.get(&node).cloned().unwrap_or_default()
    }

    /// Takes in the `news` of `node`, and goes on from where they end.
    pub(super) fn take(&mut self, node: NodeId, news: News) -> New {
        let mut new = New::default();
        for (source, later) in news {
            let (found, place) = later.into_parts();
            new.lost = new.lost.saturating_add(found.dropped());
            let named = source.to_string();
            let origin = Origin::new((self.space.clone(), named.clone()), node.to_string());
            let of = (self.space.as_str(), named.as_str());
            let calls = found.into_entries().into_iter().filter_map(|entry| {
                let uid = self.known.uid(node, of, &entry)?;
                Some(Call::new(origin.clone(), uid, entry))
            });
            new.calls.extend(calls);
            let _before = self.nodes.entry(node).or_default().insert(source, place);
        }
        new
    }
}

/// Keeps how far one is, as it is `written`, in the file at `path`, in `dir`.
pub(super) fn keep(written: &[u8], dir: &Path, path: &Path) -> io::Result<()> {
    disk::replace(dir, path, TEMP_PREFIX, |file| file.write_all(written))
}

/// `count u32`, then for each node `id u64 | count u32` and for each source
/// `bytes(source) | place`, then the hash of all that.
fn encode(nodes: &BTreeMap<NodeId, Places>) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    put_count(&mut out, nodes.len())?;
    for (node, places) in nodes {
        out.extend_from_slice(&node.get().to_le_bytes());
        put_count(&mut out, places.len())?;
        for (source, place) in places {
            put_bytes(&mut out, source.to_string().as_bytes())?;
            place.encode(&mut out);
        }
    }
    let hash = blake3::hash(&out);
    out.extend_from_slice(hash.as_bytes());
    Ok(out)
}

/// Reads what [`encode`] wrote.
fn decode(bytes: &[u8]) -> Result<BTreeMap<NodeId, Places>, DecodeError> {
    let (bytes, hash) = bytes
        .split_last_chunk::<{ blake3::OUT_LEN }>()
        .ok_or(DecodeError::Invalid)?;
    if blake3::hash(bytes) != blake3::Hash::from_bytes(*hash) {
        return Err(DecodeError::Invalid);
    }
    let mut reader = Reader::new(bytes);
    let mut nodes = BTreeMap::new();
    for _ in 0..reader.read::<u32>()? {
        let node = NodeId::new(reader.read()?);
        let mut places = Places::new();
        for _ in 0..reader.read::<u32>()? {
            let name = std::str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
            let source = name.parse().map_err(|_| DecodeError::Invalid)?;
            let _none = places.insert(source, Place::decode(&mut reader)?);
        }
        let _none = nodes.insert(node, places);
    }
    reader.finish()?;
    Ok(nodes)
}

/// What tells a call from the others.
type Uid = [u8; 16];

/// The calls that were told of last, and the nodes that told of each: every
/// member of a committee runs one, and tells of it.
#[derive(Debug)]
struct Known {
    most: usize,
    nodes: HashMap<Uid, BTreeSet<NodeId>>,
    /// From the first to the last.
    order: VecDeque<Uid>,
}

impl Known {
    fn new(most: usize) -> Self {
        Self {
            most,
            nodes: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    /// What tells `entry`, of a space and the source that logged it, from the
    /// others, unless another node than `node` told of it before.
    fn uid(&mut self, node: NodeId, of: (&str, &str), entry: &Entry) -> Option<String> {
        let mut before = 0_u64;
        // A node that ran two calls alike tells of both.
        let uid = loop {
            let uid = uid(of, entry, before);
            match self.nodes.get_mut(&uid) {
                Some(nodes) if nodes.contains(&node) => before = before.checked_add(1)?,
                Some(nodes) => {
                    let _new = nodes.insert(node);
                    return None;
                }
                None => break uid,
            }
        };
        let _none = self.nodes.insert(uid, BTreeSet::from([node]));
        self.order.push_back(uid);
        if self.order.len() > self.most
            && let Some(first) = self.order.pop_front()
        {
            let _nodes = self.nodes.remove(&first);
        }
        let digits = uid.iter().map(|byte| format!("{byte:02x}"));
        Some(digits.collect())
    }
}

/// What tells `entry`, with so many alike `before` it, from the others.
fn uid((space, source): (&str, &str), entry: &Entry, before: u64) -> Uid {
    let mut hasher = blake3::Hasher::new_derive_key("oleaph 2026-12 a call that was logged");
    let said = entry.to_string();
    let parts = [
        space.as_bytes(),
        source.as_bytes(),
        said.as_bytes(),
        &entry.at().millis().to_le_bytes(),
        &before.to_le_bytes(),
    ];
    for part in parts {
        let length = u64::try_from(part.len()).unwrap_or(u64::MAX);
        let _hasher = hasher.update(&length.to_le_bytes()).update(part);
    }
    let mut uid = Uid::default();
    hasher.finalize_xof().fill(&mut uid);
    uid
}

#[cfg(test)]
pub(super) mod tests {
    use oleaph_codec::{Reader, put_count};
    use oleaph_consensus::NodeId;
    use oleaph_logs::{Entry, Later, Lines, Moment, Outcome, Place, Trigger, Work};

    use super::{Following, Known, New, decode, encode, keep};
    use crate::client::watch::question::News;

    fn entry(millis: u64) -> Entry {
        let work = Work::new([1; 32], Trigger::Http, "/");
        let at = Moment::from_millis(millis);
        Entry::new(at, work, Outcome::Answered(200), Lines::NONE)
    }

    fn place(begun: u8) -> Place {
        let mut bytes = [0; 20];
        bytes[0] = begun;
        Place::decode(&mut Reader::new(&bytes)).unwrap()
    }

    /// What a node tells of the calls of `source` that began at `millis`, up
    /// to the place `end`, and of so many that were `lost`.
    pub(in super::super) fn news(source: &str, millis: &[u64], (end, lost): (u8, u64)) -> News {
        let mut bytes = Vec::new();
        place(end).encode(&mut bytes);
        // What `Found` writes: how many were passed over, then the entries.
        bytes.extend(lost.to_le_bytes());
        put_count(&mut bytes, millis.len()).unwrap();
        for at in millis {
            entry(*at).encode(&mut bytes).unwrap();
        }
        let later = Later::decode(&mut Reader::new(&bytes)).unwrap();
        vec![(source.parse().unwrap(), later)]
    }

    #[test]
    fn it_goes_on_from_where_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mine");
        let open = || Following::from("games".to_owned(), &path);
        let mut following = open().unwrap();
        let (one, two) = (NodeId::new(1), NodeId::new(2));
        assert!(following.places(one).is_empty());
        let count = |new: &New| new.calls.len();
        assert_eq!(
            count(&following.take(one, news("shop", &[1, 2], (3, 0)))),
            2
        );
        assert_eq!(
            count(&following.take(two, news("@database", &[], (4, 0)))),
            0
        );
        keep(&following.written().unwrap(), dir.path(), &path).unwrap();
        let again = open().unwrap();
        for node in [one, two, NodeId::new(3)] {
            assert_eq!(again.places(node), following.places(node));
        }
        assert_eq!(again.places(one)[&"shop".parse().unwrap()], place(3));

        let kept = std::fs::read(&path).unwrap();
        for at in [0, kept.len() - 1] {
            let mut torn = kept.clone();
            torn[at] ^= 1;
            std::fs::write(&path, torn).unwrap();
            assert!(open().is_err(), "{at}");
        }
        assert!(Following::from("games".to_owned(), dir.path()).is_err());
        assert!(decode(&[]).is_err());
        assert_eq!(decode(&encode(&following.nodes).unwrap()).unwrap().len(), 2);
    }

    #[test]
    fn what_several_nodes_ran_is_new_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mine");
        let mut following = Following::from("games".to_owned(), &path).unwrap();
        let mut count = |node, source: &str, millis: &[u64]| {
            let new = following.take(NodeId::new(node), news(source, millis, (1, 0)));
            new.calls.len()
        };
        assert_eq!(count(1, "shop", &[5, 5, 6]), 3, "a node may run two alike");
        assert_eq!(count(2, "shop", &[5, 6, 7]), 1);
        assert_eq!(count(2, "shop", &[5]), 0);
        assert_eq!(count(2, "shop", &[5]), 1, "a third one");
        assert_eq!(count(2, "other", &[5]), 1);
    }

    #[test]
    fn only_the_last_are_known() {
        let mut known = Known::new(2);
        let mut uid =
            |node, millis| known.uid(NodeId::new(node), ("games", "shop"), &entry(millis));
        let first = uid(1, 1).unwrap();
        assert_eq!(first.len(), 32);
        assert_ne!(uid(1, 2), Some(first.clone()));
        assert_eq!(uid(2, 1), None);
        assert!(uid(1, 3).is_some());
        assert_eq!(uid(3, 1), Some(first), "it was forgotten");
        assert_eq!(uid(2, 3), None);
        let other = known.uid(NodeId::new(1), ("games", "other"), &entry(3));
        assert!(other.is_some());
        assert_eq!((known.nodes.len(), known.order.len()), (2, 2));
    }
}
