use crate::across::Deadline;
use crate::command::body::{Access, Digest};
use oleaph_codec::{DecodeError, Reader};
use oleaph_data::Format;
use proptest::prelude::*;

use super::{
    AppName, BadCurb, BadFuel, BadWriters, Bodies, Curb, Debut, Editions, Fuel, Grant, Grants,
    Heap, Install, Limits, Lineup, Listed, Manifest, Packed, Pause, Pauses, Pausing, ReadFuel,
    Reads, Revision, Searchable, Sizes, Start, Steer, Writers,
};

fn names() -> impl Strategy<Value = AppName> {
    "[a-z]([a-z0-9-]{0,61}[a-z0-9])?".prop_map(|name| name.parse().unwrap())
}

fn manifests() -> impl Strategy<Value = Manifest> {
    let parts = prop::collection::vec(any::<[u8; 20]>().prop_map(Digest::new), 0..4);
    (any::<[u8; 20]>(), parts).prop_map(|(body, parts)| Manifest::new(Digest::new(body), parts))
}

fn debuts() -> impl Strategy<Value = Debut> {
    prop_oneof![
        Just(Debut::Live),
        Just(Debut::Trial),
        any::<u32>().prop_map(|format| Debut::Leaving(Format::new(format))),
    ]
}

fn listed() -> impl Strategy<Value = Listed> {
    prop::collection::vec(any::<[u8; 20]>(), 0..6).prop_map(|digests| {
        let mut digests = digests.into_iter().map(Digest::new);
        let Some(live) = digests.next() else {
            return Listed::Awaited;
        };
        let mut editions = Editions::new(live);
        for (digest, debut) in digests.zip([Debut::Live, Debut::Trial].into_iter().cycle()) {
            editions.take(digest, debut);
        }
        Listed::Recorded(editions)
    })
}

fn installs() -> impl Strategy<Value = Install> {
    prop_oneof![
        (names(), prop::collection::vec(any::<u8>(), 0..16))
            .prop_map(|(app, body)| Install::App { app, body }),
        names().prop_map(Install::Removal),
        names().prop_map(Install::Erasure),
        prop_oneof![Just(Writers::Anyone), Just(Writers::Apps)].prop_map(Install::Writers),
        any::<u64>().prop_map(|fuel| Install::Fuel(Fuel::new(fuel))),
        (0..=Fuel::MOST.get())
            .prop_map(|fuel| Install::ReadFuel(ReadFuel::new(Fuel::new(fuel)).unwrap())),
        (1..=512_u16).prop_map(|heap| Install::Heap(Heap::new(heap).unwrap())),
        (1..=32_u16, 1..=32_u16).prop_map(|(request, response)| {
            Install::Bodies(Bodies::new(request, response).unwrap())
        }),
        prop_oneof![
            Just(Searchable::Not),
            Just(Searchable::Text),
            Just(Searchable::Reranked),
            Just(Searchable::Judged)
        ]
        .prop_map(Install::Searchable),
        granting(),
        (
            names(),
            prop_oneof![Just(Curb::Free), Just(Curb::Full), Just(Curb::Exhausted)]
        )
            .prop_map(|(app, curb)| Install::Curb { app, curb }),
        (
            names(),
            prop_oneof![Just(Reads::Agreed), Just(Reads::OneNode)]
        )
            .prop_map(|(app, reads)| Install::Reads { app, reads }),
        (
            names(),
            prop::option::of(0..u64::MAX),
            prop::option::of(0..u64::MAX)
        )
            .prop_map(|(app, stored, burned)| {
                let shown =
                    |limit: Option<u64>| limit.map_or_else(|| "none".to_owned(), |n| n.to_string());
                let limits: Limits = format!("stores {} burns {}", shown(stored), shown(burned))
                    .parse()
                    .unwrap();
                Install::Limits { app, limits }
            }),
        (
            0..=100_u64 << 20,
            0..=100_u64 << 20,
            0..=1_000_000_u64,
            0..=20_000_u64
        )
            .prop_map(|(body, code, functions, globals)| {
                let sizes: Sizes =
                    format!("body {body} code {code} functions {functions} globals {globals}")
                        .parse()
                        .unwrap();
                Install::Sizes(sizes)
            }),
        prop::collection::vec(any::<u8>(), 0..32)
            .prop_map(|bytes| Install::Part(Packed::kept(&bytes))),
        (names(), manifests(), debuts()).prop_map(|(app, manifest, debut)| Install::Assembly {
            app,
            debut,
            manifest,
        }),
        manifests().prop_map(Install::Preparation),
        (
            any::<u64>(),
            prop::collection::btree_map(names(), listed(), 0..4)
        )
            .prop_map(|(changes, apps)| {
                Install::Versions(Lineup::new(Revision::new(changes), apps))
            }),
        (any::<u64>(), names(), any::<[u8; 20]>(), any::<u64>()).prop_map(
            |(changes, app, digest, number)| Install::Setup {
                revision: Revision::new(changes),
                app,
                editions: Editions::new(Digest::new(digest)).at(Start::Starting(number)),
            }
        ),
        (names(), prop::collection::vec(any::<u8>(), 0..32), debuts())
            .prop_map(|(app, body, debut)| Install::of((app, body), debut)),
        (names(), any::<[u8; 20]>()).prop_map(|(app, digest)| Install::Switch {
            app,
            digest: Digest::new(digest),
        }),
        publishing(),
        (names(), pausings()).prop_map(|(app, pausing)| Install::Pause { app, pausing }),
        (names(), steers()).prop_map(|(app, steer)| Install::Steer { app, steer }),
    ]
}

