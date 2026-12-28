//! Where a version came from, as a page is told of it.

use serde::{Serialize, Serializer};

use super::Origin;
use crate::shape::{Code, Home};

#[derive(Serialize)]
struct Told<'of> {
    #[serde(flatten)]
    home: Home<'of>,
    name: &'of str,
    code: Code<'of>,
    commit: &'of str,
    run: String,
}

/// As an object of `service`, `issuer`, `repository`, `name`, `code`, which has
/// a `kind` and a `name`, `commit` and `run`. Who started the job is not told.
impl Serialize for Origin {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let told = Told {
            home: Home::new(&self.issuer, self.repository),
            name: &self.name,
            code: (&self.code).into(),
            commit: &self.commit,
            run: self.run.to_string(),
        };
        told.serialize(serializer)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::{Issuer, Origin};

    #[test]
    fn a_page_is_told_which_code_a_version_was_built_from() {
        for (word, code) in [
            ("branch:main", json!({"kind": "branch", "name": "main"})),
            ("tag:v1", json!({"kind": "tag", "name": "v1"})),
            ("pr", json!({"kind": "pull", "name": null})),
            ("pr:12", json!({"kind": "pull", "name": "12"})),
            ("merged:main", json!({"kind": "merged", "name": "main"})),
        ] {
            let issuer = Issuer::github();
            let line = format!("github {} 7 octocat/shop {word} abc 9 10", issuer.url());
            let origin: Origin = line.parse().unwrap();
            let expected = json!({
                "service": "github", "issuer": issuer.url(), "repository": "7",
                "name": "octocat/shop", "code": code, "commit": "abc", "run": "9",
            });
            assert_eq!(serde_json::to_value(origin).unwrap(), expected);
        }
    }
}
