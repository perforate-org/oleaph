use leaph_gql::Value;
use leaph_sql::Verb;

use super::{Granting, Permission, Whom};
use crate::catalog::Catalog;
use crate::catalog::name::Name;
use crate::catalog::permit::condition::Comparison::{AtLeast, AtMost, Equal, Less, More, Unequal};
use crate::catalog::permit::condition::{Proviso, Test};
use crate::catalog::permit::{Extent, Permit, Right, Selected};
use crate::catalog::table::alteration::tests::done;
use crate::parsed::{Parsed, Unfit};

fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

/// Posts, and who likes which.
fn tables() -> Catalog {
    let post = "CREATE TABLE post (title TEXT, owner TEXT, likes BIGINT, public BOOLEAN)";
    let likes = "CREATE EDGE TABLE likes (FROM post TO post, since BIGINT, note TEXT)";
    done(&done(&Catalog::default(), post).0, likes).0
}

fn granting(sql: &str) -> Result<Vec<Granting>, Unfit> {
    let permitting = match Parsed::sql(sql) {
        Err(Unfit::Granting(permitting)) => permitting,
        other => return other.map(|_| Vec::new()),
    };
    let permission = Permission::of(&permitting, &tables())?;
    Ok(permission.iter().cloned().collect())
}

/// What `sql`, which begins with a privilege, grants to everyone.
fn permits(sql: &str) -> Vec<Permit> {
    let mut all = granting(&format!("GRANT {sql} TO PUBLIC")).unwrap();
    let Some(Granting::Grant {
        to: Whom::Everyone,
        permits,
    }) = all.pop()
    else {
        panic!("{sql}: {all:?}");
    };
    assert!(all.is_empty(), "{sql}: {all:?}");
    permits
}

fn some(property: &str) -> Extent {
    Extent::Property(name(property))
}

fn post() -> Selected {
    Selected::Nodes(name("post"))
}

fn likes() -> Selected {
    Selected::Edges(name("likes"))
}

#[test]
fn a_privilege_is_a_right() {
    let all = || Extent::All;
    for (sql, of, rights) in [
        ("SELECT ON post", post(), vec![Right::Select(all())]),
        (
            "SELECT (title, owner), UPDATE (title) ON post",
            post(),
            vec![
                Right::Select(some("title")),
                Right::Select(some("owner")),
                Right::Update(some("title")),
            ],
        ),
        (
            "ALL ON likes",
            likes(),
            vec![
                Right::Select(all()),
                Right::Create(all()),
                Right::Update(all()),
                Right::Delete,
            ],
        ),
        // Those that every edge has are there once it is seen.
        ("SELECT (src, dst) ON likes", likes(), vec![Right::See]),
        (
            "INSERT (src, dst, since) ON likes",
            likes(),
            vec![Right::Create(some("since"))],
        ),
    ] {
        let expected = rights.into_iter();
        let expected: Vec<_> = expected
            .map(|right| Permit::new(of.clone(), right))
            .collect();
        assert_eq!(permits(sql), expected, "{sql}");
    }
}

//= docs/queries.md#granting-in-sql
//# `ON ALL TABLES` grants on the tables there are now, not on later ones.
#[test]
fn all_tables_are_those_that_there_are() {
    let on = |right: &Right| [post(), likes()].map(|of| Permit::new(of, right.clone()));
    let delete = on(&Right::Delete);
    assert_eq!(permits("DELETE ON ALL TABLES IN SCHEMA public"), delete);
    let revoked =
        granting("REVOKE SELECT ON ALL TABLES IN SCHEMA public FROM PUBLIC, \"aaaaa-aa\"");
    let whole = [Selected::AllNodes, Selected::AllEdges];
    let select = Right::Select(Extent::All);
    let permits: Vec<_> = on(&select)
        .into_iter()
        .chain(whole.map(|of| Permit::new(of, select.clone())))
        .collect();
    let from = [Whom::Everyone, Whom::Principal("aaaaa-aa".to_owned())];
    let expected = from.map(|from| Granting::Clear {
        from,
        permits: permits.clone(),
    });
    assert_eq!(revoked.unwrap(), expected);
}

/// What is asked by `says` of a post for it to be deleted, in each case.
fn cases(says: &str) -> Vec<Permit> {
    permits(&format!("DELETE ON post WHERE {says}"))
}

fn when<const N: usize>(cases: [Vec<Test>; N]) -> Vec<Permit> {
    let of = |case| {
        let always = Permit::new(post(), Right::Delete);
        always.when(Proviso::new(case, None).unwrap()).unwrap()
    };
    cases.map(of).to_vec()
}