/// What changes of what nobody may ask an app.
fn pausings() -> impl Strategy<Value = Pausing> {
    let asked = prop_oneof![Just("/*"), Just("POST /login"), Just("/posts/:any")];
    let until = any::<u32>().prop_map(|millis| Deadline::from_millis(millis.into()));
    (asked, until, 0..3).prop_map(|(asked, until, how)| {
        let asked = asked.parse().unwrap();
        let mut pauses = Pauses::NONE;
        match how {
            0 => Pausing::Lift(asked),
            1 => Pausing::Also(Pause::new(asked, until)),
            _ => {
                pauses.change(Pausing::Also(Pause::new(asked, until)));
                Pausing::Only(pauses)
            }
        }
    })
}

/// What an app may reach outside its area.
fn granting() -> impl Strategy<Value = Install> {
    (
        names(),
        prop::collection::vec(
            (prop::collection::vec(any::<u8>(), 0..8), any::<bool>()),
            0..4,
        ),
    )
        .prop_map(|(app, grants)| Install::Grants {
            app,
            grants: Grants::new(grants.into_iter().map(|(prefix, write)| {
                Grant::new(prefix, if write { Access::Write } else { Access::Read })
            })),
        })
}

/// What a controller says of a version on its way.
fn steers() -> impl Strategy<Value = Steer> {
    let digests = any::<[[u8; 20]; 2]>();
    let begin = (any::<u64>(), digests).prop_map(|(turn, [digest, base])| Steer::Begin {
        turn,
        digest: Digest::new(digest),
        base: Digest::new(base),
        plan: "shadow 1m, 5% 10m, 50% 1h".parse().unwrap(),
    });
    prop_oneof![
        begin,
        (any::<u64>(), any::<u8>()).prop_map(|(turn, nth)| Steer::Next { turn, nth }),
        any::<u64>().prop_map(Steer::Hold),
        any::<u64>().prop_map(Steer::Resume),
        any::<u64>().prop_map(Steer::Stop),
    ]
}

/// Those by which a controller lets jobs put versions of an app.
fn publishing() -> impl Strategy<Value = Install> {
    prop_oneof![
        (
            names(),
            any::<[u8; 16]>(),
            prop::option::of("[a-z]{3,9}"),
            ".{0,32}"
        )
            .prop_map(|(app, publisher, bucket, line)| Install::Enrolment {
                app,
                publisher,
                bucket: bucket.map(|name| name.parse().unwrap()),
                line: line.into(),
            }),
        any::<[u8; 16]>().prop_map(Install::Dismissal),
        (names(), any::<[u8; 20]>(), any::<u64>()).prop_map(|(app, digest, turn)| {
            Install::Approval {
                app,
                digest: Digest::new(digest),
                turn,
            }
        }),
    ]
}

