use oleaph_codec::Reader;
use oleaph_storage::Digest;
use proptest::prelude::*;

use super::*;

/// Where a version came from.
const ORIGIN: &str = "gitlab https://gitlab.com 20 acme/shop pr:7 72e129e4 4711 65";

fn authors() -> impl Strategy<Value = Author> {
    prop_oneof![
        Just(Author::Operator),
        any::<[u8; 29]>()
            .prop_map(|bytes| Author::Controller(Principal::from_bytes(&bytes).unwrap())),
        any::<[u8; 16]>()
            .prop_map(|id| Author::Publisher(PublisherId::new(id), ORIGIN.parse().unwrap())),
        any::<(u32, u32)>()
            .prop_map(|(new, old)| Author::Rollout(format!("{new}/{old}").parse().unwrap())),
        prop::sample::select(vec![Verdict::Onward, Verdict::Failing, Verdict::Elsewhere])
            .prop_map(Author::Committee),
    ]
}

fn entries() -> impl Strategy<Value = Entry> {
    let changes = prop_oneof![
        Just(Change::Live),
        Just(Change::Tried),
        Just(Change::Switched),
        Just(Change::Stopped),
        Just(Change::Held),
        Just(Change::Resumed),
        Just("pauses:/a@7".parse().unwrap()),
        (1_u16..=10_000).prop_map(|share| {
            let share = Share::decode(&mut Reader::new(&share.to_le_bytes()));
            Change::Shared(share.unwrap())
        }),
    ];
    let versions = any::<[u8; 4]>().prop_map(|seed| Edition::of(Digest::component(&seed)));
    (any::<u64>(), changes, versions, authors())
        .prop_map(|(at, change, version, by)| Entry::new(at, (change, version), by))
}

fn histories() -> impl Strategy<Value = History> {
    proptest::collection::vec(entries(), 0..4).prop_map(History::new)
}

proptest! {
    #[test]
    fn a_history_reads_as_it_is_written(history in histories()) {
        prop_assert_eq!(history.to_string().parse(), Ok(history));
    }
}

#[test]
fn an_entry_is_a_line() {
    let version = Edition::of(Digest::component(b"one"));
    let publisher = format!("publisher {} {ORIGIN}", "01".repeat(16));
    for (change, by) in [
        ("live", "operator"),
        ("tried", "controller 2vxsx-fae"),
        ("switched", &publisher),
        ("2.5%", "operator"),
        ("100%", "operator"),
        ("stopped", "operator"),
        ("paused:POST+/login@7", "operator"),
        ("unpaused:/*", "operator"),
        ("50%", "committee onward"),
        ("stopped", "committee failing"),
        ("stopped", "committee elsewhere"),
    ] {
        let text = format!("12 {change} {version} {by}");
        let entry: Entry = text.parse().unwrap();
        assert_eq!((entry.at(), entry.version()), (12, version));
        assert_eq!(entry.change().to_string(), change);
        assert_eq!(entry.by().to_string(), by);
        assert_eq!(entry.to_string(), text);
    }
    for bad in [
        "",
        "12 live",
        "x live 000000000000 operator",
        "12 dead 000000000000 operator",
        "12 101% 000000000000 operator",
        "12 live 0 operator",
        "12 live 000000000000 nobody",
        "12 live 000000000000 operator 2vxsx-fae",
        "12 live 000000000000 controller 1",
        "12 live 000000000000 publisher 1",
        "12 live 000000000000 committee",
        "12 live 000000000000 committee 1",
    ] {
        assert_eq!(bad.parse::<Entry>(), Err(BadEntry), "{bad}");
    }
}
