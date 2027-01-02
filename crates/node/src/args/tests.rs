use std::num::{NonZeroU32, NonZeroUsize};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::args::archival::replay::Telling;
use crate::args::archival::{Archival, Place};
use crate::args::installation::{Inquiry, Installation};
use crate::args::project::deploying::{Deploying, Going, OlderGo, Way};
use crate::args::project::job::{Doing, Job};
use crate::args::project::keyed::Keyed;
use crate::args::project::linking::Linking;
use crate::args::resident::{Askers, Platform, Work};
use crate::args::seating::Seating;
use crate::args::{Callee, Joining};
use oleaph_bft::Credits;
use oleaph_crypto::{Algorithm, KeyPurpose, NodeSecret, SigningKey};
use oleaph_data::Format;
use oleaph_jobs::{PublisherId, Right};
use oleaph_link::{Publishing, Repository, Wish};
use oleaph_meta::SpaceName;
use oleaph_publish::{Spread, Wanted};
use oleaph_raft::{NodeId, Waiting};
use oleaph_rollout::Plan;

use std::num::NonZeroU64;

use oleaph_raft::Rate;
use oleaph_shard::{Ceiling, Reading, ShardId, ShardState};

use oleaph_storage::{Command, Keeping, Sure as _, Version, WriteBatch};
use oleaph_storage::{End, Span};

use super::{
    Answering, Ceilings, Gateway, Heat, Invocation, Lodges, Numbered, Op, Redis, S3, Served,
    Settings, Start, UsageError, key, parse, span,
};

fn ceiling(bytes: u64) -> Ceiling {
    Ceiling::new(NonZeroU64::new(bytes).unwrap())
}

fn args(line: &str) -> Vec<String> {
    line.split_whitespace().map(str::to_owned).collect()
}

//= docs/cluster.md#the-console
//# or too busy (`--split-busier`)
#[test]
fn a_shard_is_busy_enough_to_split_by_writes_or_by_reads() {
    let heat = Heat::new(NonZeroU64::new(32).unwrap(), NonZeroU64::new(1000).unwrap());
    assert!(heat.reached(Rate::new(0, 32, 0)), "writes");
    assert!(!heat.reached(Rate::new(999, 31, 0)), "not busy enough");
    assert!(heat.reached(Rate::new(1000, 0, 0)), "reads");
    assert_eq!(
        Heat::default(),
        Heat::new(
            NonZeroU64::new(5000).unwrap(),
            NonZeroU64::new(20_000).unwrap()
        )
    );
}

#[test]
fn spans_run_from_a_start_to_an_end_or_the_last_key() {
    assert_eq!(
        span("a..m"),
        Span::new("a", End::Before(b"m".to_vec())),
        "bounded"
    );
    assert_eq!(
        span("..m"),
        Span::new("", End::Before(b"m".to_vec())),
        "from the first"
    );
    assert_eq!(span("a.."), Span::new("a", End::Unbounded), "to the last");
    assert_eq!(span("m..a"), None, "empty");
    assert_eq!(span("a"), None, "no dots");
}

#[test]
fn keys_read_back_as_they_print() {
    let public = NodeSecret::from_seed([3; 32]).transport_key();
    assert_eq!(key(&public.to_string()), Some(public.clone()), "roundtrip");
    let text = public.to_string();
    let short: String = text.chars().take(62).collect();
    assert_eq!(key(&short), None, "short");
    assert_eq!(key(&format!("{text}0")), None, "long");
    assert_eq!(key(&format!("{short}zz")), None, "not hex");
    assert_eq!(
        key(&format!("02{}", "0".repeat(62))),
        None,
        "not a curve point"
    );
    let classical = SigningKey::from_seed(Algorithm::Ed25519, [3; 32]).verifying_key();
    assert_eq!(
        key(&classical.to_string()),
        None,
        "a quantum computer breaks it"
    );
}

#[test]
fn a_node_serves_redis_clients_as_a_node_of_a_redis_cluster() {
    let Ok(Invocation::Run(settings)) = parse(args(
        "run --id 4 --dir d --listen [::1]:1 --redis-cluster 127.0.0.1:7000",
    )) else {
        panic!("parses");
    };
    let redis = settings.redis().unwrap();
    assert_eq!(
        redis.served(),
        &Served::Cluster("127.0.0.1:7000".parse().unwrap(), None)
    );
    assert_eq!(redis.addr().port(), 7000);
    assert!(matches!(
        parse(args("run --id 4 --dir d --listen [::1]:1 --redis-cluster")),
        Err(UsageError::Missing("--redis-cluster"))
    ));
}

#[test]
fn a_node_answers_s3_requests_with_the_keys_of_a_file() {
    let Ok(Invocation::Run(settings)) = parse(args(
        "run --id 4 --dir d --listen [::1]:1 --s3 127.0.0.1:9000 --s3-keys keys",
    )) else {
        panic!("parses");
    };
    let s3 = settings.s3();
    assert_eq!(s3.map(S3::addr), Some("127.0.0.1:9000".parse().unwrap()));
    assert_eq!(s3.map(S3::keys), Some(Path::new("keys")));
    let Ok(Invocation::Run(without)) = parse(args("run --id 4 --dir d --listen [::1]:1")) else {
        panic!("parses");
    };
    assert_eq!(without.founding(), 0, "none unless told");
    assert_eq!(without.s3(), None, "none unless asked");
    assert_eq!(
        parse(args(
            "run --id 4 --dir d --listen [::1]:1 --s3 127.0.0.1:9000"
        )),
        Err(UsageError::Without("--s3", "--s3-keys"))
    );
    assert_eq!(
        parse(args("run --id 4 --dir d --listen [::1]:1 --s3-keys keys")),
        Err(UsageError::Without("--s3-keys", "--s3"))
    );
}

#[test]
fn a_node_and_a_daemon_read_which_models_apps_ask_from_a_file() {
    let run = "run --id 4 --dir d --listen [::1]:1";
    let of_node = |line: &str| match parse(args(line)) {
        Ok(Invocation::Run(settings)) => settings.models().map(Path::to_path_buf),
        other => panic!("{other:?}"),
    };
    let lists = Some(PathBuf::from("lists"));
    assert_eq!(of_node(&format!("{run} --models lists")), lists);
    assert_eq!(of_node(run), None, "none unless asked");
    let daemon = "daemon bot --dir c --charter r --discord-token t";
    let of_daemon = |line: &str| match parse(args(line)) {
        Ok(Invocation::Daemon(resident)) => resident.models().map(Path::to_path_buf),
        other => panic!("{other:?}"),
    };
    let asks = format!("{daemon} --models lists -- node");
    assert_eq!(of_daemon(&asks), lists);
    assert_eq!(of_daemon(&format!("{daemon} -- node")), None);
}

#[test]
fn a_node_embeds_with_the_model_its_digest_names() {
    let digest = "cc27f9e8d85cdf83bc01aa443c348ab1d15278e8e0a2d1b2e765dc9f027844c5";
    let Ok(Invocation::Run(settings)) = parse(args(&format!(
        "run --id 4 --dir d --listen [::1]:1 --embedder {digest}=models/tiny.glevemb1"
    ))) else {
        panic!("parses");
    };
    let model = settings.embedder().unwrap();
    assert_eq!(model.path(), Path::new("models/tiny.glevemb1"));
    assert_eq!(model.digest().to_string(), digest);
    let Ok(Invocation::Run(without)) = parse(args("run --id 4 --dir d --listen [::1]:1")) else {
        panic!("parses");
    };
    assert_eq!(without.embedder(), None, "none unless asked");
    for wrong in ["models/tiny.glevemb1", "abc=models/tiny.glevemb1"] {
        assert!(matches!(
            parse(args(&format!(
                "run --id 4 --dir d --listen [::1]:1 --embedder {wrong}"
            ))),
            Err(UsageError::Value { .. })
        ));
    }
}

#[test]
fn a_node_reranks_with_the_model_its_digest_names() {
    let digest = "cc27f9e8d85cdf83bc01aa443c348ab1d15278e8e0a2d1b2e765dc9f027844c5";
    let run = "run --id 4 --dir d --listen [::1]:1";
    let Ok(Invocation::Run(settings)) = parse(args(&format!(
        "{run} --reranker {digest}=models/rank.glevemb1"
    ))) else {
        panic!("parses");
    };
    let model = oleaph_infer::ModelFile::new("models/rank.glevemb1", digest.parse().unwrap());
    assert_eq!(settings.reranker(), Some(&model));
    assert_eq!(settings.embedder(), None, "another model");
    let Ok(Invocation::Run(without)) = parse(args(run)) else {
        panic!("parses");
    };
    assert_eq!(without.reranker(), None, "none unless asked");
}