#[test]
fn a_condition_comes_to_cases_of_which_one_is_to_be_so() {
    let mine = || Test::asker(name("owner"));
    let likes = |comparison, count| {
        let count = Value::Int64(count);
        Test::new(name("likes"), comparison, &count).unwrap()
    };
    let titled = |comparison, title: &str| {
        let title = Value::Text(title.to_owned());
        Test::new(name("title"), comparison, &title).unwrap()
    };
    let public = |is| Test::new(name("public"), Equal, &Value::Bool(is)).unwrap();
    let any_title = |all: &[&str]| {
        let all: Vec<_> = all.iter().map(|one| Value::Text((*one).into())).collect();
        Test::any(name("title"), Equal, &all).unwrap()
    };
    for (says, expected) in [
        ("owner = current_user", when([vec![mine()]])),
        ("current_user = post.owner", when([vec![mine()]])),
        ("((owner)) = (current_user)", when([vec![mine()]])),
        ("(likes) > (1)", when([vec![likes(More, 1)]])),
        ("(public)", when([vec![public(true)]])),
        ("NOT public", when([vec![public(false)]])),
        ("public IS FALSE", when([vec![public(false)]])),
        ("(NOT public) IS TRUE", when([vec![public(false)]])),
        (
            "public OR owner = current_user",
            when([vec![public(true)], vec![mine()]]),
        ),
        (
            "(public OR owner = current_user) AND (likes > 1 OR 5 > likes)",
            when([
                vec![public(true), likes(More, 1)],
                vec![public(true), likes(Less, 5)],
                vec![mine(), likes(More, 1)],
                vec![mine(), likes(Less, 5)],
            ]),
        ),
        (
            "NOT (public AND likes = 1)",
            when([vec![public(false)], vec![likes(Unequal, 1)]]),
        ),
        (
            "NOT (public OR likes >= 1)",
            when([vec![public(false), likes(Less, 1)]]),
        ),
        (
            "NOT (likes <> 1 OR likes <= 1 OR likes < 1 OR likes > 1)",
            when([vec![
                likes(Equal, 1),
                likes(More, 1),
                likes(AtLeast, 1),
                likes(AtMost, 1),
            ]]),
        ),
        (
            "1 <= likes AND 1 >= likes AND 1 < likes AND 1 <> likes",
            when([vec![
                likes(AtLeast, 1),
                likes(AtMost, 1),
                likes(More, 1),
                likes(Unequal, 1),
            ]]),
        ),
        (
            "likes BETWEEN 1 AND 2 + 3",
            when([vec![likes(AtLeast, 1), likes(AtMost, 5)]]),
        ),
        ("title IN ('a', 'b')", when([vec![any_title(&["a", "b"])]])),
        (
            "title IN ('a', current_user)",
            when([vec![Test::asker(name("title"))], vec![any_title(&["a"])]]),
        ),
        (
            "title NOT IN ('a', 'b')",
            when([vec![titled(Unequal, "a"), titled(Unequal, "b")]]),
        ),
    ] {
        assert_eq!(cases(says), expected, "{says}");
    }
}

#[test]
fn a_condition_on_edges_is_of_all_that_they_have() {
    let since = Test::new(name("since"), More, &Value::Int64(5)).unwrap();
    let since = Proviso::new(vec![since], None).unwrap();
    let expected = Permit::new(likes(), Right::Select(Extent::All));
    let expected = expected.when(since).unwrap();
    assert_eq!(permits("SELECT ON likes WHERE since > 5"), [expected]);
}

#[test]
fn what_no_permit_says_is_refused() {
    let many = (0..17).map(|title| format!("title = '{title}'"));
    let many = many.collect::<Vec<_>>().join(" OR ");
    let sixteen = many.split_once(" OR ").unwrap().1;
    assert_eq!(cases(sixteen).len(), 16);
    for (says, why) in [
        ("owner = title", "each compared with a constant"),
        ("1 = 1", "each compared with a constant"),
        ("length(title) = 1", "each compared with a constant"),
        ("title LIKE 'a%'", "each compared with a constant"),
        ("public IS UNKNOWN", "each compared with a constant"),
        ("public IS NOT TRUE", "each compared with a constant"),
        ("title IS NULL", "each compared with a constant"),
        ("likes = 1 / 0", "zero"),
        ("owner <> current_user", "CURRENT_USER with anything but ="),
        (
            "NOT owner = current_user",
            "CURRENT_USER with anything but =",
        ),
        (
            "owner NOT IN (current_user)",
            "CURRENT_USER with anything but =",
        ),
        (&many, "more than 16"),
    ] {
        let refused = granting(&format!("GRANT DELETE ON post WHERE {says} TO PUBLIC"));
        let refused = refused.unwrap_err();
        let is_told = matches!(refused, Unfit::Refused(_)) && refused.to_string().contains(why);
        assert!(is_told, "{says}: {refused}");
    }
    for sql in [
        "GRANT INSERT (src, dst) ON likes TO PUBLIC",
        "GRANT SELECT (note) ON likes WHERE since > 5 TO PUBLIC",
        "GRANT SELECT ON nothing TO PUBLIC",
        "GRANT SELECT ON post WHERE EXISTS (SELECT 1 FROM post) TO PUBLIC",
        "REVOKE SELECT (nothing) ON post FROM PUBLIC",
    ] {
        assert!(granting(sql).is_err(), "{sql}");
    }
}

#[test]
fn it_is_told_what_kind_of_statement_it_is() {
    for (parsed, verb) in [
        (Parsed::sql("GRANT SELECT ON post TO PUBLIC"), Verb::Grant),
        (
            Parsed::sql("REVOKE SELECT ON post FROM PUBLIC"),
            Verb::Revoke,
        ),
        (
            Parsed::gql("GRANT MATCH ON GRAPH CURRENT_GRAPH NODES * TO PUBLIC"),
            Verb::Grant,
        ),
        (
            Parsed::gql("REVOKE MATCH ON GRAPH CURRENT_GRAPH NODES * FROM PUBLIC"),
            Verb::Revoke,
        ),
    ] {
        let Err(Unfit::Granting(permitting)) = parsed else {
            panic!("{verb} is no query: {parsed:?}");
        };
        assert_eq!(permitting.verb(), verb);
    }
}
