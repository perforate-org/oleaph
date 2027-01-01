//! What is found of texts and vectors beside a replica, as it changes them.
#![expect(
    clippy::unwrap_used,
    reason = "test code: a failure should panic with context"
)]

use std::collections::BTreeMap;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use lara_graph::NodeLabel;
use leaph_gql::Value;
use oleaph_client::{Fit, Wording};
use oleaph_codec::Reader;
use oleaph_crypto::NodeSecret;
use oleaph_data::{
    Beside, Likeness, NodeId, PropertyId, Reading, Record, Shape, Value as _, Worded, WordedAs,
};
use oleaph_feed::Followable;
use oleaph_gql::{Among, Criterion, IndexId, Look, Population, Scoring, Topic};
use oleaph_graph::{GlobalVertexId, Vgp};
use oleaph_index::{Embedded, Encoder, Index};
use oleaph_infer::{Digest, Embedder, ModelFile};
use oleaph_net::{Endpoint, Replica, Scoring as _, Server, Store, Told};
use oleaph_raft::{Member, Peer, Role, Settings};
use oleaph_shard::ShardId;
use oleaph_storage::{Deadline, Unsettled, WriteBatch};
use oleaph_words::Words;

const LOOPBACK: &str = "127.0.0.1:0";
/// The property that has the texts.
const SAYS: PropertyId = PropertyId::new(3);
/// The number of their index.
const SAID: u32 = 7;

const TEA: NodeId = NodeId::new(2, 1);
const COFFEE: NodeId = NodeId::new(900, 5);

/// Every partition.
const EVERYWHERE: RangeInclusive<Vgp> = Vgp::new(0)..=Vgp::new(Vgp::COUNT - 1);

fn vertex(node: NodeId) -> GlobalVertexId {
    let within = lara_graph::NodeId::new(node.index());
    GlobalVertexId::new(Vgp::new(node.partition()), within)
}

/// A node of its own cluster, which holds the first shard.
struct Alone {
    store: Store,
    peer: Peer,
    dir: tempfile::TempDir,
    _server: Server,
}

impl Alone {
    async fn start() -> Self {
        let member = Member::new(oleaph_raft::NodeId::new(1), NodeSecret::from_seed([1; 32]));
        let endpoint = Endpoint::bind(LOOPBACK.parse().unwrap(), member.secret(), BTreeMap::new());
        let endpoint = endpoint.unwrap();
        let peer = member.peer(endpoint.local_addr().unwrap());
        let dir = tempfile::tempdir().unwrap();
        let located = member.at(peer.addr());
        let transport = endpoint.transport();
        let store = Store::open(
            located,
            &dir.path().join("store"),
            Settings::default(),
            transport,
        );
        let store = store.unwrap();
        let server = endpoint.serve(store.inbox()).unwrap();
        let alone = Self {
            store,
            peer,
            dir,
            _server: server,
        };
        let me = (oleaph_raft::NodeId::new(1), alone.peer.clone());
        alone.store.found(vec![me]).unwrap();
        let replica = alone.replica().await;
        loop {
            let change = replica.changes();
            if replica.status().role() == Role::Leader {
                return alone;
            }
            change.await.unwrap();
        }
    }

    async fn replica(&self) -> Arc<Replica> {
        self.store.opened(ShardId::FIRST).await
    }

    fn words(&self) -> Words {
        Words::new(self.saved(), Encoder::Lexical)
    }

    fn saved(&self) -> PathBuf {
        self.dir.path().join("words")
    }
}

/// `batch`, where `node` says `text`, of which `index` has the words.
fn saying(batch: WriteBatch, index: u32, node: NodeId, text: &str) -> WriteBatch {
    let kept = Value::from(text).to_binary_bytes().unwrap();
    let record = Record::of([(SAYS, kept)]).unwrap();
    let (key, value) = entry(index, node);
    batch
        .put(Beside::<Record>::records().key(node), record.to_bytes())
        .put(key, value)
}

fn entry(index: u32, node: NodeId) -> (Vec<u8>, Vec<u8>) {
    told(index, node, &[1], &[])
}