//= docs/search-engine.md#keys
//# Without keys, the server answers only programs on its own machine.
#[test]
fn a_search_engine_runs_alone_on_this_machine() {
    let Ok(Invocation::Run(settings)) = parse(args("search --dir d")) else {
        panic!("parses");
    };
    let listens = |engine: &Settings| engine.searches().map(Answering::listen);
    assert_eq!(listens(&settings), "127.0.0.1:7700".parse().ok());
    assert_eq!(settings.start(), &Start::Found);
    assert!(settings.listen().ip().is_loopback(), "no node reaches it");
    let ceilings = settings.ceilings();
    assert_eq!(ceilings.of(Keeping::InMemory), Ceiling::PAGED);
    assert_eq!(ceilings.of(Keeping::InPages), Ceiling::PAGED);
    let most = NonZeroU64::MAX;
    assert_eq!(
        ceilings,
        Ceilings::new(Ceiling::PAGED, Ceiling::PAGED).heated(Heat::new(most, most)),
        "however busy, it stays whole"
    );
    let digest = "cc27f9e8d85cdf83bc01aa443c348ab1d15278e8e0a2d1b2e765dc9f027844c5";
    let whole =
        format!("search --listen [::1]:80 --dir d --embedder {digest}=e --reranker {digest}=r");
    let Ok(Invocation::Run(reading)) = parse(args(&whole)) else {
        panic!("parses");
    };
    assert_eq!(listens(&reading), "[::1]:80".parse().ok());
    let model = |path: &str| oleaph_infer::ModelFile::new(path, digest.parse().unwrap());
    assert_eq!(reading.embedder(), Some(&model("e")));
    assert_eq!(reading.reranker(), Some(&model("r")));
    let open = "search --dir d --listen 0.0.0.0:80 --admin-key k";
    let Ok(Invocation::Run(open)) = parse(args(open)) else {
        panic!("parses");
    };
    assert_eq!(listens(&open), "0.0.0.0:80".parse().ok(), "to keys");
    let filled = "search --dir d --sources /no/such/file";
    let Ok(Invocation::Run(filled)) = parse(args(filled)) else {
        panic!("parses");
    };
    let unread = filled.searches().unwrap().sources().unwrap_err();
    assert!(unread.to_string().contains("/no/such/file"), "{unread}");
    for (line, wrong) in [
        ("search", UsageError::Missing("--dir")),
        ("search --dir", UsageError::Missing("--dir")),
        (
            "search --dir d --found",
            UsageError::Option("--found".to_owned()),
        ),
        (
            "search --dir d --listen 0.0.0.0:7700",
            UsageError::Exposed("0.0.0.0:7700".parse().unwrap()),
        ),
    ] {
        assert_eq!(parse(args(line)), Err(wrong), "{line}");
    }
    let Ok(Invocation::Run(node)) = parse(args("run --id 4 --dir d --listen [::1]:1")) else {
        panic!("parses");
    };
    assert_eq!(node.searches(), None, "not unless asked");
}

#[test]
fn a_node_keeps_pieces_when_it_offers_room() {
    let run = "run --id 4 --dir d --listen [::1]:1";
    let keeper = |rest: &str| match parse(args(&format!("{run} {rest}"))) {
        Ok(Invocation::Run(settings)) => Ok(settings.keeper().map(|keeper| {
            let place = keeper.place().map(ToString::to_string);
            (keeper.node().get(), keeper.room().gib(), place)
        })),
        Ok(_) => panic!("runs"),
        Err(error) => Err(error),
    };
    assert_eq!(keeper(""), Ok(None), "none unless asked");
    assert_eq!(keeper("--room 500"), Ok(Some((4, 500, None))));
    let placed = Some((4, 500, Some("tokyo/tokyo-1".to_owned())));
    assert_eq!(keeper("--place tokyo/tokyo-1 --room 500"), Ok(placed));
    let nowhere = Err(UsageError::Without("--place", "--room"));
    assert_eq!(keeper("--place tokyo/tokyo-1"), nowhere);
    assert!(matches!(keeper("--room 0"), Err(UsageError::Value { .. })));
    assert!(matches!(
        keeper("--room 5 --place tokyo"),
        Err(UsageError::Value { .. })
    ));
}

#[test]
fn a_node_judges_with_the_model_its_digest_names() {
    let digest = "cc27f9e8d85cdf83bc01aa443c348ab1d15278e8e0a2d1b2e765dc9f027844c5";
    let model = || oleaph_infer::ModelFile::new("models/clef.gguf", digest.parse().unwrap());
    let run = "run --id 4 --dir d --listen [::1]:1";
    let Ok(Invocation::Run(settings)) =
        parse(args(&format!("{run} --judge {digest}=models/clef.gguf")))
    else {
        panic!("parses");
    };
    assert_eq!(
        settings.judge(),
        Some(&oleaph_judge::Launch::new("llama-server", model())),
        "llama.cpp's server unless named"
    );
    let Ok(Invocation::Run(named)) = parse(args(&format!(
        "{run} --judge-server /opt/llama/server --judge {digest}=models/clef.gguf"
    ))) else {
        panic!("parses");
    };
    assert_eq!(
        named.judge(),
        Some(&oleaph_judge::Launch::new("/opt/llama/server", model()))
    );
    let Ok(Invocation::Run(without)) = parse(args(run)) else {
        panic!("parses");
    };
    assert_eq!(without.judge(), None, "none unless asked");
    assert_eq!(
        parse(args(&format!("{run} --judge-server llama-server"))),
        Err(UsageError::Without("--judge-server", "--judge")),
        "a server for no model"
    );
    assert!(matches!(
        parse(args(&format!("{run} --judge models/clef.gguf"))),
        Err(UsageError::Value { .. })
    ));
}

#[test]
fn a_node_serves_spaces_as_numbered_databases() {
    let whole = "run --id 4 --dir d --listen [::1]:1 --redis-db 3=cache --redis 127.0.0.1:7000 --redis-db 1=games";
    let Ok(Invocation::Run(settings)) = parse(args(whole)) else {
        panic!("parses");
    };
    let Some(Served::Alone(at, numbered)) = settings.redis().map(Redis::served) else {
        panic!("alone");
    };
    assert_eq!(at.port(), 7000);
    let numbered: Vec<_> = numbered
        .iter()
        .map(|(number, name)| (number.get(), name.as_str()))
        .collect();
    assert_eq!(numbered, [(1, "games"), (3, "cache")]);
    let refused = [
        ("--redis 127.0.0.1:1 --redis-db 0=cache", "0=cache"),
        ("--redis 127.0.0.1:1 --redis-db cache", "cache"),
        ("--redis 127.0.0.1:1 --redis-db 1=a --redis-db 1=b", "1=b"),
    ];
    for (options, value) in refused {
        let line = format!("run --id 4 --dir d --listen [::1]:1 {options}");
        assert!(
            matches!(
                parse(args(&line)),
                Err(UsageError::Value { option: "--redis-db", value: given }) if given == value
            ),
            "{options}"
        );
    }
    for options in [
        "--redis-db 1=a",
        "--redis-cluster 127.0.0.1:1 --redis-db 1=a",
    ] {
        let line = format!("run --id 4 --dir d --listen [::1]:1 {options}");
        assert!(
            matches!(
                parse(args(&line)),
                Err(UsageError::Without("--redis-db", "--redis"))
            ),
            "{options}"
        );
    }
}

#[test]
fn a_run_says_how_much_memory_its_keys_may_take() {
    let run = |more: &str| {
        let line = format!("run --id 4 --dir d --listen [::1]:1 {more}");
        let Invocation::Run(settings) = parse(args(&line))? else {
            panic!("a run");
        };
        Ok(settings.upkeep().memory().map(NonZeroU64::get))
    };
    assert_eq!(run("--memory 300").unwrap(), Some(300 * 1024 * 1024));
    assert_eq!(run("").unwrap(), None, "the node's to say");
    for none in ["--memory 0", "--memory 1e3", "--memory"] {
        let refused: Result<_, UsageError> = run(none);
        assert!(refused.is_err(), "{none}");
    }
}

#[test]
fn a_run_line_says_how_much_clients_may_take() {
    let line = "run --id 1 --dir n1 --listen 127.0.0.1:7001 --connections-each 5000 --unanswered 64 --proxies ::1,10.0.0.0/8";
    let Ok(Invocation::Run(settings)) = parse(args(line)) else {
        panic!("parses");
    };
    let bounds = [settings.connections_each(), settings.unanswered()];
    assert_eq!(bounds, [5000, 64 << 20].map(NonZeroUsize::new));
    assert_eq!(settings.proxies(), &"::1,10.0.0.0/8".parse().unwrap());
    let unread = parse(args("run --id 1 --dir n1 --listen [::1]:1 --proxies caddy"));
    assert!(unread.is_err(), "no address");
}

