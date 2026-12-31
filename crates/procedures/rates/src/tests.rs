use std::time::Duration;

use proptest::prelude::*;

use super::{Each, Most, Rule, Rules, Unread};

/// Whether a rule about `asked` counts a request of `method` for `target`.
fn counts(asked: &str, method: &str, target: &str) -> bool {
    let rules = Rules::read(&format!("1 1000 address {asked}"));
    assert!(rules.all().is_some(), "{asked}");
    rules.of(method, target).count() == 1
}

#[test]
fn a_rule_says_how_often_each_may_ask_for_what() {
    let rule: Rule = "10 60000 caller POST /login".parse().unwrap();
    assert_eq!(rule.most(), Most::Times(10.try_into().unwrap()));
    assert_eq!(rule.per(), Duration::from_secs(60));
    assert_eq!(rule.each(), Each::Caller);
    assert_eq!(rule.to_string(), "10 60000 caller POST /login");
    let most: Rule = "4294967295 86400000 address /".parse().unwrap();
    assert_eq!((most.each(), most.per()), (Each::Address, super::DAY));
    let text = "18446744073709551615fuel 5 address /*";
    let of_fuel: Rule = text.parse().unwrap();
    assert_eq!(of_fuel.most(), Most::Fuel(u64::MAX.try_into().unwrap()));
    assert_eq!(of_fuel.to_string(), text);
}

#[test]
fn what_says_no_rule_is_refused() {
    // Its beginning is 13 bytes.
    let of_length = |length: usize| format!("1 1 address /{}", "a".repeat(length - 13));
    let long = of_length((1 << 10) + 1);
    for text in [
        "",
        "1",
        "1 1",
        "1 1 address",
        "1 1 address ",
        "0 1 address /",
        "-1 1 address /",
        "0fuel 1 address /",
        "fuel 1 address /",
        "1 fuel 1 address /",
        "18446744073709551616fuel 1 address /",
        "4294967296 1 address /",
        "1 0 address /",
        "1 86400001 address /",
        "1 1 anyone /",
        "1 1 address login",
        "1 1 address post /",
        "1 1 address  /",
        "1 1 address POST",
        "1 1 address /a b",
        "1 1 address /a?b",
        "1 1 address /a#b",
        "1 1 address /a\\b",
        "1 1 address /a*",
        "1 1 address /*/a",
        "1 1 address /*/*",
        &long,
    ] {
        assert_eq!(text.parse::<Rule>(), Err(Unread), "{text}");
    }
    assert!(of_length(1 << 10).parse::<Rule>().is_ok());
}

#[test]
fn an_app_with_a_rule_that_cannot_be_read_has_none_that_can() {
    let rule = "1 1 address /";
    assert_eq!(Rules::read(""), Rules::default());
    assert_eq!(Rules::default().all(), Some(&[][..]));
    assert_eq!(Rules::read(&format!("{rule}\n?")), Rules::Unreadable);
    assert_eq!(Rules::Unreadable.of("GET", "/").count(), 0);
    let all = |many| {
        Rules::read(&[rule].repeat(many).join("\n"))
            .all()
            .map(<[Rule]>::len)
    };
    assert_eq!((all(64), all(65)), (Some(64), None));
    let several = Rules::read(&format!("{rule}\n2 5 caller GET /a"));
    for rules in [Rules::default(), several, Rules::Unreadable] {
        assert_eq!(Rules::read(&rules.to_string()), rules);
    }
}

#[test]
fn a_rule_is_about_a_method_and_a_path() {
    assert!(counts("POST /login", "POST", "/login"));
    assert!(counts("POST /login", "POST", "/login?a=/b"));
    assert!(!counts("POST /login", "GET", "/login"));
    assert!(!counts("POST /login", "POST", "/logins"));
    assert!(!counts("POST /login", "POST", "/login/a"));
    assert!(!counts("POST /login", "POST", "/"));
    assert!(counts("/login", "DELETE", "/login"));
    assert!(counts("GET /", "HEAD", "/"), "it is answered as one");
    assert!(counts("HEAD /", "GET", "/"));
    assert!(!counts("/", "GET", "/a"));
}

#[test]
fn a_path_may_have_parts_that_are_any() {
    assert!(counts("/posts/:id/comments", "GET", "/posts/7/comments"));
    assert!(!counts("/posts/:id/comments", "GET", "/posts/comments"));
    assert!(!counts("/posts/:id/comments", "GET", "/posts/7/likes"));
    for (path, is_counted) in [
        ("/api", true),
        ("/api/", true),
        ("/api/a/b", true),
        ("/apis", false),
        ("/", false),
    ] {
        assert_eq!(counts("/api/*", "GET", path), is_counted, "{path}");
    }
    assert!(counts("/*", "GET", "/") && counts("/*", "GET", "/a/b"));
}

//= docs/apps.md#limit-how-often-each-may-ask
//# A path that is written another way counts too,** such as `/Login/` or
//# `/%6Cogin`, as some apps take these for `/login`.
#[test]
fn a_path_that_is_written_another_way_is_the_same() {
    for written in [
        "/login/",
        "//login",
        "/LOGIN",
        "/%6Cogin",
        "/%6cogin",
        "/%4Cogin",
        "/./login",
        "/a/../login",
        "/a/%2E%2e/login",
        "\\login",
        "/../login",
    ] {
        assert!(counts("/login", "GET", written), "{written}");
        assert!(counts("/%6CogiN/", "GET", written), "{written}");
    }
    assert!(!counts("/login", "GET", "/log%69"), "no part of it alone");
    assert!(!counts("/login", "GET", "/a/login"));
    // An app that does not follow these has them be a part of what it serves.
    assert!(counts("/files/*", "GET", "/files/../secret"));
    for odd in ["/%", "/%6", "/%zz"] {
        assert!(
            counts("/:any", "GET", odd) && counts(odd, "GET", odd),
            "{odd}"
        );
    }
    assert!(!counts("/%2541", "GET", "/%41"), "once and not twice");
}

#[test]
fn what_one_is_about_shows_in_a_kib_at_most() {
    for (path, longest) in [("a", 1_023), ("%2C", 341)] {
        let of = |parts: usize| format!("/{}", path.repeat(parts)).parse::<crate::Asked>();
        assert!(of(longest).is_ok(), "{path}");
        assert_eq!(of(longest + 1), Err(Unread), "{path}");
    }
    let raw = format!("/{}", ",".repeat(342));
    assert_eq!(raw.parse::<crate::Asked>(), Err(Unread), "as it shows");
}

proptest! {
    /// A rule reads as it is written, and any target can be asked about.
    #[test]
    fn a_rule_reads_as_it_is_written(
        times in 1_u32.., unit in prop_oneof![Just(""), Just("fuel")], per in 1_u64..=86_400_000, target in "\\PC*",
        path in "(/(:[a-z]{0,3}|[ -)+-.0-9;->@-Z^-~]{0,5})){1,4}(/\\*)?",
        named in prop_oneof![Just(""), Just("POST "), Just("GET ")],
        each in prop_oneof![Just("address"), Just("caller")],
    ) {
        let text = format!("{times}{unit} {per} {each} {named}{}", path.replace([' ', '#'], "%20"));
        let rule: Rule = text.parse().map_err(|_| TestCaseError::fail(text))?;
        prop_assert_eq!(rule.to_string().parse(), Ok(rule.clone()));
        let _counted = Rules::read(&rule.to_string()).of("GET", &target).count();
    }
}