#[test]
fn curbs_read_as_they_show() {
    for curb in [Curb::Free, Curb::Full, Curb::Exhausted] {
        assert_eq!(curb.to_string().parse(), Ok(curb));
    }
    assert_eq!("within".parse::<Curb>(), Err(BadCurb));
}

#[test]
fn damaged_installs_do_not_decode() {
    assert_eq!(
        Install::decode(&mut Reader::new(&[99])),
        Err(DecodeError::Tag(99)),
        "an unknown change"
    );
    assert_eq!(
        Install::decode(&mut Reader::new(&[2, 7])),
        Err(DecodeError::Tag(7)),
        "unknown writers"
    );
    assert_eq!(
        Install::decode(&mut Reader::new(&[1, 2, 0, 0, 0, b'a', b'-'])),
        Err(DecodeError::Invalid),
        "not a name"
    );
}

proptest! {
    #[test]
    fn installs_round_trip(install in installs()) {
        let mut out = Vec::new();
        install.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        prop_assert_eq!(Install::decode(&mut reader), Ok(install));
        prop_assert!(reader.finish().is_ok());
    }
}

#[test]
fn writers_read_and_show() {
    for writers in [Writers::Anyone, Writers::Apps] {
        assert_eq!(writers.to_string().parse(), Ok(writers));
    }
    assert_eq!(Writers::Apps.to_string(), "apps");
    assert_eq!(Writers::Anyone.to_string(), "anyone");
    assert_eq!("all".parse::<Writers>(), Err(BadWriters));
    assert_eq!(Writers::default(), Writers::Anyone);
}

#[test]
fn fuel_reads_and_shows() {
    let fuel: Fuel = "1000".parse().unwrap();
    assert_eq!(
        (fuel, fuel.get(), fuel.to_string()),
        (Fuel::new(1000), 1000, "1000".to_owned())
    );
    assert_eq!("lots".parse::<Fuel>(), Err(BadFuel));
    assert_eq!("-1".parse::<Fuel>(), Err(BadFuel));
    assert_eq!(Fuel::default(), Fuel::DEFAULT);
    assert_eq!(Fuel::DEFAULT.get(), 1_000_000_000, "a billion");
    assert_eq!("10000000000".parse(), Ok(Fuel::MOST));
    assert_eq!("10000000001".parse::<Fuel>(), Err(BadFuel), "too much");
}

#[test]
fn the_fuel_of_reads_is_the_most_of_any_at_most() {
    let fuel: ReadFuel = "1000".parse().unwrap();
    assert_eq!(
        (fuel.fuel(), fuel.to_string()),
        (Fuel::new(1000), "1000".to_owned())
    );
    assert_eq!(ReadFuel::default().fuel().get(), 5_000_000_000);
    assert_eq!("10000000000".parse(), Ok(ReadFuel::MOST));
    assert_eq!("10000000001".parse::<ReadFuel>(), Err(BadFuel), "too much");
    let beyond = Fuel::new(Fuel::MOST.get() + 1);
    assert_eq!(ReadFuel::new(beyond), Err(BadFuel));
    let mut encoded = Vec::new();
    Install::ReadFuel(ReadFuel::MOST)
        .encode(&mut encoded)
        .unwrap();
    encoded.truncate(1);
    encoded.extend_from_slice(&beyond.get().to_le_bytes());
    let decoded = Install::decode(&mut Reader::new(&encoded));
    assert_eq!(decoded, Err(DecodeError::Invalid), "from a writer");
}

#[test]
fn a_version_comes_as_its_install_says() {
    let (app, body) = ("shop".parse::<AppName>().unwrap(), b"body".to_vec());
    let leaving = Debut::Leaving(Format::new(3));
    for (debut, is_live) in [(Debut::Live, true), (Debut::Trial, false), (leaving, true)] {
        let install = Install::of((app.clone(), body.clone()), debut);
        assert_eq!(install.version(), Some((&app, body.as_slice(), debut)));
        assert_eq!(debut.is_live(), is_live);
        assert_eq!(debut.leaves(Format::new(3)), debut == leaving);
        assert!(!debut.leaves(Format::new(2)));
    }
    assert_eq!(Install::Removal(app).version(), None);
}
