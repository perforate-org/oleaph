//! Keeping an app from going back to a Go with vulnerabilities that its live
//! version does not have, and telling the job that builds an app again for a
//! fix of Go what of.

use std::collections::BTreeSet;
use std::io;

use oleaph_deploy::{Built, Unbuilt};
use oleaph_makings::flaws::{Flaw, FlawId};
use oleaph_makings::{GoVersion, Makings};
use oleaph_publish::{Live, Pages};

use crate::args::project::deploying::OlderGo;
use crate::args::project::settings::Updates;
use crate::chores::install::makers;

/// The Go that a version was built with is not to replace that of the live one.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Dated {
    /// It has vulnerabilities that the live one does not have.
    #[error(
        "the app was built with {of}, which has {flaws}: the live version, of {live}, does not. \
         Build it with a later oleaph-go (`go get github.com/perforate-org/oleaph-go@patch`), or \
         say --older-go"
    )]
    Flawed {
        /// The version of Go that it was built with.
        of: GoVersion,
        /// That of the live one.
        live: GoVersion,
        /// The vulnerabilities, by their names.
        flaws: String,
    },
    /// It is older, and nobody told whether it has any.
    #[error(
        "the app was built with {of}, the live version with {live}, and vuln.go.dev did not tell \
         whether the older one has vulnerabilities: {why}. Try again, or say --older-go"
    )]
    Untold {
        /// The version of Go that it was built with.
        of: GoVersion,
        /// That of the live one.
        live: GoVersion,
        /// Why it did not.
        #[source]
        why: io::Error,
    },
}

/// The version of Go that is to be checked of what was `built`: none if it says
/// none, or an `older` one is meant.
pub(super) fn go_of(built: &Built, older: OlderGo) -> Result<Option<GoVersion>, Unbuilt> {
    if older == OlderGo::Meant {
        return Ok(None);
    }
    let said = makers::read(&built.body()?);
    Ok(said.as_ref().and_then(Makings::go))
}

/// Checks that an app built with `go` may take the place of the live version,
/// which says `live` of its build.
pub(super) async fn check(go: GoVersion, live: Option<&Makings>) -> Result<(), crate::NodeError> {
    let live = live.and_then(Makings::go);
    match live.filter(|live| go < *live) {
        Some(live) => Ok(compare(&makers::database()?, go, live).await?),
        None => Ok(()),
    }
}

/// Checks by `database` that `of` has no vulnerability that `live` does not have.
async fn compare(database: &impl Pages, of: GoVersion, live: GoVersion) -> Result<(), Dated> {
    let untold = |why| Dated::Untold { of, live, why };
    let had = makers::flaws(database, of).await.map_err(untold)?;
    if had.is_empty() {
        return Ok(());
    }
    let has = makers::flaws(database, live).await.map_err(untold)?;
    let has: BTreeSet<_> = has.iter().map(Flaw::id).collect();
    let back = had.iter().map(Flaw::id).filter(|id| !has.contains(id));
    let back: Vec<&str> = back.map(FlawId::as_str).collect();
    if back.is_empty() {
        return Ok(());
    }
    let flaws = back.join(", ");
    Err(Dated::Flawed { of, live, flaws })
}

/// What a job that builds the `live` version again is told, a line each as
/// `GITHUB_OUTPUT` takes them. It is told no commit where people see to the
/// `updates` themselves, and has then nothing to build.
pub(super) fn told(live: &Live, updates: Updates) -> String {
    let told = live
        .told()
        .filter(|(name, _)| *name != "commit" || updates == Updates::Automatic);
    let lines: Vec<String> = told.map(|(name, said)| format!("{name}={said}")).collect();
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A database with two flaws: one that go1.27.6 fixes, and one that nothing
    /// does. `None` is out of reach.
    struct Shelf(Option<()>);

    impl Pages for Shelf {
        async fn page(&self, url: String) -> io::Result<Vec<u8>> {
            self.0.ok_or_else(|| io::Error::other("out of reach"))?;
            let of = |events: &str| {
                format!(
                    r#"{{"affected": [{{"package": {{"name": "stdlib"}},
                        "ranges": [{{"events": [{{"introduced": "0"}}{events}]}}]}}]}}"#
                )
            };
            let page = match url.rsplit('/').next() {
                Some("GO-1.json") => of(r#", {"fixed": "1.27.6"}"#),
                Some("GO-2.json") => of(""),
                _ => r#"[{"path": "stdlib", "vulns": [{"id": "GO-1"}, {"id": "GO-2"}]}]"#.into(),
            };
            Ok(page.into_bytes())
        }
    }

    fn go(text: &str) -> GoVersion {
        text.parse().unwrap()
    }

    #[tokio::test]
    async fn an_app_does_not_go_back_to_a_go_with_more_flaws() {
        let shelf = Shelf(Some(()));
        let worse = compare(&shelf, go("go1.27.5"), go("go1.27.7")).await;
        let why = worse.unwrap_err().to_string();
        assert!(why.contains("go1.27.5, which has GO-1:"), "{why}");
        for of in ["go1.27.6", "go1.28rc1"] {
            assert!(compare(&shelf, go(of), go("go1.29.1")).await.is_ok());
        }
        assert!(
            compare(&shelf, go("go1.27.4"), go("go1.27.5"))
                .await
                .is_ok()
        );
        let untold = compare(&Shelf(None), go("go1.27.5"), go("go1.27.7")).await;
        assert!(matches!(untold, Err(Dated::Untold { .. })));
    }

    #[tokio::test]
    async fn an_app_that_is_no_older_is_not_looked_up() {
        let live = Makings::read(br#"{"go":"go1.27.5"}"#).unwrap();
        for of in ["go1.27.5", "go1.28.0"] {
            check(go(of), Some(&live)).await.unwrap();
        }
        check(go("go1.1.0"), None).await.unwrap();
        check(go("go1.1.0"), Some(&Makings::default()))
            .await
            .unwrap();
    }

    #[test]
    fn a_job_is_told_what_to_build_again_unless_people_do_that() {
        let live = |text| serde_json::from_str::<Live>(text).unwrap();
        let all = live(
            r#"{"turn": 3, "built": {"go": "go1.27.5", "sdk": "v0.3.1", "commit": "72e1"}, "kept": []}"#,
        );
        let without = "turn=3\ngo=go1.27.5\nsdk=v0.3.1";
        assert_eq!(told(&all, Updates::Manual), without);
        let with = format!("{without}\ncommit=72e1");
        assert_eq!(told(&all, Updates::Automatic), with);
        let none = live(r#"{"turn": 0, "built": null, "kept": []}"#);
        assert_eq!(told(&none, Updates::Automatic), "turn=0");
    }
}