#[test]
fn a_run_line_parses() {
    let peer_key = NodeSecret::from_seed([2; 32]).transport_key();
    let client_key = NodeSecret::from_seed([5; 32]).transport_key();
    let line = format!(
        "run --id 1 --dir n1 --listen 127.0.0.1:7001 --peer 2=127.0.0.1:7002,{peer_key} --client {client_key} --guests 100 --founding 3 --bft s40 --charter s50 --bft s41 --split-above 4096 --split-above-in-pages 8192 --split-busier 10,20 --lost-after 90 --keep-free 7 --metrics 127.0.0.1:9100 --console 127.0.0.1:7500 --redis 127.0.0.1:6379 --awake 100 --found"
    );
    let Ok(Invocation::Run(settings)) = parse(args(&line)) else {
        panic!("parses");
    };
    assert_eq!(settings.id(), NodeId::new(1), "id");
    assert_eq!(settings.dir().to_str(), Some("n1"), "dir");
    assert_eq!(settings.listen().port(), 7001, "listen");
    assert_eq!(settings.start(), &Start::Found, "found");
    let [(id, peer)] = settings.peers() else {
        panic!("one peer");
    };
    assert_eq!(*id, NodeId::new(2), "peer id");
    assert_eq!(peer.addr().port(), 7002, "peer addr");
    assert_eq!(peer.key(), &peer_key, "peer key");
    assert_eq!(settings.clients(), [client_key], "client");
    assert_eq!(settings.guests().map(NonZeroU32::get), Some(100), "guests");
    assert_eq!(settings.founding(), 3, "founding");
    assert_eq!(
        settings.charters(),
        [PathBuf::from("s40"), PathBuf::from("s41")],
        "charters"
    );
    assert_eq!(settings.trusted(), [PathBuf::from("s50")], "trusted");
    let heat = Heat::new(NonZeroU64::new(10).unwrap(), NonZeroU64::new(20).unwrap());
    assert_eq!(
        settings.ceilings(),
        Ceilings::new(ceiling(4096), ceiling(8192)).heated(heat),
        "ceilings"
    );
    assert_eq!(settings.ceilings().heat(), heat, "how busy");
    let upkeep = settings.upkeep();
    assert_eq!(upkeep.lost_after(), Duration::from_secs(90), "lost");
    assert_eq!(upkeep.reserve().of(100), 7, "kept free");
    assert_eq!(
        settings.metrics().map(|addr| addr.port()),
        Some(9100),
        "metrics"
    );
    assert_eq!(
        settings.console().map(|addr| addr.port()),
        Some(7500),
        "console"
    );
    assert_eq!(
        settings.redis().map(Redis::served),
        Some(&Served::Alone(
            "127.0.0.1:6379".parse().unwrap(),
            Numbered::default()
        )),
        "redis"
    );
    assert_eq!(
        settings.waiting(),
        Waiting::Awake(Duration::from_micros(100)),
        "awake"
    );
    let Ok(Invocation::Run(waiting)) = parse(args("run --id 4 --dir d --listen [::1]:1")) else {
        panic!("parses");
    };
    assert_eq!(waiting.start(), &Start::Wait, "waits by default");
    assert_eq!(waiting.waiting(), Waiting::Asleep, "sleeps by default");
    let Ok(Invocation::Run(restoring)) =
        parse(args("run --id 4 --dir d --listen [::1]:1 --restore b"))
    else {
        panic!("parses");
    };
    assert_eq!(
        restoring.start(),
        &Start::Restore("b".into()),
        "restores a backup"
    );
    assert_eq!(waiting.archive(), None, "keeps none by default");
    assert!(waiting.peers().is_empty(), "no peers");
    assert!(waiting.clients().is_empty(), "no clients");
    assert_eq!(waiting.guests(), None, "nor guests");
    let unbounded = (waiting.connections_each(), waiting.unanswered());
    assert_eq!(unbounded, (None, None), "nor how much others may take");
    assert!(waiting.proxies().is_empty(), "nor who speaks for them");
    assert!(waiting.charters().is_empty(), "no BFT shards");
    assert_eq!(
        waiting.ceilings(),
        Ceilings::DEFAULT,
        "the default ceilings"
    );
    assert_eq!(waiting.metrics(), None, "no metrics");
    assert_eq!(waiting.console(), None, "no console");
    assert_eq!(waiting.redis(), None, "no Redis clients");
}

//= docs/cluster.md#where-replicas-are
//# Once it has not answered for 30 minutes, the other nodes copy its shards
//# from the replicas that are left.
#[test]
fn a_node_waits_half_an_hour_for_another_unless_told() {
    let Ok(Invocation::Run(settings)) = parse(args("run --id 4 --dir d --listen [::1]:1")) else {
        panic!("parses");
    };
    assert_eq!(settings.upkeep().lost_after(), Duration::from_mins(30));
    assert_eq!(settings.upkeep().reserve().of(100), 20, "a fifth is free");
}

#[test]
fn a_run_line_goes_back_to_a_moment() {
    let rewind = "run --id 4 --dir d --listen [::1]:1 --at 1970-01-01T00:00Z --restore b --archive c --archive-days 30";
    let Ok(Invocation::Run(rewinding)) = parse(args(rewind)) else {
        panic!("parses");
    };
    let epoch = "1970-01-01T00:00Z".parse().unwrap();
    assert_eq!(
        rewinding.start(),
        &Start::Rewind(Place::Directory("b".into()), epoch)
    );
    let archive = rewinding.archive().unwrap();
    assert_eq!(archive.place(), &Place::Directory("c".into()));
    assert_eq!(archive.kept(), Duration::from_hours(30 * 24));
}

#[test]
fn a_client_with_a_charter_needs_no_peer() {
    let line = "client --dir c --charter r --charter s get a";
    let Ok(Invocation::Client(found)) = parse(args(line)) else {
        panic!("parses");
    };
    assert_eq!(
        (
            found.joining().entry().peers().len(),
            found.joining().entry().charters()
        ),
        (0, [PathBuf::from("r"), PathBuf::from("s")].as_slice()),
        "charters and no peer"
    );
}

#[test]
fn a_client_line_parses() {
    let peer_key = NodeSecret::from_seed([2; 32]).transport_key();
    let line = format!("client --dir c --peer 2=127.0.0.1:7002,{peer_key} get a put b 1 del c");
    let Ok(Invocation::Client(session)) = parse(args(&line)) else {
        panic!("parses");
    };
    assert_eq!(session.joining().entry().dir().to_str(), Some("c"), "dir");
    assert_eq!(session.joining().entry().peers().len(), 1, "peer");
    let default = SpaceName::default_name();
    let ops = [
        Op::Get(b"a".to_vec()),
        Op::Put(b"b".to_vec(), b"1".to_vec()),
        Op::Delete(b"c".to_vec()),
    ];
    assert!(
        session.ops().eq(ops.iter().map(|op| (&default, op))),
        "ops in order"
    );
    assert_eq!(session.joining().space(), &default, "the default space");
    let named = format!("client --dir c --peer 2=127.0.0.1:7002,{peer_key} --space payments get a");
    let Ok(Invocation::Client(named)) = parse(args(&named)) else {
        panic!("parses");
    };
    assert_eq!(named.joining().space().as_str(), "payments", "a space");
    let within = format!(
        "client --dir c --peer 2=127.0.0.1:7002,{peer_key} --space payments get a in ledger put b 1"
    );
    let Ok(Invocation::Client(within)) = parse(args(&within)) else {
        panic!("parses");
    };
    let routed: Vec<_> = within
        .ops()
        .map(|(space, op)| (space.as_str(), op))
        .collect();
    let get = Op::Get(b"a".to_vec());
    let put = Op::Put(b"b".to_vec(), b"1".to_vec());
    assert_eq!(
        routed,
        [("ledger", &get), ("payments", &put)],
        "its own, then the session's"
    );
    let peer = format!("--peer 2=127.0.0.1:7002,{peer_key}");
    for (bad, error) in [
        (format!("client --dir c {peer}"), UsageError::Nothing),
        (
            "client --dir c get a".to_owned(),
            UsageError::Missing("--peer"),
        ),
        (format!("client {peer} get a"), UsageError::Missing("--dir")),
        (
            format!("client --dir c {peer} put a"),
            UsageError::Missing("put"),
        ),
        (
            format!("client --dir c {peer} get"),
            UsageError::Missing("get"),
        ),
        (
            format!("client --dir c {peer} del"),
            UsageError::Missing("del"),
        ),
        (
            format!("client --dir c {peer} scan"),
            UsageError::Option("scan".to_owned()),
        ),
        (
            format!("client --dir c {peer} --space Payments get a"),
            UsageError::Value {
                option: "--space",
                value: "Payments".to_owned(),
            },
        ),
        (
            format!("client --dir c {peer} get a in"),
            UsageError::Missing("in"),
        ),
        (
            "client --dir c get a --charter".to_owned(),
            UsageError::Missing("--charter"),
        ),
        (
            format!("client --dir c {peer} get a in Ledger"),
            UsageError::Value {
                option: "in",
                value: "Ledger".to_owned(),
            },
        ),
    ] {
        assert_eq!(parse(args(&bad)), Err(error), "{bad:?}");
    }
}

