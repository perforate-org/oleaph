//! Joining a cluster by the URL that a program gives.

use std::path::PathBuf;

use oleaph_client::Client;
use oleaph_join::{ClusterUrl, Visit};

use crate::cluster::key::{GivenKey, environment, unfit};
use crate::failure::Failure;
use crate::ground::{Endpoint, Wall, Way};

/// What a client connects to when a program gives no URL.
const URL: &str = "OLEAPH_URL";

/// The cluster at `url`, or else at the one of the environment, or nowhere if
/// a client has `charters` to go by.
fn located(
    url: Option<String>,
    charters: &[PathBuf],
    environment: impl Fn(&str) -> Option<String>,
) -> Result<Option<ClusterUrl>, Failure> {
    let url = url.or_else(|| environment(URL));
    if url.is_none() && charters.is_empty() {
        return Err(unfit(&format!(
            "no URL was given: give the `oleaph://<id>@<host>:<port>` that a node says as it starts, or set {URL}"
        )));
    }
    url.map(|url| url.parse().map_err(|error| unfit(&error)))
        .transpose()
}

/// Joins as [`Cluster::join`](crate::Cluster::join) says: with the URL it went
/// by, if there is one.
pub(super) async fn joined(
    url: Option<String>,
    key: GivenKey,
    charters: Vec<PathBuf>,
) -> Result<(Option<ClusterUrl>, Endpoint, Client<Way, Wall>), Failure> {
    let url = located(url, &charters, environment)?;
    let visit = Visit::new(key.identity(environment)?, url.clone(), charters);
    let (endpoint, client) = visit.join_through(Way::Far).await?;
    Ok((url, endpoint, client))
}

#[cfg(test)]
mod tests {
    use super::located;

    fn nothing(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn a_client_goes_to_the_url_it_is_given_or_the_environment_s() {
        let given = "oleaph://2vxsx-fae@db:7000/games";
        let other = "oleaph://2vxsx-fae@other:7000";
        let set = |name: &str| (name == "OLEAPH_URL").then(|| other.to_owned());
        let at = |url: Option<&str>| {
            let url = located(url.map(str::to_owned), &[], set).unwrap();
            url.unwrap().to_string()
        };
        assert_eq!(at(Some(given)), given);
        assert_eq!(at(None), other);
        assert_eq!(located(None, &["charter".into()], nothing), Ok(None));
        let unsaid = located(None, &[], nothing).unwrap_err();
        assert!(unsaid.message().contains("or set OLEAPH_URL"), "{unsaid:?}");
        let said = located(Some("db:7000".to_owned()), &[], nothing).unwrap_err();
        assert!(
            said.message().contains("`oleaph://<id>@<host>:<port>`"),
            "{said:?}"
        );
    }
}
