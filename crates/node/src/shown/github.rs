//! The GitHub App by which a node learns of the repositories that its
//! operators pick.
//!
//! An operator's browser posts a form to GitHub, which sends it back with a
//! code for the app that the user made there. The node takes the code only
//! from the operator whom it gave the form, and only with the secret that it
//! put into it: whoever else had the node take one would have it ask with
//! an app of theirs.

use std::collections::HashMap;
use std::fmt;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use oleaph_console::Origin;
use oleaph_crypto::Principal;
use oleaph_fetch::Authorities;
use oleaph_link::{Application, Form, GitHub, Organization, Picked, Refused, Repository};
use oleaph_wal::disk;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use super::linking::{spelled, spelled_or_none};

/// The file in a node's directory with its app and the app's key, which only
/// the node's user reads.
const KEPT: &str = "github.json";

/// For how long GitHub has a form be filled in.
const OPEN: Duration = Duration::from_secs(3_600);

/// What an operator has a node do with its app.
#[derive(Deserialize)]
#[serde(tag = "do", rename_all = "lowercase", deny_unknown_fields)]
pub enum Errand {
    /// Tell of it, and of the repositories it was given.
    List,
    /// Give the form that makes it.
    Ask {
        /// Where the console is open.
        #[serde(deserialize_with = "spelled")]
        at: Origin,
        /// The organization it is to belong to, unless it is the user's.
        #[serde(default, deserialize_with = "spelled_or_none")]
        organization: Option<Organization>,
    },
    /// Take the one that was made.
    Take { code: String, state: String },
    /// Keep it no more. At GitHub it is there until its owner deletes it.
    Forget,
}

// What an app is taken with is not told.
impl fmt::Debug for Errand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::List => "List",
            Self::Ask { .. } => "Ask",
            Self::Take { .. } => "Take",
            Self::Forget => "Forget",
        })
    }
}

/// What came of it.
#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum Ran {
    /// To be posted by the browser.
    Form(Form),
    /// The app as it is now.
    App {
        app: Option<App>,
        repositories: Vec<Picked>,
    },
}

/// The app of a node.
#[derive(Debug, Serialize)]
pub struct App {
    name: String,
    /// The page to pick its repositories at.
    picking: String,
}

/// The app that a node has at GitHub, and who is making one.
pub(super) struct Sources {
    dir: PathBuf,
    github: GitHub,
    /// The secret of the last form that each operator got, and when.
    asked: Mutex<HashMap<Principal, (String, Instant)>>,
}

// The secrets are not told.
impl fmt::Debug for Sources {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sources")
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

impl Sources {
    /// Those of the node whose directory is `dir`.
    pub(super) fn at(dir: &Path) -> Self {
        Self {
            dir: dir.to_owned(),
            github: GitHub::new(Authorities::default()),
            asked: Mutex::default(),
        }
    }

    /// Does the `errand` of the operator `by`.
    pub(super) async fn run(&self, by: &Principal, errand: Errand) -> Result<Ran, String> {
        let failed = |error: io::Error| format!("the node's directory failed: {error}");
        match errand {
            Errand::List => {
                let Some(app) = self.kept().map_err(failed)? else {
                    return Ok(Ran::of(None, Vec::new()));
                };
                let picked = self.github.picked(&app).await;
                let picked = picked.map_err(|refused| refused.to_string())?;
                Ok(Ran::of(Some(&app), picked))
            }
            Errand::Ask { at, organization } => {
                let form = self.form(by, (&at, organization.as_ref()));
                form.map(Ran::Form).map_err(|error| error.to_string())
            }
            Errand::Take { code, state } => {
                if !self.is_asked(by, &state) {
                    return Err("this browser did not ask for that app, or over an hour ago".into());
                }
                let app = self.github.made(&code).await;
                let app = app.map_err(|refused| refused.to_string())?;
                self.keep(&app).map_err(failed)?;
                Ok(Ran::of(Some(&app), Vec::new()))
            }
            Errand::Forget => {
                let gone = disk::remove_file(&self.dir.join(KEPT));
                match gone.and_then(|()| disk::sync_dir(&self.dir)) {
                    Err(error) if error.kind() != io::ErrorKind::NotFound => Err(failed(error)),
                    Ok(()) | Err(_) => Ok(Ran::of(None, Vec::new())),
                }
            }
        }
    }

    /// A token to ask about `repository` with, if there is an app that was
    /// given to read it.
    pub(super) async fn token(&self, repository: &Repository) -> Result<Option<String>, Refused> {
        match self.kept()? {
            Some(app) => self.github.token(&app, repository).await,
            None => Ok(None),
        }
    }

    /// The form that makes an app for the operator `by`, whose console is open
    /// at `at`.
    fn form(
        &self,
        by: &Principal,
        (at, organization): (&Origin, Option<&Organization>),
    ) -> io::Result<Form> {
        let mut secret = [0; 32];
        getrandom::fill(&mut secret).map_err(io::Error::other)?;
        let state = &*URL_SAFE_NO_PAD.encode(secret);
        // No two apps at GitHub have the same name.
        let name = getrandom::u32().map_err(io::Error::other)?;
        let asked = (state.to_owned(), Instant::now());
        let _before = self.asked.lock().insert(*by, asked);
        let back = (&*format!("{at}/"), state);
        Ok(Form::new(&format!("oleaph-{name:08x}"), organization, back))
    }