#[test]
fn an_mcp_line_parses() {
    let Ok(Invocation::Mcp(joining)) = parse(args("mcp --dir c --charter r --space memory")) else {
        panic!("parses");
    };
    assert_eq!(joining.space().as_str(), "memory", "space");
    assert_eq!(
        parse(args("mcp --dir c --charter r --listen x")),
        Err(UsageError::Option("--listen".to_owned())),
        "nothing but how to join"
    );
    assert_eq!(
        parse(args("mcp --charter r")),
        Err(UsageError::Missing("--dir"))
    );
}

#[test]
fn a_line_opens_moves_or_erases_a_space_that_shares_a_shard() {
    let there = Lodges::Move(ShardId::new(92));
    for (verb, to, lodges) in [
        ("open", "", Lodges::Open),
        (
            "open-for",
            " 2vxsx-fae",
            Lodges::OpenFor("2vxsx-fae".parse().unwrap()),
        ),
        ("move", " 92", there),
        ("reserve", " 93", Lodges::Reserve(ShardId::new(93))),
        (
            "reserve",
            " 93 like 91",
            Lodges::Found(ShardId::new(93), ShardId::new(91)),
        ),
        ("pay", " 70", Lodges::Pay(Credits::new(70))),
        ("balance", "", Lodges::Balance),
        ("erase", "", Lodges::Erase),
    ] {
        let line = format!("space --dir c --charter d {verb} shop{to} --charter s");
        let Ok(Invocation::Space(lodger)) = parse(args(&line)) else {
            panic!("parses");
        };
        assert_eq!(lodger.lodges(), lodges, "{verb}");
        assert_eq!(lodger.joining().space().as_str(), "shop", "{verb}");
        assert_eq!(lodger.joining().entry().charters().len(), 2, "{verb}");
    }
    let extra = |line: &str| UsageError::Option(line.to_owned());
    for (bad, error) in [
        (
            "",
            UsageError::Missing(
                "space (open | open-for | move | reserve | pay | balance | erase | restore)",
            ),
        ),
        ("open", UsageError::Missing("open")),
        ("erase", UsageError::Missing("erase")),
        ("balance", UsageError::Missing("balance")),
        ("open-for", UsageError::Missing("open-for")),
        ("open-for shop", UsageError::Missing("open-for <name>")),
        (
            "open-for shop ann",
            UsageError::Value {
                option: "open-for",
                value: "ann".to_owned(),
            },
        ),
        ("pay shop", UsageError::Missing("pay <name>")),
        ("move shop", UsageError::Missing("move <name>")),
        ("reserve", UsageError::Missing("reserve")),
        ("reserve shop", UsageError::Missing("reserve <name>")),
        ("reserve shop 93 like", UsageError::Missing("like")),
        (
            "reserve shop 93 like west",
            UsageError::Value {
                option: "like",
                value: "west".to_owned(),
            },
        ),
        (
            "move shop 93 like 91",
            UsageError::Option("like".to_owned()),
        ),
        (
            "reserve shop west",
            UsageError::Value {
                option: "reserve",
                value: "west".to_owned(),
            },
        ),
        (
            "move shop west",
            UsageError::Value {
                option: "move",
                value: "west".to_owned(),
            },
        ),
        ("close shop", extra("close")),
        ("open shop open game", extra("open game")),
        ("--space shop erase shop", extra("erase shop")),
        (
            "open Shop",
            UsageError::Value {
                option: "open",
                value: "Shop".to_owned(),
            },
        ),
    ] {
        let line = format!("space --dir c --charter d {bad}");
        assert_eq!(parse(args(&line)), Err(error), "{bad}");
    }
}

#[test]
fn a_line_takes_a_space_back_or_keeps_it() {
    let then = "1970-01-01T00:00Z".parse().unwrap();
    for (ending, lodges) in [
        ("--at 1970-01-01T00:00Z", Lodges::Restore(then)),
        ("--cancel", Lodges::Keep),
    ] {
        let line = format!("space --dir c --charter d restore shop {ending}");
        let Ok(Invocation::Space(lodger)) = parse(args(&line)) else {
            panic!("parses");
        };
        assert_eq!(lodger.lodges(), lodges, "{ending}");
        assert_eq!(lodger.joining().space().as_str(), "shop", "{ending}");
    }
    let noon = UsageError::Value {
        option: "--at",
        value: "noon".to_owned(),
    };
    for (bad, error) in [
        ("", UsageError::Missing("restore")),
        (
            " shop",
            UsageError::Missing("restore <name> (--at | --cancel)"),
        ),
        (" shop --at", UsageError::Missing("--at")),
        (" shop --at noon", noon),
    ] {
        let line = format!("space --dir c --charter d restore{bad}");
        assert_eq!(parse(args(&line)), Err(error), "{bad}");
    }
}

#[test]
fn a_line_changes_the_apps_of_a_space() {
    let line = "apps --dir c --charter r --space ledger install shop shop.wasm";
    let Ok(Invocation::Apps(installing)) = parse(args(line)) else {
        panic!("parses");
    };
    let (joining, installation) = installing.into_parts();
    assert_eq!(joining.space().as_str(), "ledger", "space");
    assert_eq!(
        installation,
        Inquiry::Change(Installation::App(
            "shop".parse().unwrap(),
            "shop.wasm".into()
        ))
    );
    for (bad, error) in [
        (
            "apps --dir c --charter r",
            UsageError::Missing("apps <change>"),
        ),
        ("apps --dir c uninstall shop", UsageError::Missing("--peer")),
        (
            "apps --dir c --charter r install shop",
            UsageError::Option("install shop".to_owned()),
        ),
    ] {
        assert_eq!(parse(args(bad)), Err(error), "{bad}");
    }
}

/// What `line` deploys, by itself.
fn deploying(line: &str) -> Deploying {
    let Ok(Invocation::Deploy(deploying)) = parse(args(line)) else {
        panic!("parses: {line}");
    };
    deploying
}

#[test]
fn a_line_deploys_an_app_from_where_it_was_built() {
    let common = "deploy site --dir c --charter r --space ledger";
    let read = |line: &str| deploying(line).settle(Path::new("none.toml")).unwrap();
    let built = read(common);
    assert_eq!(built.app().as_str(), "site", "app");
    let Way::Joining(joining, going) = built.way() else {
        panic!("it joins the cluster");
    };
    assert_eq!(joining.space().as_str(), "ledger", "space");
    assert_eq!(*going, Going::Live(Spread::AtOnce), "it is to run");
    let slow = read(&format!("{common} --gradual"));
    let by_default = Going::Live(Spread::Gradually(Plan::default()));
    assert!(matches!(slow.way(), Way::Joining(_, slowly) if *slowly == by_default));
    let last = read(&format!("{common} --leaving 3"));
    let leaving = Going::Live(Spread::Leaving(Format::new(3)));
    assert!(matches!(last.way(), Way::Joining(_, lastly) if *lastly == leaving));
    assert_eq!(built.folder(), Path::new("dist/oleaph"), "a build's own");
    let tried = read(&format!("{common} --preview --from out"));
    let beside = matches!(tried.way(), Way::Joining(_, Going::Tried));
    assert!(beside, "beside the one that runs");
    assert_eq!(tried.folder(), Path::new("out"), "folder");
    for (bad, error) in [
        ("deploy", UsageError::Missing("deploy <app>")),
        ("deploy site --dir c", UsageError::Missing("--peer")),
        (
            "deploy site --dir c --charter r --from",
            UsageError::Missing("--from"),
        ),
        (
            "deploy site --dir c --charter r out",
            UsageError::Option("out".to_owned()),
        ),
        (
            "deploy site --dir c --charter r --gradual --preview",
            UsageError::Both("--gradual", "--preview"),
        ),
        (
            "deploy site --now --pr 1",
            UsageError::Both("--now", "--pr"),
        ),
        (
            "deploy site --leaving 1 --preview",
            UsageError::Both("--leaving", "--preview"),
        ),
        ("deploy site --leaving", UsageError::Missing("--leaving")),
    ] {
        assert_eq!(parse(args(bad)), Err(error), "{bad}");
    }
}

#[test]
fn a_ci_job_builds_what_is_live_again() {
    let common = format!(
        "deploy site --publisher {} --to https://db.example",
        "0123456789abcdef".repeat(2)
    );
    let job = |option: &str| {
        let deployment = deploying(&format!("{common}{option}"));
        let deployment = deployment.settle(Path::new("none.toml")).unwrap();
        match deployment.way() {
            Way::Job(job) => (job.doing(), job.again(), deployment.older()),
            way @ Way::Joining(..) => panic!("{way:?}"),
        }
    };
    let refused = OlderGo::Refused;
    assert_eq!(job(""), (Doing::Putting, false, refused));
    assert_eq!(job(" --live"), (Doing::Recalling, false, refused));
    assert_eq!(job(" --after 3"), (Doing::Putting, true, refused));
    let meant = (Doing::Putting, false, OlderGo::Meant);
    assert_eq!(job(" --older-go"), meant);
}

