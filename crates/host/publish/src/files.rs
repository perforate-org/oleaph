//! The files of the versions that jobs put.

use std::time::SystemTime;

use hyper::body::{Body, Bytes};
use hyper::{Method, StatusCode};
use oleaph_deploy::{Bucket, FileName, Taken, Unrecorded};
use oleaph_edge::Arriving;
use oleaph_jobs::Contents;
use oleaph_meta::{Enrolment, SpaceName, stands_for};
use oleaph_objects::{ObjectKey, Store};
use oleaph_storage::{AppName, Debut, Digest, Edition, Editions};
use serde_json::json;
use sha2::{Digest as _, Sha256};

use crate::answer::Answer;
use crate::{Ledger, whole};

/// What a job asks of the files of its version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Asked {
    /// To note which they are, and to tell which are there.
    List,
    /// For the one with this name.
    Give(FileName),
    /// To take what is to lie at this key.
    Take(ObjectKey),
}

impl Asked {
    /// What `method` asks for of the files, or of `key` among them.
    pub(crate) fn of(method: &Method, key: Option<ObjectKey>) -> Option<Self> {
        match (method, key) {
            (&Method::POST, None) => Some(Self::List),
            (&Method::PUT, Some(key)) => Some(Self::Take(key)),
            (&Method::GET, Some(key)) => key.as_str().parse().ok().map(Self::Give),
            _ => None,
        }
    }
}

/// The files of a version that a job may put.
pub(crate) struct Files<'a, L> {
    ledger: &'a L,
    space: &'a SpaceName,
    enrolment: &'a Enrolment,
    /// The app that the version is of.
    app: &'a AppName,
    /// What the version is made of.
    contents: Contents,
    debut: Debut,
}

fn unkept(error: Unrecorded) -> Answer {
    Answer::why(StatusCode::SERVICE_UNAVAILABLE, error)
}

impl<'a, L: Ledger> Files<'a, L> {
    /// Those of the version of `app` made of `contents` that the publisher of
    /// `enrolment` is to put in `space` as `debut` says.
    pub(crate) const fn new(
        ledger: &'a L,
        (space, enrolment, app): (&'a SpaceName, &'a Enrolment, &'a AppName),
        (contents, debut): (Contents, Debut),
    ) -> Self {
        Self {
            ledger,
            space,
            enrolment,
            app,
            contents,
            debut,
        }
    }

    /// The answer to a job that asks `asked`, and brings `body`.
    pub(crate) async fn answered<B>(
        &self,
        asked: Asked,
        body: Arriving<B>,
    ) -> Result<Answer, Answer>
    where
        B: Body<Data = Bytes, Error: Send> + Send + Unpin,
    {
        let name = self.enrolment.bucket().ok_or_else(|| {
            let why = "the publisher was given no bucket for files";
            Answer::why(StatusCode::FORBIDDEN, why)
        })?;
        let catalog = self.ledger.catalog(self.space).ok_or_else(|| {
            let why = "the node does not know the space yet";
            Answer::why(StatusCode::SERVICE_UNAVAILABLE, why)
        })?;
        let bucket = Bucket::open(catalog, name.clone()).await;
        let bucket = bucket.map_err(unkept)?;
        match asked {
            Asked::List => {
                let (body, _load) = whole(body).await?;
                self.listed(&bucket, &body).await
            }
            Asked::Give(wanted) => {
                let file = bucket.file(&wanted).await.map_err(unkept)?;
                let none = || Answer::why(StatusCode::NOT_FOUND, "there is no such file");
                file.map(Answer::file).ok_or_else(none)
            }
            Asked::Take(key) => {
                let (body, _load) = whole(body).await?;
                let taken = bucket.take(&key, body).await;
                match taken.map_err(unkept)? {
                    Taken::Kept => Ok(Answer::good(json!({"kept": key.as_str()}))),
                    Taken::Early => {
                        let why = "the file that it is a form of is not there";
                        Err(Answer::why(StatusCode::CONFLICT, why))
                    }
                    Taken::Other | _ => {
                        let why = "it is not what its key says";
                        Err(Answer::why(StatusCode::UNPROCESSABLE_ENTITY, why))
                    }
                }
            }
        }
    }

    /// Has `bucket` note the files that `list` names, and tells which it has.
    async fn listed<S: Store>(&self, bucket: &Bucket<S>, list: &[u8]) -> Result<Answer, Answer> {
        if Sha256::digest(list).as_slice() != self.contents.files() {
            let why = "the token is for another list of files";
            return Err(Answer::why(StatusCode::FORBIDDEN, why));
        }
        let list: oleaph_deploy::Contents = serde_json::from_slice(list)
            .map_err(|_| Answer::why(StatusCode::BAD_REQUEST, "the body is no list of files"))?;
        let app = self.app;
        let digest = Digest::of_component(*self.contents.body());
        let edition = Edition::of(digest);
        let now = SystemTime::now();
        let before = bucket.before(app).await.map_err(unkept)?;
        let recorded = bucket.record(app, edition, &list, now).await;
        recorded.map_err(unkept)?;
        if let Some(mut kept) = self.editions(app).await? {
            kept.take(digest, self.debut);
            let _removed = bucket.tidy(app, &kept, now).await.map_err(unkept)?;
        }
        self.leave_stood(bucket, now).await?;
        let there = bucket.there(list.names()).await.map_err(unkept)?;
        let there: Vec<&str> = there.iter().map(ObjectKey::as_str).collect();
        Ok(Answer::good(json!({"there": there, "before": before})))
    }

    /// Has `bucket` leave the files of the apps that stood in for the
    /// publisher's for pull requests, and went.
    async fn leave_stood<S: Store>(
        &self,
        bucket: &Bucket<S>,
        now: SystemTime,
    ) -> Result<(), Answer> {
        for app in &bucket.apps().await.map_err(unkept)? {
            let stood = app != self.app && stands_for(app, self.enrolment.app());
            if stood && self.editions(app).await?.is_none() {
                let _removed = bucket.leave(app, now).await.map_err(unkept)?;
            }
        }
        Ok(())
    }

    /// The versions of `app` that the space keeps, if it has the app.
    async fn editions(&self, app: &AppName) -> Result<Option<Editions>, Answer> {
        let kept = self.ledger.editions(self.space, app).await;
        kept.map_err(|error| Answer::unasked(&error))
    }
}