/// The entry in `index` of `node`, which carries `labels` and has what is `beside`
/// its text.
fn told(
    index: u32,
    node: NodeId,
    labels: &[u16],
    beside: &[(PropertyId, Value)],
) -> (Vec<u8>, Vec<u8>) {
    let beside = beside.iter();
    let beside = beside.map(|(property, value)| (*property, value.to_binary_bytes().unwrap()));
    let told = WordedAs {
        reading: Reading::Words,
        property: SAYS,
        labels: labels.to_vec(),
        beside: beside.collect(),
    };
    (Worded { index, node }.key(), told.to_bytes())
}

async fn write(replica: &Replica, batch: WriteBatch) {
    let _written = replica.write(batch).await.unwrap();
}

/// Asks an index how well the texts of some vertices go with `sought`.
fn asking(index: u32, sought: &str, among: Among, counted: Population) -> Scoring {
    about(index, Topic::Words(sought.into()), among, counted)
}

/// Asks an index how well some vertices go with `topic`.
fn about(index: u32, topic: Topic, among: Among, counted: Population) -> Scoring {
    Scoring {
        looks: vec![Look {
            index: IndexId::new(index),
            topic,
        }],
        among,
        counted,
    }
}

/// `replica`, for words to follow.
fn held(replica: &Arc<Replica>) -> [Arc<dyn Followable>; 1] {
    [Arc::<Replica>::clone(replica)]
}

/// The clock of the shard of `replica`.
fn clock(replica: &Replica) -> Deadline {
    let mut clock = Deadline::ZERO;
    replica.look(&mut |state| clock = state.clock());
    clock
}

/// What `words` tells of `scoring` as of `moment`, where nothing more commits by now.
fn told_then(
    words: &Words,
    replica: &Replica,
    scoring: &Scoring,
    moment: Deadline,
) -> Result<Told, String> {
    let wording = Wording::new(scoring.clone(), vec![EVERYWHERE], moment);
    words.score(replica, &wording, clock(replica))
}

/// What `words` tells of `scoring` now.
fn told_now(words: &Words, replica: &Replica, scoring: &Scoring) -> Result<Told, String> {
    told_then(words, replica, scoring, clock(replica))
}

/// Asks for the `most` texts that go with `sought` best.
fn best(index: u32, sought: &str, most: u32) -> Scoring {
    asking(index, sought, Among::Best(most), Population::all())
}

/// How well those go with the topic of `scoring` now that `words` tells of.
fn fits(words: &Words, replica: &Replica, scoring: &Scoring) -> Vec<Fit> {
    fits_then(words, replica, scoring, clock(replica))
}

/// How well those went with it as of `moment`.
fn fits_then(words: &Words, replica: &Replica, scoring: &Scoring, moment: Deadline) -> Vec<Fit> {
    let told = told_then(words, replica, scoring, moment).unwrap();
    assert!(
        matches!(told, Told::Fits(_)),
        "it has read all, and one shard holds all: {told:?}"
    );
    if let Told::Fits(fits) = told {
        fits.each().concat()
    } else {
        Vec::new()
    }
}

/// The nodes that `words` finds of `index`, the best first.
fn found(words: &Words, replica: &Replica, index: u32, sought: &str) -> Vec<NodeId> {
    let best = best(index, sought, 10);
    let nodes = fits(words, replica, &best).into_iter().map(|fit| {
        let (vgp, node) = (fit.vertex().vgp(), fit.vertex().node());
        NodeId::new(vgp.get(), u32::try_from(node.index()).unwrap())
    });
    nodes.collect()
}

/// How many indexes are saved under `dir`, at whatever depth.
fn indexes(dir: &Path) -> usize {
    let shard = dir.join("0").join(ShardId::FIRST.get().to_string());
    std::fs::read_dir(shard).map_or(0, Iterator::count)
}