#[test]
fn a_ci_job_deploys_without_a_key() {
    let id = "0123456789abcdef".repeat(2);
    let job = |line: &str| {
        let deployment = deploying(line).settle(Path::new("none.toml")).unwrap();
        deployment.way().clone()
    };
    let asks = |node: &str, space: &str, doing| {
        let whose = (space.parse().unwrap(), id.parse().unwrap());
        Way::Job(Job::new(node.parse().unwrap(), whose, (doing, Right::Live)))
    };
    let common = format!("deploy site --publisher {id} --to");
    for (key, dir) in [("", None), (" --key ci", Some(Path::new("ci")))] {
        let line = format!("{common} https://db.example{key}");
        let deployment = deploying(&line).settle(Path::new("none.toml")).unwrap();
        assert_eq!(deployment.machine().map(Keyed::dir), dir, "{line}");
    }
    assert_eq!(
        job(&format!("{common} https://db.example/")),
        asks("https://db.example", "default", Doing::Putting)
    );
    assert_eq!(
        job(&format!(
            "{common} http://127.0.0.1:80 --space games --audience"
        )),
        asks("http://127.0.0.1:80", "games", Doing::Telling)
    );
    for here in ["http://localhost:1", "http://[::1]:1"] {
        let puts = asks(here, "default", Doing::Putting);
        assert_eq!(job(&format!("{common} {here}")), puts);
    }
    for clear in [
        "http://db.example",
        "http://10.0.0.1",
        "ftp://localhost",
        "db.example",
        "https://db.example/path",
        "https://db.example/?a",
    ] {
        let line = format!("{common} {clear}");
        let value = clear.to_owned();
        let option = "--to";
        assert_eq!(parse(args(&line)), Err(UsageError::Value { option, value }));
    }
    let to = "--to https://db.example";
    for (bad, error) in [
        (to.to_owned(), UsageError::Without("--to", "--publisher")),
        (
            format!("--publisher {id}"),
            UsageError::Without("--publisher", "--to"),
        ),
        (
            "--dir c --charter r --audience".to_owned(),
            UsageError::Without("--audience", "--publisher"),
        ),
        (
            "--dir c --charter r --live".to_owned(),
            UsageError::Without("--live", "--publisher"),
        ),
        (
            "--dir c --charter r --after 3".to_owned(),
            UsageError::Without("--after", "--publisher"),
        ),
        ("--after".to_owned(), UsageError::Missing("--after")),
        (
            format!("{to} --publisher {id} --dir c"),
            UsageError::Both("--publisher", "--dir"),
        ),
        (
            "--dir c --charter r --pr 1".to_owned(),
            UsageError::Without("--pr", "--publisher"),
        ),
        ("--pr".to_owned(), UsageError::Missing("--pr")),
        ("--close".to_owned(), UsageError::Without("--close", "--pr")),
        (
            "--pr 1 --preview".to_owned(),
            UsageError::Both("--pr", "--preview"),
        ),
        (
            "--key ci --audience".to_owned(),
            UsageError::Both("--key", "--audience"),
        ),
        (
            "--key ci --live".to_owned(),
            UsageError::Both("--key", "--live"),
        ),
        (
            "--key ci --dir c --charter r".to_owned(),
            UsageError::Both("--key", "--dir"),
        ),
        ("--key".to_owned(), UsageError::Missing("--key")),
        ("--to".to_owned(), UsageError::Missing("--to")),
        ("--publisher".to_owned(), UsageError::Missing("--publisher")),
    ] {
        assert_eq!(parse(args(&format!("deploy site {bad}"))), Err(error));
    }
}

#[test]
fn what_a_line_says_not_the_settings_do() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("oleaph.toml");
    let id = "0123456789abcdef".repeat(2);
    let shows = "fedcba9876543210".repeat(2);
    let shop = format!("to = 'https://db.example'\npublisher = '{id}'\nfrom = 'out'");
    let settings = format!("[deploy.shop]\n{shop}\n[deploy.bare]\n{shop}\n");
    let settings = settings.replacen("from", &format!("pr-publisher = '{shows}'\nfrom"), 1);
    std::fs::write(&file, settings).unwrap();
    let job = |doing, right| {
        let previews = matches!(right, Right::PullRequest(_) | Right::Closing(_));
        let publisher = if previews { &shows } else { &id };
        let whose = (SpaceName::default_name(), publisher.parse().unwrap());
        Way::Job(Job::new(
            "https://db.example".parse().unwrap(),
            whose,
            (doing, right),
        ))
    };
    for (line, doing, right) in [
        ("", Doing::Putting, Right::Live),
        (" --audience", Doing::Telling, Right::Live),
        (" --preview", Doing::Putting, Right::Candidate),
        (" --pr 12", Doing::Putting, Right::PullRequest(12)),
        (" --close --pr 12", Doing::Putting, Right::Closing(12)),
        (
            " --pr 12 --audience",
            Doing::Telling,
            Right::PullRequest(12),
        ),
    ] {
        let settled = deploying(&format!("deploy shop{line}")).settle(&file);
        let settled = settled.unwrap();
        assert_eq!(settled.way(), &job(doing, right), "{line}");
        assert_eq!(settled.folder(), Path::new("out"), "{line}");
    }
    let own = deploying("deploy shop --from mine --dir c --charter r");
    let own = own.settle(&file).unwrap();
    assert!(matches!(own.way(), Way::Joining(..)), "as the line says");
    assert_eq!(own.folder(), Path::new("mine"), "as the line says");
    let lost = deploying("deploy site").settle(&file).unwrap_err();
    assert!(lost.to_string().contains("[deploy.site]"), "{lost}");
    let bare = deploying("deploy bare --pr 12").settle(&file).unwrap_err();
    assert!(bare.to_string().contains("pr-publisher"), "{bare}");
}

#[test]
fn the_settings_say_by_which_steps_a_version_goes_live() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("oleaph.toml");
    let id = "0123456789abcdef".repeat(2);
    let shop = format!("to = 'https://db.example'\npublisher = '{id}'");
    let settings =
        format!("[deploy.shop]\n{shop}\nrollout = '5% 1h'\n[deploy.own]\nrollout = '9% 1h'\n");
    std::fs::write(&file, settings).unwrap();
    let way = |line: &str| {
        let settled = deploying(&format!("deploy {line}")).settle(&file);
        settled.unwrap().way().clone()
    };
    let planned = |line: &str| match way(line) {
        Way::Job(job) => {
            let version = "3fa85f64a1b2".parse().unwrap();
            let began = job.began(version, &"shop".parse().unwrap());
            began.map(|said| said.split(" by ").last().unwrap().to_owned())
        }
        Way::Joining(_, Going::Live(Spread::Gradually(plan))) => Some(plan.to_string()),
        Way::Joining(_, Going::Live(_) | Going::Tried) => None,
    };
    let joins = "--dir c --charter r";
    for (line, plan) in [
        ("shop", Some("5% 1h")),
        ("shop --gradual", Some("5% 1h")),
        ("shop --now", None),
        ("shop --leaving 1", None),
        ("shop --preview", None),
        (&format!("own {joins}"), Some("9% 1h")),
        (&format!("own {joins} --now"), None),
        (&format!("own {joins} --preview"), None),
        (&format!("other {joins}"), None),
    ] {
        assert_eq!(planned(line).as_deref(), plan, "{line}");
    }
    let gradually = Spread::Gradually("5% 1h".parse().unwrap());
    for (line, wanted) in [
        ("shop", Wanted::live(gradually)),
        ("shop --now", Right::Live.into()),
        (
            "shop --leaving 1",
            Wanted::live(Spread::Leaving(Format::new(1))),
        ),
        ("shop --preview", Right::Candidate.into()),
    ] {
        let way = way(line);
        assert!(
            matches!(&way, Way::Job(job) if job.wanted() == wanted),
            "{line}: {way:?}"
        );
    }
    let nowhere = deploying("deploy own").settle(&file).unwrap_err();
    assert!(nowhere.to_string().contains("[deploy.own]"), "{nowhere}");
}