    /// Whether `state` is the secret of the form that the operator `by` got,
    /// which is good once.
    fn is_asked(&self, by: &Principal, state: &str) -> bool {
        let mut asked = self.asked.lock();
        let is_it = asked
            .get(by)
            .is_some_and(|(secret, since)| secret == state && since.elapsed() < OPEN);
        if is_it {
            let _spent = asked.remove(by);
        }
        is_it
    }

    /// The app that is kept.
    fn kept(&self) -> io::Result<Option<Application>> {
        match std::fs::read(self.dir.join(KEPT)) {
            Ok(kept) => Ok(Some(serde_json::from_slice(&kept)?)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Keeps `app` in place of any before.
    fn keep(&self, app: &Application) -> io::Result<()> {
        let kept = serde_json::to_vec(app)?;
        let path = self.dir.join(KEPT);
        disk::replace(&self.dir, &path, KEPT, |file| file.write_all(&kept))
    }
}

impl Ran {
    fn of(app: Option<&Application>, repositories: Vec<Picked>) -> Self {
        let app = app.map(|app| App {
            name: app.slug().to_owned(),
            picking: app.picking(),
        });
        Self::App { app, repositories }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_crypto::{Algorithm, SigningKey};
    use serde_json::{Value, json};

    use super::*;

    fn operator(seed: u8) -> Principal {
        let key = SigningKey::from_seed(Algorithm::MlDsa65, [seed; 32]);
        Principal::of(&key.verifying_key())
    }

    async fn run(sources: &Sources, by: &Principal, errand: Value) -> Result<Value, String> {
        let errand = serde_json::from_value(errand).unwrap();
        let ran = sources.run(by, errand).await?;
        Ok(serde_json::to_value(ran).unwrap())
    }

    /// The secret in the form that `sources` give to `by`.
    async fn asked(sources: &Sources, by: &Principal) -> String {
        let ask = json!({ "do": "ask", "at": "http://localhost:7600" });
        let form = run(sources, by, ask).await.unwrap();
        let manifest: Value = serde_json::from_str(form["manifest"].as_str().unwrap()).unwrap();
        assert_eq!(manifest["redirect_url"], "http://localhost:7600/");
        assert_eq!(manifest["name"].as_str().unwrap().len(), 15);
        let action = form["action"].as_str().unwrap();
        action.split_once("?state=").unwrap().1.to_owned()
    }

    #[tokio::test(start_paused = true)]
    async fn an_app_is_taken_once_from_whoever_asked_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let sources = Sources::at(dir.path());
        let (by, other) = (operator(1), operator(2));
        let state = asked(&sources, &by).await;
        assert_eq!(state.len(), 43);
        assert!(!sources.is_asked(&other, &state), "another operator");
        assert!(!sources.is_asked(&by, ""), "with no secret");
        assert!(sources.is_asked(&by, &state));
        assert!(!sources.is_asked(&by, &state), "again");

        let late = asked(&sources, &by).await;
        assert_ne!(late, state, "random");
        tokio::time::advance(OPEN).await;
        assert!(!sources.is_asked(&by, &late), "too late");
        let take = json!({ "do": "take", "code": "c0de", "state": late });
        let read: Errand = serde_json::from_value(take.clone()).unwrap();
        assert_eq!(format!("{read:?}"), "Take");
        let refused = run(&sources, &by, take).await.unwrap_err();
        assert!(refused.contains("did not ask"), "{refused}");
        assert!(!dir.path().join(KEPT).exists());
        let shown = format!("{sources:?}");
        assert!(shown.contains("dir") && !shown.contains(&late), "{shown}");
    }

    //= docs/browser.md#connect-github
    //# **Disconnect** removes the app from the node.
    #[tokio::test]
    async fn an_app_is_kept_until_it_is_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let sources = Sources::at(dir.path());
        let by = operator(1);
        let none = json!({ "app": null, "repositories": [] });
        let list = || json!({ "do": "list" });
        assert_eq!(run(&sources, &by, list()).await, Ok(none.clone()));
        let shop = "https://github.com/octocat/shop".parse().unwrap();
        assert!(matches!(sources.token(&shop).await, Ok(None)));

        let app = json!({ "slug": "oleaph-1f", "client_id": "Iv23", "pem": "odd" });
        let app: Application = serde_json::from_value(app).unwrap();
        sources.keep(&app).unwrap();
        assert_eq!(Sources::at(dir.path()).kept().unwrap(), Some(app.clone()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let permissions = std::fs::metadata(dir.path().join(KEPT))
                .unwrap()
                .permissions();
            assert_eq!(permissions.mode() & 0o777, 0o600, "its owner only");
        }
        assert!(matches!(sources.token(&shop).await, Err(Refused::Key)));
        let refused = run(&sources, &by, list()).await.unwrap_err();
        assert!(refused.contains("key"), "{refused}");
        let told = serde_json::to_value(Ran::of(Some(&app), Vec::new())).unwrap();
        let picking = "https://github.com/apps/oleaph-1f/installations/new";
        assert_eq!(
            told["app"],
            json!({ "name": "oleaph-1f", "picking": picking })
        );

        for _again in 0..2 {
            let forgotten = run(&sources, &by, json!({ "do": "forget" })).await;
            assert_eq!(forgotten, Ok(none.clone()));
        }
        assert_eq!(sources.kept().unwrap(), None);
        std::fs::write(dir.path().join(KEPT), "odd").unwrap();
        assert!(run(&sources, &by, list()).await.is_err());
    }
}