//= docs/queries.md#words-in-texts
//# A text counts as soon as it is written.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_text_is_found_as_soon_as_it_is_written_and_until_it_is_gone() {
    let alone = Alone::start().await;
    let replica = alone.replica().await;
    let words = alone.words();
    write(
        &replica,
        saying(WriteBatch::new(), SAID, TEA, "green tea and more tea"),
    )
    .await;
    let scored = |scoring: &Scoring| fits(&words, &replica, scoring);
    let best = |most| best(SAID, "tea", most);
    let unread = told_now(&words, &replica, &best(10)).unwrap();
    assert_eq!(unread, Told::Unread, "before any round");
    let held = held(&replica);
    words.keep_up(&held);
    assert_eq!(found(&words, &replica, SAID, "tea"), [TEA]);
    assert_eq!(found(&words, &replica, SAID + 1, "tea"), [], "another");

    // With no round since.
    write(
        &replica,
        saying(WriteBatch::new(), SAID, COFFEE, "42 coffees, no tea"),
    )
    .await;
    assert_eq!(found(&words, &replica, SAID, "tea"), [TEA, COFFEE]);
    assert_eq!(found(&words, &replica, SAID, "42 coffees"), [COFFEE]);
    assert_eq!(found(&words, &replica, SAID, r#""no tea""#), [COFFEE]);
    assert_eq!(found(&words, &replica, SAID, r#""tea no""#), []);
    let coffee = vertex(COFFEE);
    let vertices = Among::These(vec![coffee, vertex(NodeId::new(1, 1))]);
    let these = asking(SAID, "tea", vertices, Population::all());
    let these = scored(&these);
    assert!(matches!(these.as_slice(), [fit] if fit.vertex() == coffee && fit.score() > 0.0));
    assert_eq!(scored(&best(1)).len(), 1);

    write(
        &replica,
        saying(WriteBatch::new(), SAID, TEA, "\"only water\""),
    )
    .await;
    assert_eq!(found(&words, &replica, SAID, "tea"), [COFFEE], "it changed");
    write(&replica, WriteBatch::new().delete(entry(SAID, COFFEE).0)).await;
    assert_eq!(found(&words, &replica, SAID, "tea"), [], "it went");
    assert_eq!(found(&words, &replica, SAID, "water"), [TEA]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_was_saved_makes_up_for_what_changed_since() {
    let alone = Alone::start().await;
    let replica = alone.replica().await;
    let held = held(&replica);
    let batch = saying(WriteBatch::new(), SAID, TEA, "tea");
    write(&replica, saying(batch, SAID + 1, COFFEE, "coffee")).await;
    {
        let words = alone.words();
        words.keep_up(&held);
        words.tidy();
        words.save();
    }
    assert_eq!(indexes(&alone.saved()), 2);
    let later = saying(WriteBatch::new(), SAID, COFFEE, "tea too");
    let later = later.delete(entry(SAID, TEA).0);
    write(&replica, later.delete(entry(SAID + 1, COFFEE).0)).await;
    let words = alone.words();
    words.keep_up(&held);
    assert_eq!(found(&words, &replica, SAID, "tea"), [COFFEE]);
    assert_eq!(found(&words, &replica, SAID + 1, "coffee"), []);
    assert_eq!(indexes(&alone.saved()), 1, "the other has no text left");
    words.save();
    words.keep_up(&[]);
    assert!(!alone.saved().join("0").join("1").exists(), "it holds none");
    assert_eq!(indexes(&alone.saved()), 0);
}

/// The files of the index `index` that are saved under `dir`.
fn files(dir: &Path, index: u32) -> Vec<PathBuf> {
    let shard = dir.join("0").join(ShardId::FIRST.get().to_string());
    let files = std::fs::read_dir(shard.join(index.to_string())).unwrap();
    files.map(|file| file.unwrap().path()).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_the_rounds_left_is_merged_and_saved() {
    let alone = Alone::start().await;
    let replica = alone.replica().await;
    let words = alone.words();
    let held = held(&replica);
    for number in 1..=24 {
        let node = NodeId::new(number, 1);
        write(&replica, saying(WriteBatch::new(), SAID, node, "tea")).await;
        words.keep_up(&held);
        words.save();
    }
    let before = files(&alone.saved(), SAID).len();
    words.tidy();
    words.save();
    let after = files(&alone.saved(), SAID).len();
    assert!(after < before, "{after}, fewer than {before}");
    drop(words);
    let at = alone.saved().join("0/1").join(SAID.to_string());
    let index = Index::open(Encoder::Lexical, &at).unwrap();
    assert_eq!(index.len(), 24, "every text is saved");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_damaged_index_is_made_anew() {
    let alone = Alone::start().await;
    let replica = alone.replica().await;
    let words = alone.words();
    let held = held(&replica);
    write(&replica, saying(WriteBatch::new(), SAID, TEA, "tea")).await;
    write(&replica, saying(WriteBatch::new(), SAID, COFFEE, "coffee")).await;
    let damage = || {
        words.keep_up(&held);
        words.save();
        assert_eq!(found(&words, &replica, SAID, "tea"), [TEA]);
        for file in files(&alone.saved(), SAID) {
            let len = std::fs::metadata(&file).unwrap().len();
            std::fs::write(&file, vec![0xff; usize::try_from(len).unwrap()]).unwrap();
        }
    };
    damage();
    let best = best(SAID, "tea", 9);
    drop(told_now(&words, &replica, &best).unwrap_err());
    assert_eq!(told_now(&words, &replica, &best).unwrap(), Told::Unread);
    // Whoever writes finds it damaged too.
    damage();
    write(&replica, saying(WriteBatch::new(), SAID, COFFEE, "tea too")).await;
    words.keep_up(&held);
    words.keep_up(&held);
    assert_eq!(found(&words, &replica, SAID, "tea"), [TEA, COFFEE]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_text_that_could_not_be_taken_in_is_read_again() {
    let alone = Alone::start().await;
    let replica = alone.replica().await;
    let words = alone.words();
    let held = held(&replica);
    write(&replica, saying(WriteBatch::new(), SAID, TEA, "tea")).await;
    words.keep_up(&held);
    // Something else is where the next index is to be.
    let there = alone.saved().join("0/1").join((SAID + 1).to_string());
    std::fs::write(&there, "in the way").unwrap();
    let coffee = saying(WriteBatch::new(), SAID + 1, COFFEE, "coffee");
    write(&replica, coffee).await;
    let asked = best(SAID, "tea", 9);
    drop(told_now(&words, &replica, &asked).unwrap_err());
    assert_eq!(told_now(&words, &replica, &asked).unwrap(), Told::Unread);
    std::fs::remove_file(there).unwrap();
    words.keep_up(&held);
    assert_eq!(found(&words, &replica, SAID + 1, "coffee"), [COFFEE]);
    assert_eq!(found(&words, &replica, SAID, "tea"), [TEA]);
}

/// That what is under property 5 compares so with one of `values`.
fn compares(sign: u8, values: &[Value]) -> Criterion {
    let mut bytes = vec![1, 5, 0, sign];
    bytes.extend(u32::try_from(values.len()).unwrap().to_le_bytes());
    for value in values {
        let kept = value.to_binary_bytes().unwrap();
        bytes.extend(u32::try_from(kept.len()).unwrap().to_le_bytes());
        bytes.extend(kept);
    }
    Criterion::decode(&mut Reader::new(&bytes)).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn texts_are_told_apart_by_what_is_kept_beside_them() {
    let alone = Alone::start().await;
    let replica = alone.replica().await;
    let words = alone.words();
    let nodes: Vec<_> = (0..6).map(|number| NodeId::new(number, 1)).collect();
    let text = |text: &str| Value::from(text);
    let long = text(&"x".repeat(257));
    let beside = [
        (&[1][..], Some(Value::Int64(1))),
        (&[1, 2], Some(Value::Int32(2))),
        (&[2, 1], Some(text("ada"))),
        (&[1], Some(Value::Bytes(b"ada".to_vec()))),
        (&[1], None),
        (&[1, 3], Some(long)),
    ];
    let mut batch = WriteBatch::new();
    for (node, (labels, home)) in nodes.iter().zip(beside) {
        // Another property says of all what is asked of property 5.
        let mut facts = vec![(PropertyId::new(6), Value::Int64(2))];
        facts.extend(home.map(|value| (PropertyId::new(5), value)));
        let (key, value) = told(SAID, *node, labels, &facts);
        batch = saying(batch, SAID, *node, "tea").put(key, value);
    }
    write(&replica, batch).await;
    words.keep_up(&held(&replica));
    let label = |number| Criterion::Label(NodeLabel::new(number));
    let [equal, less, at_least] = [0, 2, 5];
    let ada = || text("ada");
    for (criterion, wanted) in [
        (label(1), &[0, 1, 2, 3, 4, 5][..]),
        (label(2), &[1, 2]),
        (label(4), &[]),
        (compares(equal, &[Value::Int64(2)]), &[1]),
        (compares(equal, &[ada()]), &[2]),
        (
            compares(equal, &[ada(), Value::Bytes(b"ada".to_vec())]),
            &[2, 3],
        ),
        (compares(equal, &[]), &[]),
        (compares(less, &[Value::Int64(2)]), &[0]),
        (compares(at_least, &[Value::Uint8(1)]), &[0, 1]),
        (Criterion::All(Vec::new()), &[0, 1, 2, 3, 4, 5]),
        (Criterion::Any(Vec::new()), &[]),
        (
            Criterion::All(vec![label(2), compares(equal, &[ada()])]),
            &[2],
        ),
        (
            Criterion::Any(vec![label(3), compares(equal, &[ada()])]),
            &[2, 5],
        ),
    ] {
        let asked = asking(SAID, "tea", Among::Best(10), Population::whose(criterion));
        let fits = fits(&words, &replica, &asked);
        let mut told: Vec<_> = fits.iter().map(|fit| fit.vertex()).collect();
        told.sort_unstable();
        let wanted: Vec<_> = wanted.iter().map(|at: &usize| vertex(nodes[*at])).collect();
        assert_eq!(told, wanted, "{asked:?}");
    }
}

/// `batch`, where `node` has `value`, which `index` reads as `reading`, and carries
/// `label`.
fn having(
    batch: WriteBatch,
    (index, reading): (u32, Reading),
    (node, label): (NodeId, u16),
    value: &Value,
) -> WriteBatch {
    let record = Record::of([(SAYS, value.to_binary_bytes().unwrap())]).unwrap();
    let told = WordedAs {
        reading,
        property: SAYS,
        labels: vec![label],
        beside: Vec::new(),
    };
    batch
        .put(Beside::<Record>::records().key(node), record.to_bytes())
        .put(Worded { index, node }.key(), told.to_bytes())
}

/// A list of `numbers`.
fn list(numbers: &[f64]) -> Value {
    Value::List(numbers.iter().copied().map(Value::Float64).collect())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_vector_is_found_by_how_near_it_is() {
    let alone = Alone::start().await;
    let replica = alone.replica().await;
    let words = alone.words();
    let faces = |likeness| Reading::Vector(Shape::new(2, likeness).unwrap());
    let cosine = (SAID, faces(Likeness::Cosine));
    let dot = (SAID + 1, faces(Likeness::Dot));
    let apart = (SAID + 2, faces(Likeness::Euclidean));
    let short = NodeId::new(5, 1);
    let mut batch = WriteBatch::new();
    for (node, label, value) in [
        (TEA, 1, list(&[3.0, 0.0])),
        (COFFEE, 2, list(&[10.0, 10.0])),
        (short, 1, list(&[1.0])),
    ] {
        batch = having(batch, cosine, (node, label), &value);
        batch = having(batch, dot, (node, label), &value);
        batch = having(batch, apart, (node, label), &value);
    }
    write(&replica, batch).await;
    words.keep_up(&held(&replica));
    let near = |index, most, counted| {
        let by = [Likeness::Cosine, Likeness::Dot, Likeness::Euclidean];
        let by = by[usize::try_from(index - SAID).unwrap()];
        let topic = Topic::Vector(vec![1.0, 0.0].into(), by);
        let fits = fits(
            &words,
            &replica,
            &about(index, topic, Among::Best(most), counted),
        );
        let fits = fits.iter().map(|fit| (fit.vertex(), fit.score()));
        fits.collect::<Vec<_>>()
    };
    let (tea, coffee) = (vertex(TEA), vertex(COFFEE));
    let all = near(SAID, 9, Population::all());
    assert!(
        matches!(all.as_slice(), [(one, nearest), (other, next)]
            if (*one, *other) == (tea, coffee)
                && (nearest - 1.0).abs() < 1e-6
                && (next - 0.5_f64.sqrt()).abs() < 1e-6),
        "the one that is too short is not there: {all:?}"
    );
    assert_eq!(
        near(SAID + 1, 9, Population::all()),
        [(coffee, 10.0), (tea, 3.0)]
    );
    assert_eq!(
        near(SAID + 2, 9, Population::all()),
        [(tea, 1.0 / 5.0), (coffee, 1.0 / 182.0)]
    );
    let second = Population::whose(Criterion::Label(NodeLabel::new(2)));
    assert_eq!(near(SAID + 1, 1, second.clone()), [(coffee, 10.0)]);
    let only = |vertices: &[GlobalVertexId]| Population::only(vertices.iter().copied());
    assert_eq!(near(SAID + 1, 1, only(&[tea])), [(tea, 3.0)]);
    assert_eq!(near(SAID + 1, 1, only(&[tea]).and(&second)), []);
    let topic = Topic::Vector(vec![1.0, 0.0].into(), Likeness::Dot);
    let these = about(
        SAID + 1,
        topic,
        Among::These(vec![tea, coffee]),
        Population::all(),
    );
    assert_eq!(fits(&words, &replica, &these).len(), 2);

    let longer = Topic::Vector(vec![1.0, 0.0, 0.0].into(), Likeness::Dot);
    let longer = about(SAID + 1, longer, Among::Best(1), Population::all());
    let why = told_now(&words, &replica, &longer).unwrap_err();
    assert!(why.contains("another length"), "{why}");
    assert_eq!(
        near(SAID + 1, 1, Population::all()),
        [(coffee, 10.0)],
        "nothing is wrong with the index"
    );

    let changed = having(WriteBatch::new(), dot, (TEA, 1), &list(&[20.0, 0.0]));
    write(&replica, changed).await;
    assert_eq!(
        near(SAID + 1, 1, Population::all()),
        [(tea, 20.0)],
        "with no round since"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_text_is_found_by_what_it_means_once_it_is_embedded() {
    let alone = Alone::start().await;
    let replica = alone.replica().await;
    let held = held(&replica);
    let said = (SAID, Reading::Meaning);
    let texts = [(TEA, "the ship opened"), (COFFEE, "which nerve signal")];
    let batch = texts.iter().fold(WriteBatch::new(), |batch, (node, text)| {
        having(batch, said, (*node, 1), &Value::from(*text))
    });
    write(&replica, batch).await;
    let asked = |text: &str| {
        let topic = Topic::Meaning(text.into());
        about(SAID, topic, Among::Best(1), Population::all())
    };

    let modelless = alone.words();
    modelless.keep_up(&held);
    assert_eq!(modelless.embed(), Embedded::All);
    let why = told_now(&modelless, &replica, &asked("the ship")).unwrap_err();
    assert!(why.contains("--embedder"), "{why}");

    let model = concat!(env!("CARGO_MANIFEST_DIR"), "/../infer/tests/tiny.glevemb1");
    let digest = Digest::of(&std::fs::read(model).unwrap());
    let model = Arc::new(Embedder::open(&ModelFile::new(model, digest)).unwrap());
    let words = Words::new(alone.saved(), Encoder::Embedded(model));
    words.keep_up(&held);
    let unread = told_now(&words, &replica, &asked("the ship")).unwrap();
    assert_eq!(unread, Told::Unread, "nothing is embedded");
    let embed = || while words.embed() == Embedded::Some {};
    embed();
    for (node, text) in texts {
        let Told::Fits(fits) = told_now(&words, &replica, &asked(text)).unwrap() else {
            panic!("it is embedded");
        };
        assert_eq!(fits.model(), Some(digest.to_bytes()));
        assert!(
            matches!(fits.each().concat()[..], [fit] if fit.vertex() == vertex(node) && fit.score() > 0.999),
            "{fits:?}"
        );
    }
    let changed = having(
        WriteBatch::new(),
        said,
        (TEA, 1),
        &Value::from("opened the harbour"),
    );
    write(&replica, changed).await;
    let scored = || fits(&words, &replica, &asked("opened the harbour"));
    assert!(
        scored().iter().all(|fit| fit.score() < 0.999),
        "not embedded yet"
    );
    embed();
    assert!(matches!(scored().as_slice(), [fit] if fit.score() > 0.999));
}

/// The model of `file`, among those that the tests of the models have.
fn model(file: &str) -> Encoder {
    let models = concat!(env!("CARGO_MANIFEST_DIR"), "/../infer/tests");
    let file = Path::new(models).join(file);
    let digest = Digest::of(&std::fs::read(&file).unwrap());
    Encoder::Embedded(Arc::new(
        Embedder::open(&ModelFile::new(file, digest)).unwrap(),
    ))
}

/// Asks for the best by each of `looks`, or for what each has of those `among`.
fn several(looks: &[(u32, Topic)], among: Among, counted: Population) -> Scoring {
    let looks = looks.iter().map(|(index, topic)| Look {
        index: IndexId::new(*index),
        topic: topic.clone(),
    });
    Scoring {
        looks: looks.collect(),
        among,
        counted,
    }
}

/// The vertices that each look found: of no look if they could not tell.
fn by_look(told: &Told) -> Vec<Vec<GlobalVertexId>> {
    let each = match told {
        Told::Fits(fits) => fits.each(),
        Told::Elsewhere(_) | Told::Unread | Told::Unsettled { .. } => &[],
    };
    let each = each.iter();
    each.map(|found| found.iter().map(|fit| fit.vertex()).collect())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_one_look_finds_is_told_of_by_all() {
    let alone = Alone::start().await;
    let replica = alone.replica().await;
    let held = held(&replica);
    let water = NodeId::new(3, 3);
    let dot = Reading::Vector(Shape::new(2, Likeness::Dot).unwrap());
    let text = PropertyId::new(SAYS.get() + 1);
    let mut batch = WriteBatch::new();
    for (node, near, says) in [(TEA, 3.0, "c"), (COFFEE, 2.0, "b a"), (water, 1.0, "b b")] {
        let values = [(SAYS, list(&[near, 0.0])), (text, Value::from(says))];
        let values = values.map(|(of, value)| (of, value.to_binary_bytes().unwrap()));
        let record = Record::of(values).unwrap();
        batch = batch.put(Beside::<Record>::records().key(node), record.to_bytes());
        for (index, reading, property) in [(SAID, dot, SAYS), (SAID + 1, Reading::Words, text)] {
            let told = WordedAs {
                reading,
                property,
                labels: vec![1],
                beside: Vec::new(),
            };
            batch = batch.put(Worded { index, node }.key(), told.to_bytes());
        }
    }
    write(&replica, batch).await;
    let words = alone.words();
    words.keep_up(&held);
    let looks = [
        (SAID, Topic::Vector(vec![1.0, 0.0].into(), Likeness::Dot)),
        (SAID + 1, Topic::Words("b".into())),
    ];
    let (tea, coffee, water) = (vertex(TEA), vertex(COFFEE), vertex(water));
    let found = |among, counted| {
        by_look(&told_now(&words, &replica, &several(&looks, among, counted)).unwrap())
    };
    assert_eq!(
        found(Among::Best(1), Population::all()),
        [vec![tea, water], vec![water]],
        "the best of each, by both"
    );
    assert_eq!(
        found(Among::Best(1), Population::only([tea, coffee])),
        [vec![tea, coffee], vec![coffee]]
    );
    assert_eq!(
        found(Among::These(vec![coffee]), Population::only([tea, coffee])),
        [vec![coffee], vec![coffee]]
    );
    assert_eq!(
        found(Among::These(vec![water]), Population::only([tea, coffee])),
        [Vec::new(), Vec::new()]
    );
    let unknown = [(SAID, looks[0].1.clone()), (77, Topic::Words("b".into()))];
    let asked = several(&unknown, Among::Best(1), Population::all());
    let told = told_now(&words, &replica, &asked).unwrap();
    assert_eq!(
        by_look(&told),
        [vec![tea], vec![]],
        "nothing is in the other"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn texts_are_told_by_how_they_answer_where_the_model_says_it() {
    let alone = Alone::start().await;
    let replica = alone.replica().await;
    let held = held(&replica);
    let said = (SAID, Reading::Meaning);
    let texts = [(TEA, "the ship opened"), (COFFEE, "which nerve signal")];
    let batch = texts.iter().fold(WriteBatch::new(), |batch, (node, text)| {
        having(batch, said, (*node, 1), &Value::from(*text))
    });
    write(&replica, batch).await;
    let (tea, coffee) = (vertex(TEA), vertex(COFFEE));
    let asked = |text: &str, counted| {
        let topic = Topic::Answer(text.into());
        several(&[(SAID, topic)], Among::These(vec![tea, coffee]), counted)
    };
    let embedded = |file| {
        let words = Words::new(alone.saved().join(file), model(file));
        words.keep_up(&held);
        while words.embed() == Embedded::Some {}
        words
    };
    let words = embedded("tiny.glevemb1");
    for (node, text) in texts {
        let found = by_look(&told_now(&words, &replica, &asked(text, Population::all())).unwrap());
        assert_eq!((found[0].len(), found[0][0]), (2, vertex(node)), "{text}");
    }
    let only = asked("the ship", Population::only([coffee]));
    let found = told_now(&words, &replica, &only).unwrap();
    assert_eq!(by_look(&found), [[coffee]], "no other is counted");

    let plain = embedded("plain.glevemb1");
    let why = told_now(&plain, &replica, &asked("the ship", Population::all())).unwrap_err();
    assert!(why.contains("RERANK"), "{why}");
}

/// When an index is asked of each of several moments.
#[derive(Clone, Copy)]
enum Asked {
    /// As each comes, so that it takes each change by itself.
    AsTheyCome,
    /// After them all, so that it takes all changes at once.
    AfterAll,
}

/// What the words "tea" and the vector (1, 0) find in a shard after each of some
/// changes, the first before any: the same whichever way it is `asked`.
async fn history(asked: Asked) -> Vec<[Vec<Fit>; 2]> {
    let alone = Alone::start().await;
    let replica = alone.replica().await;
    let words = alone.words();
    words.keep_up(&held(&replica));
    let (water, face) = (NodeId::new(3, 3), NodeId::new(4, 4));
    let faces = (
        SAID + 1,
        Reading::Vector(Shape::new(2, Likeness::Dot).unwrap()),
    );
    let steps = [
        saying(WriteBatch::new(), SAID, TEA, "green tea and more tea"),
        saying(WriteBatch::new(), SAID, COFFEE, "coffee, and no tea at all"),
        saying(WriteBatch::new(), SAID, TEA, "only water"),
        saying(WriteBatch::new(), SAID, water, "tea").delete(entry(SAID, COFFEE).0),
        having(WriteBatch::new(), faces, (face, 1), &list(&[3.0, 0.0])),
        having(WriteBatch::new(), faces, (face, 1), &list(&[1.0, 0.0])),
        WriteBatch::new()
            .delete(entry(SAID, water).0)
            .delete(entry(SAID + 1, face).0),
    ];
    let tea = best(SAID, "tea", 9);
    let near = Topic::Vector(vec![1.0, 0.0].into(), Likeness::Dot);
    let near = about(SAID + 1, near, Among::Best(9), Population::all());
    let both = |moment| [&tea, &near].map(|scoring| fits_then(&words, &replica, scoring, moment));
    let mut moments = vec![clock(&replica)];
    let mut told = Vec::new();
    for step in steps {
        if let (Asked::AsTheyCome, Some(moment)) = (asked, moments.last()) {
            told.push(both(*moment));
        }
        write(&replica, step).await;
        moments.push(clock(&replica));
    }
    let after: Vec<_> = moments.iter().map(|moment| both(*moment)).collect();
    assert!(after.starts_with(&told), "{after:?}, and not {told:?}");
    after
}

/// What is asked as of a moment is told of what was there then, whatever was
/// written since and whichever rounds took it in.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_was_is_told_whenever_the_changes_were_taken() {
    let told = history(Asked::AsTheyCome).await;
    assert_eq!(history(Asked::AfterAll).await, told);
    let nodes = told.iter().map(|[by_words, _]| {
        let nodes = by_words.iter().map(|fit| fit.vertex());
        nodes.collect::<Vec<_>>()
    });
    let water = vertex(NodeId::new(3, 3));
    let (tea, coffee) = (vertex(TEA), vertex(COFFEE));
    assert_eq!(
        nodes.collect::<Vec<_>>(),
        [
            vec![],
            vec![tea],
            vec![tea, coffee],
            vec![coffee],
            vec![water],
            vec![water],
            vec![water],
            vec![]
        ]
    );
    let scores = told.iter().map(|[_, by_vector]| {
        let scores = by_vector.iter().map(|fit| fit.score());
        scores.collect::<Vec<_>>()
    });
    let none = Vec::new;
    assert_eq!(
        scores.collect::<Vec<_>>(),
        [
            none(),
            none(),
            none(),
            none(),
            none(),
            vec![3.0],
            vec![1.0],
            none()
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_a_node_cannot_tell_of_it_says() {
    let alone = Alone::start().await;
    let replica = alone.replica().await;
    let before = clock(&replica);
    write(&replica, saying(WriteBatch::new(), SAID, TEA, "tea")).await;
    // It reads everything only now, and does not know what was before.
    let words = alone.words();
    words.keep_up(&held(&replica));
    let tea = best(SAID, "tea", 9);
    let forgotten = told_then(&words, &replica, &tea, before).unwrap();
    let unsettled = |why| Told::Unsettled { why, held: None };
    assert_eq!(forgotten, unsettled(Unsettled::Forgotten));
    let ahead = Deadline::from_nanos(u64::MAX);
    let open = told_then(&words, &replica, &tea, ahead).unwrap();
    let closed = clock(&replica);
    assert_eq!(open, unsettled(Unsettled::Open { closed }));
}