#[test]
fn a_daemon_line_parses() {
    let line = "daemon bot --dir c --charter r --space bots --discord-token t";
    let run = format!(
        "{line} --discord ws://g,http://a --redis 127.0.0.1:0 --app shop --app cart --app shop.market --app shop -- node --dir bot.js"
    );
    let Ok(Invocation::Daemon(resident)) = parse(args(&run)) else {
        panic!("parses");
    };
    assert_eq!(resident.daemon().to_string(), "bot", "daemon");
    assert_eq!(resident.joining().space().as_str(), "bots", "space");
    let redis = Some("127.0.0.1:0".parse().unwrap());
    assert_eq!(resident.redis(), redis, "redis");
    let apps: Vec<_> = resident.apps().map(Callee::host).collect();
    let hosts = ["cart", "shop", "shop.market"].map(|app| format!("{app}.oleaph.internal"));
    assert_eq!(apps, hosts, "each once");
    let Work::Events(Platform::Discord(discord)) = resident.work() else {
        panic!("a Discord bot");
    };
    assert_eq!(discord.token(), Path::new("t"), "token");
    assert_eq!(discord.at(), Some(("ws://g", "http://a")), "another one");
    let rest = args("--dir bot.js");
    assert_eq!(resident.program(), ("node", rest.as_slice()), "its own");
    let Ok(Invocation::Daemon(plain)) = parse(args(&format!("{line} -- node"))) else {
        panic!("parses");
    };
    assert!(
        matches!(plain.work(), Work::Events(Platform::Discord(bot)) if bot.at().is_none()),
        "the real Discord"
    );
    assert_eq!(plain.redis(), None, "none");
    assert_eq!(plain.apps().count(), 0, "none");
    for (bad, error) in [
        ("daemon".to_owned(), UsageError::Missing("daemon")),
        (
            "daemon a}b".to_owned(),
            UsageError::Value {
                option: "daemon",
                value: "a}b".to_owned(),
            },
        ),
        (line.to_owned(), UsageError::Missing("--")),
        (
            format!("{line} node"),
            UsageError::Option("node".to_owned()),
        ),
        (
            "daemon bot --dir c --charter r -- node".to_owned(),
            UsageError::Missing(
                "--discord-token, --slack-tokens, --telegram-token, --twitch-credentials or --serve",
            ),
        ),
        (
            format!("{line} --serve-space no.space -- node"),
            UsageError::Value {
                option: "--serve-space",
                value: "no.space".to_owned(),
            },
        ),
        (
            format!("{line} --app Shop! -- node"),
            UsageError::Value {
                option: "--app",
                value: "Shop!".to_owned(),
            },
        ),
        (
            format!("{line} --discord ws://g -- node"),
            UsageError::Value {
                option: "--discord",
                value: "ws://g".to_owned(),
            },
        ),
    ] {
        assert_eq!(parse(args(&bad)), Err(error), "{bad:?}");
    }
}

#[test]
fn a_daemon_serves_the_apps_of_its_space_beside_a_chat_or_alone() {
    let line = "daemon mailer --dir c --charter r";
    let work = |more: &str| {
        let parsed = parse(args(&format!("{line} {more} -- node")));
        let Ok(Invocation::Daemon(resident)) = parsed else {
            panic!("parses: {parsed:?}");
        };
        resident.work().clone()
    };
    let others = |all: &Work| -> Option<Vec<String>> {
        let others = all.askers()?.others();
        Some(others.map(ToString::to_string).collect())
    };
    let alone = work("--serve");
    assert!(matches!(alone, Work::Requests(_)), "alone");
    assert_eq!(others(&alone), Some(Vec::new()), "its own space's only");
    for more in [
        "--serve-space ledger --serve-space bank",
        "--serve-space bank --serve --serve-space ledger",
    ] {
        let named = work(more);
        assert!(matches!(named, Work::Requests(_)), "{more}");
        let spaces = vec!["bank".to_owned(), "ledger".to_owned()];
        assert_eq!(others(&named), Some(spaces), "{more}");
    }
    let Work::Events(chat) = work("--slack-tokens t") else {
        panic!("only a chat");
    };
    assert_eq!(others(&work("--slack-tokens t")), None);
    let both = Work::Both(chat, Askers::default());
    assert_eq!(work("--slack-tokens t --serve"), both, "both");
}

#[test]
fn a_daemon_line_for_slack_parses() {
    let line = "daemon bot --dir c --charter r --slack-tokens t";
    for (more, at) in [("", None), ("--slack http://s", Some("http://s"))] {
        let Ok(Invocation::Daemon(resident)) = parse(args(&format!("{line} {more} -- node")))
        else {
            panic!("parses");
        };
        let Work::Events(Platform::Slack(slack)) = resident.work() else {
            panic!("a Slack app");
        };
        assert_eq!(slack.tokens(), Path::new("t"), "tokens");
        assert_eq!(slack.at(), at, "where");
    }
    for (more, error) in [
        (
            "--discord-token d",
            UsageError::Both("--discord-token", "--slack-tokens"),
        ),
        (
            "--discord ws://g,http://a",
            UsageError::Without("--discord", "--discord-token"),
        ),
    ] {
        assert_eq!(
            parse(args(&format!("{line} {more} -- node"))),
            Err(error),
            "{more}"
        );
    }
    let mixed = "daemon bot --dir c --charter r --discord-token t --slack http://s -- node";
    let error = UsageError::Without("--slack", "--slack-tokens");
    assert_eq!(parse(args(mixed)), Err(error), "Discord with a Slack");
}

#[test]
fn a_daemon_line_for_telegram_parses() {
    let line = "daemon bot --dir c --charter r --telegram-token t";
    for (more, at) in [("", None), ("--telegram http://t", Some("http://t"))] {
        let Ok(Invocation::Daemon(resident)) = parse(args(&format!("{line} {more} -- node")))
        else {
            panic!("parses");
        };
        let Work::Events(Platform::Telegram(telegram)) = resident.work() else {
            panic!("a bot on Telegram");
        };
        assert_eq!(telegram.token(), Path::new("t"), "token");
        assert_eq!(telegram.at(), at, "where");
    }
    let both = UsageError::Both("--slack-tokens", "--telegram-token");
    let mixed = format!("{line} --slack-tokens s -- node");
    assert_eq!(parse(args(&mixed)), Err(both), "a bot of both");
    let alone = "daemon bot --dir c --charter r --slack-tokens s --telegram http://t -- node";
    let without = UsageError::Without("--telegram", "--telegram-token");
    assert_eq!(parse(args(alone)), Err(without), "Slack with a Telegram");
}

#[test]
fn a_daemon_line_for_twitch_parses() {
    let line = "daemon bot --dir c --charter r --twitch-credentials t";
    for (more, at) in [("", None), ("--twitch http://t", Some("http://t"))] {
        let Ok(Invocation::Daemon(resident)) = parse(args(&format!("{line} {more} -- node")))
        else {
            panic!("parses");
        };
        let Work::Events(Platform::Twitch(twitch)) = resident.work() else {
            panic!("a bot on Twitch");
        };
        assert_eq!(twitch.credentials(), Path::new("t"), "credentials");
        assert_eq!(twitch.at(), at, "where");
    }
}

#[test]
fn a_redis_line_parses() {
    let peer_key = NodeSecret::from_seed([2; 32]).transport_key();
    let line = format!(
        "redis --dir c --peer 2=127.0.0.1:7002,{peer_key} --space cache --listen 127.0.0.1:6380"
    );
    let Ok(Invocation::Redis(gateway)) = parse(args(&line)) else {
        panic!("parses");
    };
    assert_eq!(gateway.joining().space().as_str(), "cache", "space");
    assert_eq!(gateway.joining().entry().peers().len(), 1, "peer");
    assert_eq!(
        gateway.listen(),
        "127.0.0.1:6380".parse().unwrap(),
        "listen"
    );
    let Ok(Invocation::Redis(plain)) = parse(args("redis --dir c --charter r")) else {
        panic!("parses");
    };
    assert_eq!(plain.listen(), Gateway::DEFAULT_LISTEN, "the default port");
    assert_eq!(
        plain.joining().space(),
        &SpaceName::default_name(),
        "the default space"
    );
    for (bad, error) in [
        ("redis --dir c", UsageError::Missing("--peer")),
        ("redis --charter r", UsageError::Missing("--dir")),
        (
            "redis --dir c --charter r --listen",
            UsageError::Missing("--listen"),
        ),
        (
            "redis --dir c --charter r --listen x",
            UsageError::Value {
                option: "--listen",
                value: "x".to_owned(),
            },
        ),
        (
            "redis --dir c --charter r get",
            UsageError::Option("get".to_owned()),
        ),
    ] {
        assert_eq!(parse(args(bad)), Err(error), "{bad:?}");
    }
}

