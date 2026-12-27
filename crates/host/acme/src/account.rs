//! The account that a node has at an authority.

use std::fmt;
use std::io;
use std::pin::Pin;
use std::time::Duration;

use hyper::Request;
use hyper::body::Bytes;
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use instant_acme::{Account, AccountBuilder, BodyWrapper, BytesResponse, HttpClient, NewAccount};
use tokio::sync::OnceCell;
use tokio::time::timeout;

use crate::shelf::Shelf;
use crate::{Authority, Error};

/// How long the authority has to begin an answer.
const PATIENCE: Duration = Duration::from_secs(30);

/// The connections to an authority.
#[derive(Clone)]
struct Line(Client<HttpsConnector<HttpConnector>, BodyWrapper<Bytes>>);

impl HttpClient for Line {
    fn request(
        &self,
        req: Request<BodyWrapper<Bytes>>,
    ) -> Pin<Box<dyn Future<Output = Result<BytesResponse, instant_acme::Error>> + Send>> {
        let answered = timeout(PATIENCE, self.0.request(req));
        Box::pin(async move {
            let late = |late| instant_acme::Error::Other(Box::new(late));
            let lost = |lost| instant_acme::Error::Other(Box::new(lost));
            let answer = answered.await.map_err(late)?.map_err(lost)?;
            Ok(BytesResponse::from(answer))
        })
    }
}

/// The account at an [`Authority`], opened when it is needed first.
pub(crate) struct Accounts {
    authority: Authority,
    line: Line,
    account: OnceCell<Account>,
}

impl fmt::Debug for Accounts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Accounts")
            .field("authority", &self.authority)
            .finish_non_exhaustive()
    }
}

impl Accounts {
    /// Those at `authority`.
    pub(crate) fn at(authority: Authority) -> io::Result<Self> {
        let roots = authority.roots().iter().cloned();
        let tls = oleaph_fetch::tls_trusting(roots).map_err(io::Error::other)?;
        let connector = HttpsConnectorBuilder::new()
            .with_tls_config(tls)
            .https_or_http()
            .enable_http1()
            .build();
        Ok(Self {
            authority,
            line: Line(Client::builder(TokioExecutor::new()).build(connector)),
            account: OnceCell::new(),
        })
    }

    /// The one that `keeping` keeps, or a new one, kept there. Whoever has the
    /// node ask the authority agrees to its terms.
    pub(crate) async fn open(&self, keeping: &Shelf) -> Result<Account, Error> {
        let opened = self.account.get_or_try_init(async || {
            if let Some(kept) = keeping.account().await? {
                return self.kept(&kept).await;
            }
            let new = NewAccount {
                contact: &[],
                terms_of_service_agreed: true,
                only_return_existing: false,
            };
            let directory = self.authority.directory().to_owned();
            let created = self.builder().create(&new, directory, None).await?;
            let credentials = serde_json::to_vec(&created.1).map_err(io::Error::from)?;
            // Another may have made one meanwhile: all go by the same.
            self.kept(&keeping.keep_account(credentials).await?).await
        });
        opened.await.cloned()
    }

    /// The one whose `credentials` are kept.
    async fn kept(&self, credentials: &[u8]) -> Result<Account, Error> {
        let kept = serde_json::from_slice(credentials).map_err(io::Error::from)?;
        Ok(self.builder().from_credentials(kept).await?)
    }

    fn builder(&self) -> AccountBuilder {
        Account::builder_with_http(Box::new(self.line.clone()))
    }
}
