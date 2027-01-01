use super::{Flaw, FlawId, Index, Page, fix};
use crate::GoVersion;

const INDEX: &str = r#"[
    {"path": "example.com/m", "vulns": [{"id": "GO-9", "modified": "2026-01-01T00:00:00Z"}]},
    {"path": "toolchain", "vulns": [{"id": "GO-3", "fixed": "1.27.6"}]},
    {"path": "stdlib", "vulns": [
        {"id": "GO-1", "modified": "2026-01-01T00:00:00Z", "fixed": "1.28.0-rc.2"},
        {"id": "GO-2", "fixed": "1.27.4"},
        {"id": "GO-4"},
        {"id": "GO-5"}]}]"#;

const PAGES: [(&str, &str); 4] = [
    (
        "GO-1",
        r#"{"id": "GO-1", "summary": "Requests in net/http", "affected": [
            {"package": {"name": "toolchain", "ecosystem": "Go"},
             "ranges": [{"type": "SEMVER", "events": [{"introduced": "0"}]}]},
            {"package": {"name": "stdlib", "ecosystem": "Go"},
             "ranges": [{"type": "SEMVER", "events": [
                {"introduced": "0"}, {"fixed": "1.26.9"},
                {"introduced": "1.27.0-0"}, {"fixed": "1.27.7"},
                {"introduced": "1.28.0-0"}, {"fixed": "1.28.0-rc.2"}]}]}]}"#,
    ),
    (
        "GO-2",
        r#"{"affected": [{"package": {"name": "stdlib"}, "ranges": [{"events": [
            {"introduced": "1.27.2"}, {"limit": "3"}, {"fixed": "1.27.4"}]}]}]}"#,
    ),
    (
        "GO-4",
        r#"{"withdrawn": "2026-01-01T00:00:00Z", "affected": [{"package": {"name": "stdlib"},
            "ranges": [{"events": [{"introduced": "0"}]}]}]}"#,
    ),
    (
        "GO-5",
        r#"{"affected": [{"package": {"name": "stdlib"}, "ranges": [{"events": [
            {"introduced": "0"}, {"fixed": "1.26.0"}, {"introduced": "1.29.0-0"}]}]}]}"#,
    ),
];

fn go(text: &str) -> GoVersion {
    text.parse().unwrap()
}

fn flaws(version: &str) -> Vec<Flaw> {
    let index = Index::read(INDEX.as_bytes()).unwrap();
    let named = index.may_have(go(version));
    let found = named.into_iter().filter_map(|id| {
        let (_, page) = PAGES.iter().find(|(name, _)| *name == id.as_str()).unwrap();
        Page::read(page.as_bytes()).unwrap().of(id, go(version))
    });
    found.collect()
}

#[test]
fn an_app_has_the_flaws_of_the_line_it_was_built_with() {
    for (version, expected, fixing) in [
        (
            "go1.27.5",
            &[("GO-1", Some("go1.27.7"))][..],
            Some("go1.27.7"),
        ),
        (
            "go1.27.3",
            &[("GO-1", Some("go1.27.7")), ("GO-2", Some("go1.27.4"))],
            Some("go1.27.7"),
        ),
        ("go1.27.7", &[], None),
        ("go1.26.9", &[], None),
        // The next version without the flaw is of another line.
        ("go1.25.3", &[("GO-1", None), ("GO-5", None)], None),
        (
            "go1.28rc1",
            &[("GO-1", Some("go1.28rc2"))],
            Some("go1.28rc2"),
        ),
        ("go1.28.0", &[], None),
        // One that is not fixed at all.
        ("go1.29.0", &[("GO-5", None)], None),
    ] {
        let found = flaws(version);
        let told: Vec<_> = found
            .iter()
            .map(|flaw| (flaw.id().as_str(), flaw.fixed()))
            .collect();
        let expected: Vec<_> = expected
            .iter()
            .map(|(id, fixed)| (*id, fixed.map(go)))
            .collect();
        assert_eq!(told, expected, "{version}");
        assert_eq!(fix(&found), fixing.map(go), "{version}");
    }
    assert_eq!(flaws("go1.27.5")[0].summary(), "Requests in net/http");
}

#[test]
fn only_what_may_concern_a_version_is_asked_for() {
    let index = Index::read(INDEX.as_bytes()).unwrap();
    let named = |version| {
        let ids = index.may_have(go(version));
        ids.iter().map(|id| id.page()).collect::<Vec<_>>()
    };
    let page = |id: &str| format!("https://vuln.go.dev/ID/{id}.json");
    assert_eq!(named("go1.28.0"), ["GO-4", "GO-5"].map(page));
    assert_eq!(named("go1.27.4"), ["GO-1", "GO-4", "GO-5"].map(page));
}

#[test]
fn what_is_no_page_of_the_database_is_told() {
    for bad in [
        "",
        "{}",
        r#"[{"path": "stdlib"}]"#,
        r#"[{"path": "stdlib", "vulns": [{"id": "../GO-1"}]}]"#,
    ] {
        assert!(Index::read(bad.as_bytes()).is_err(), "{bad}");
    }
    assert!(Page::read(b"[]").is_err());
}

#[test]
fn a_flaw_is_written_by_its_name() {
    let id = FlawId::try_from("GO-2026-1234".to_owned()).unwrap();
    assert_eq!(serde_json::to_value(id).unwrap(), "GO-2026-1234");
}