#[test]
fn a_bft_shard_is_rewound_against_its_charter() {
    let line = "rewind a --charter c --at 1970-01-01T00:00Z --to d";
    let Ok(Invocation::Rewind(rewinding)) = parse(args(line)) else {
        panic!("parses");
    };
    assert_eq!(rewinding.from(), [Place::Directory("a".into())]);
    assert_eq!(
        (rewinding.charter(), rewinding.to()),
        (Path::new("c"), Path::new("d"))
    );
    assert_eq!(rewinding.at(), "1970-01-01T00:00Z".parse().unwrap());
    assert_eq!(rewinding.shard(), None, "the charter's");
    let Ok(Invocation::Rewind(beside)) = parse(args(&format!("{line} --shard 93"))) else {
        panic!("parses");
    };
    assert_eq!(beside.shard(), Some(ShardId::new(93)));
    let bucket = "rewind https://h/b/c --archive-keys k --charter c --at 1970-01-01T00:00Z --to d";
    let Ok(Invocation::Rewind(keyed)) = parse(args(bucket)) else {
        panic!("parses");
    };
    let place = Place::Bucket("https://h/b/c".parse().unwrap(), "k".into());
    assert_eq!(keyed.from(), [place]);
    let several = "rewind a --charter c b --at 1970-01-01T00:00Z --to d";
    let Ok(Invocation::Rewind(several)) = parse(args(several)) else {
        panic!("parses");
    };
    let places = ["a", "b"].map(|name| Place::Directory(name.into()));
    assert_eq!(several.from(), places);
    let at = "--at 1970-01-01T00:00Z";
    for (bad, error) in [
        ("rewind".to_owned(), UsageError::Missing("archive")),
        (
            format!("rewind a {at} --to d"),
            UsageError::Missing("--charter"),
        ),
        (
            "rewind a --charter c --to d".to_owned(),
            UsageError::Missing("--at"),
        ),
        (
            format!("rewind a --charter c {at}"),
            UsageError::Missing("--to"),
        ),
        (
            format!("rewind a --charter c {at} --to"),
            UsageError::Missing("--to"),
        ),
        (
            "rewind a --found".to_owned(),
            UsageError::Option("--found".to_owned()),
        ),
    ] {
        assert_eq!(parse(args(&bad)), Err(error), "{bad:?}");
    }
}

#[test]
fn an_archive_may_be_sealed() {
    let sealed = |place| Place::Sealed(Box::new(place), "s".into());
    let directory = sealed(Place::Directory("a".into()));
    let bucket = Place::Bucket("https://h/b/c".parse().unwrap(), "k".into());
    let bucket = sealed(bucket);
    assert_eq!(
        parse(args("archive a --archive-seal s")),
        Ok(Invocation::Archive(directory.clone()))
    );
    for keys in [
        "--archive-seal s --archive-keys k",
        "--archive-keys k --archive-seal s",
    ] {
        let line = format!("reseal https://h/b/c {keys}");
        assert_eq!(parse(args(&line)), Ok(Invocation::Reseal(bucket.clone())));
    }
    assert_eq!(parse(args("seal s")), Ok(Invocation::Seal("s".into())));
    let rewind = "rewind a --archive-seal s --charter c --at 1970-01-01T00:00Z --to d";
    let Ok(Invocation::Rewind(rewinding)) = parse(args(rewind)) else {
        panic!("parses");
    };
    assert_eq!(rewinding.from(), std::slice::from_ref(&directory));
    let run = "run --id 4 --dir d --listen [::1]:1";
    let line = format!("{run} --archive https://h/b/c --archive-keys k --archive-seal s");
    let Ok(Invocation::Run(sending)) = parse(args(&line)) else {
        panic!("parses");
    };
    assert_eq!(sending.archive().map(Archival::place), Some(&bucket));
    let restore = format!("{run} --restore a --at 1970-01-01T00:00Z --archive-seal s");
    let Ok(Invocation::Run(restoring)) = parse(args(&restore)) else {
        panic!("parses");
    };
    let epoch = "1970-01-01T00:00Z".parse().unwrap();
    assert_eq!(restoring.start(), &Start::Rewind(directory, epoch));
    for (bad, error) in [
        ("reseal a", UsageError::Without("reseal", "--archive-seal")),
        ("reseal", UsageError::Missing("reseal")),
        ("seal", UsageError::Missing("seal")),
        ("seal s t", UsageError::Option("t".to_owned())),
        (
            "archive a --archive-seal",
            UsageError::Missing("--archive-seal"),
        ),
        (
            "run --id 4 --dir d --listen [::1]:1 --archive-seal s",
            UsageError::Without("--archive-seal", "--archive"),
        ),
    ] {
        assert_eq!(parse(args(bad)), Err(error), "{bad:?}");
    }
}

#[test]
fn a_recovery_key_is_made_and_used() {
    for good in [
        "recovery r --archive-seal s",
        "recovery r --split 2/3 --archive-seal s",
    ] {
        let parsed = parse(args(good));
        assert!(matches!(parsed, Ok(Invocation::Recovery(_))), "{good}");
    }
    for good in [
        "recover a --recovery r.1 --recovery r.3 --to s",
        "recover https://h/b/c --archive-keys k --recovery r --to s",
    ] {
        let parsed = parse(args(good));
        assert!(matches!(parsed, Ok(Invocation::Recover(_))), "{good}");
    }
    let misread = UsageError::Value {
        option: "--split",
        value: "1/3".to_owned(),
    };
    for (bad, error) in [
        ("recovery", UsageError::Missing("recovery")),
        (
            "recovery r",
            UsageError::Without("recovery", "--archive-seal"),
        ),
        ("recovery r --archive-seal s --split 1/3", misread),
        ("recovery r x", UsageError::Option("x".to_owned())),
        ("program", UsageError::Missing("program")),
        ("program a --to", UsageError::Missing("--to")),
        (
            "program a --sha256 0",
            UsageError::Without("--sha256", "--to"),
        ),
        ("program a x", UsageError::Option("x".to_owned())),
        ("replay", UsageError::Missing("replay")),
        ("replay a --charter", UsageError::Missing("--charter")),
        ("replay a x", UsageError::Option("x".to_owned())),
        ("recover", UsageError::Missing("recover")),
        ("recover a --to s", UsageError::Missing("--recovery")),
        ("recover a --recovery r", UsageError::Missing("--to")),
        ("recover a x", UsageError::Option("x".to_owned())),
    ] {
        assert_eq!(parse(args(bad)), Err(error), "{bad:?}");
    }
}

//= docs/backup.md#backup-and-restore
//# It goes back seven days, or as many as `--archive-days <n>` says.
#[test]
fn an_archive_is_looked_at_alone() {
    assert_eq!(
        parse(args("archive a")),
        Ok(Invocation::Archive(Place::Directory("a".into())))
    );
    let line = "run --id 4 --dir d --listen [::1]:1 --archive a";
    let Ok(Invocation::Run(archiving)) = parse(args(line)) else {
        panic!("parses");
    };
    let week = Duration::from_hours(7 * 24);
    assert_eq!(archiving.archive().map(Archival::kept), Some(week));
    let bucket = Place::Bucket("https://h/b/c".parse().unwrap(), "k".into());
    assert_eq!(
        parse(args("archive https://h/b/c --archive-keys k")),
        Ok(Invocation::Archive(bucket.clone()))
    );
    let rewind = "run --id 4 --dir d --listen [::1]:1 --archive-keys k --archive a --restore https://h/b/c/ --at 1970-01-01T00:00Z";
    let Ok(Invocation::Run(rewinding)) = parse(args(rewind)) else {
        panic!("parses");
    };
    let epoch = "1970-01-01T00:00Z".parse().unwrap();
    assert_eq!(rewinding.start(), &Start::Rewind(bucket.clone(), epoch));
    let send = "run --id 4 --dir d --listen [::1]:1 --archive https://h/b/c --archive-keys k";
    let Ok(Invocation::Run(sending)) = parse(args(send)) else {
        panic!("parses");
    };
    assert_eq!(sending.archive().map(Archival::place), Some(&bucket));
    for (bad, error) in [
        (
            "archive https://h/b",
            UsageError::Without("archive", "--archive-keys"),
        ),
        (
            "run --id 4 --dir d --listen [::1]:1 --archive https://h/b",
            UsageError::Without("--archive", "--archive-keys"),
        ),
        (
            "run --id 4 --dir d --listen [::1]:1 --archive a --archive-keys k",
            UsageError::Without("--archive-keys", "--archive"),
        ),
        (
            "archive s3://b --archive-keys k",
            UsageError::Value {
                option: "archive",
                value: "s3://b".to_owned(),
            },
        ),
        (
            "archive a --archive-keys",
            UsageError::Missing("--archive-keys"),
        ),
        (
            "archive a --archive-keys k b",
            UsageError::Option("b".to_owned()),
        ),
        (
            "run --id 4 --dir d --listen [::1]:1 --archive-days 3",
            UsageError::Without("--archive-days", "--archive"),
        ),
        ("archive", UsageError::Missing("archive")),
        ("archive a b", UsageError::Option("b".to_owned())),
        (
            "run --id 4 --dir d --listen [::1]:1 --at 1970-01-01T00:00Z",
            UsageError::Without("--at", "--restore"),
        ),
    ] {
        assert_eq!(parse(args(bad)), Err(error), "{bad}");
    }
}

#[test]
fn bad_lines_say_what_is_wrong() {
    for (line, error) in [
        ("", UsageError::Command),
        ("serve", UsageError::Command),
        ("--version 1", UsageError::Option("1".to_owned())),
        ("key", UsageError::Missing("key")),
        ("key a b", UsageError::Option("b".to_owned())),
        (
            "run --dir d --listen 127.0.0.1:1",
            UsageError::Missing("--id"),
        ),
        (
            "run --id 1 --listen 127.0.0.1:1",
            UsageError::Missing("--dir"),
        ),
        ("run --id 1 --dir d", UsageError::Missing("--listen")),
        ("run --restore", UsageError::Missing("--restore")),
        ("run --id", UsageError::Missing("--id")),
        (
            "run --id 1 --verbose",
            UsageError::Option("--verbose".to_owned()),
        ),
        (
            "run --id one",
            UsageError::Value {
                option: "--id",
                value: "one".to_owned(),
            },
        ),
        (
            "run --peer 2=127.0.0.1:1",
            UsageError::Value {
                option: "--peer",
                value: "2=127.0.0.1:1".to_owned(),
            },
        ),
        (
            "run --split-busier 5000",
            UsageError::Value {
                option: "--split-busier",
                value: "5000".to_owned(),
            },
        ),
        (
            "run --split-busier 0,1",
            UsageError::Value {
                option: "--split-busier",
                value: "0,1".to_owned(),
            },
        ),
        (
            "run --split-above 0",
            UsageError::Value {
                option: "--split-above",
                value: "0".to_owned(),
            },
        ),
        (
            "run --client ed25519:00",
            UsageError::Value {
                option: "--client",
                value: "ed25519:00".to_owned(),
            },
        ),
    ] {
        assert_eq!(parse(args(line)), Err(error), "{line:?}");
    }
}

#[test]
fn a_line_asks_for_the_version() {
    assert_eq!(parse(args("--version")), Ok(Invocation::Version));
    assert_eq!(parse(args("-V")), Ok(Invocation::Version));
}

#[test]
fn a_line_names_the_key_to_show() {
    assert_eq!(
        parse(args("key n1")),
        Ok(Invocation::Key("n1".into(), KeyPurpose::Transport)),
        "key"
    );
    assert_eq!(
        parse(args("key n1 --secret")),
        Ok(Invocation::Secret("n1".into())),
        "key"
    );
    assert_eq!(
        parse(args("key n1 --url db:7000")),
        Ok(Invocation::Url("n1".into(), "db:7000".parse().unwrap())),
        "key"
    );
    let nowhere = parse(args("key n1 --url db")).unwrap_err().to_string();
    assert!(nowhere.contains("--url"), "{nowhere}");
    assert_eq!(
        parse(args("key n1 --enrolment")),
        Ok(Invocation::Key("n1".into(), KeyPurpose::Enrolment)),
        "enrolment key"
    );
    assert_eq!(
        parse(args("key n1 --vote 40")),
        Ok(Invocation::Vote(
            "n1".into(),
            Seating::Charter(ShardId::new(40))
        )),
        "vote key"
    );
    assert_eq!(
        parse(args("key n1 --vote")),
        Err(UsageError::Missing("--vote")),
        "no seat"
    );
    assert_eq!(
        parse(args("key n1 --caller")),
        Ok(Invocation::Principal("n1".into(), KeyPurpose::Caller)),
        "caller"
    );
    assert_eq!(
        parse(args("key n1 --caller-key")),
        Ok(Invocation::Key("n1".into(), KeyPurpose::Caller)),
        "the caller's key, an operator's"
    );
    assert_eq!(
        parse(args("key n1 --publisher")),
        Ok(Invocation::Principal("n1".into(), KeyPurpose::Publishing)),
        "whoever puts apps"
    );
    assert_eq!(
        parse(args("key n1 --wal")),
        Err(UsageError::Option("--wal".to_owned())),
        "no other key"
    );
    assert_eq!(
        parse(args("key n1 --enrolment more")),
        Err(UsageError::Option("more".to_owned())),
        "nothing after"
    );
}

#[test]
fn a_shard_splits_above_the_ceiling_of_where_it_keeps_its_keys() {
    let mut state = ShardState::default();
    let batch = WriteBatch::new()
        .put("a", "1")
        .put("b", "2")
        .put("c", "3")
        .put("d", "4");
    let _put = state.apply(Version::new(1), Command::Kv(batch)).sure();
    let four = Reading::from(&state);
    let footprint = four.footprint().sure().bytes();
    let low = Ceilings::new(ceiling(footprint - 1), ceiling(footprint));
    assert_eq!(
        low.split_point(four).sure(),
        Some(b"c".to_vec()),
        "in memory"
    );
    let high = Ceilings::new(ceiling(footprint), ceiling(footprint - 1));
    assert_eq!(
        high.split_point(four).sure(),
        None,
        "not by the pages' ceiling"
    );
    assert_eq!(
        high.of(Keeping::InPages),
        ceiling(footprint - 1),
        "in pages"
    );
    assert_eq!(Ceilings::default(), Ceilings::DEFAULT, "default");
    assert_eq!(
        Ceilings::DEFAULT.of(Keeping::InPages),
        Ceiling::PAGED,
        "8 GiB"
    );
    assert_eq!(
        Ceilings::DEFAULT.of(Keeping::InMemory),
        Ceiling::DEFAULT,
        "512 MiB"
    );
    assert_eq!(Ceiling::PAGED.bytes().get(), 8 << 30, "8 GiB it is");
}

#[test]
fn a_repository_is_linked_as_the_line_says() {
    let link = |rest: &str| -> (Joining, Linking) {
        let line = format!("link site --dir c --charter r {rest}");
        let Ok(Invocation::Link(linking)) = parse(args(&line)) else {
            panic!("{line}");
        };
        *linking
    };
    let (joining, least) = link("--to https://db.example");
    assert_eq!(joining.space().to_string(), "default");
    assert_eq!(least.authority(), None);
    let origin: Repository = "https://github.com/octocat/shop".parse().unwrap();
    let its = Wish::new("site".parse().unwrap(), origin.clone());
    let mut usual = its.clone();
    usual.publishing = Publishing::Candidate;
    let here = || Ok::<_, &str>(origin.clone());
    assert_eq!(least.wish(here, Publishing::Live), Ok(its.clone()));
    assert_eq!(least.wish(here, Publishing::Candidate), Ok(usual));
    let (_, live) = link("--to https://db.example --live");
    assert_eq!(live.wish(here, Publishing::Candidate), Ok(its));
    let unknown = least.wish(|| Err("no remote"), Publishing::Live);
    assert_eq!(unknown, Err("no remote"));

    let (there, all) = link(
        "--space games --to http://[::1]:8080 --repository git@github.com:octocat/site.git \
         --branch trunk --candidate --bucket pages --build make --ca own.pem",
    );
    let ids = [[1; 16], [2; 16]].map(PublisherId::new);
    let section = format!(
        "[deploy.site]\nto = \"http://[::1]:8080\"\nspace = \"games\"\npublisher = \"{}\"\n\
         pr-publisher = \"{}\"\n",
        ids[0], ids[1]
    );
    assert_eq!(all.section(ids), section);
    assert_eq!(there.space().to_string(), "games");
    let named = "https://github.com/octocat/site".parse().unwrap();
    let mut wish = Wish::new("site".parse().unwrap(), named);
    wish.branch = Some("trunk".parse().unwrap());
    wish.publishing = Publishing::Candidate;
    wish.bucket = Some("pages".parse().unwrap());
    "make".clone_into(&mut wish.build);
    assert_eq!(all.wish(|| Err("not asked"), Publishing::Live), Ok(wish));
    assert_eq!(all.authority(), Some(Path::new("own.pem")));

    let to = "--to https://db.example";
    for (bad, error) in [
        ("link".to_owned(), UsageError::Missing("link <app>")),
        (
            "link site --dir c --charter r".to_owned(),
            UsageError::Missing("--to"),
        ),
        (
            format!("link site {to} --branch"),
            UsageError::Missing("--branch"),
        ),
        (
            format!("link site {to} --pr"),
            UsageError::Option("--pr".to_owned()),
        ),
    ] {
        assert_eq!(parse(args(&bad)), Err(error), "{bad}");
    }
    for bad in ["--repository octocat", "--branch a*", "--to db"] {
        assert!(parse(args(&format!("link site {bad}"))).is_err(), "{bad}");
    }
}

#[test]
fn an_archive_is_played_again_with_the_charters_of_its_shards() {
    let parsed = |given: &str| match parse(args(given)) {
        Ok(Invocation::Replay(replaying)) => replaying,
        other => panic!("{given}: {other:?}"),
    };
    let plain = parsed("replay a");
    assert!(plain.charters().is_empty(), "it has none");
    assert_eq!(plain.telling(), Telling::Shards);
    let each = parsed("replay https://h/b/c --archive-keys k --charter x --each --charter y");
    assert_eq!(each.charters(), ["x", "y"].map(PathBuf::from));
    assert_eq!(each.telling(), Telling::Each);
}
