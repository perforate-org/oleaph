//! Putting versions of apps for the CI jobs that ask the node to, over HTTP.
//!
//! The meta shard records who publishes the apps of a crash fault tolerant
//! space, and takes this node's word for what a job may do. The shards of a
//! Byzantine fault tolerant one record that themselves, and take no word but
//! that of the job's own token.

use std::fmt::Display;
use std::pin::Pin;
use std::sync::Arc;

use oleaph_bft::{Commission, Pass};
use oleaph_client::{Bearer, Brought, Cargo, Client, Controller, Direct, Error, Shards as _};
use oleaph_jobs::PublisherId;
use oleaph_makings::Makings;
use oleaph_meta::{Assurance, Meta, MetaError, Publication, SpaceName, Standing};
use oleaph_net::{Inbox, Near, Quic, Replica, Wall};
use oleaph_objects::{Catalog, Keys, Store};
use oleaph_publish::{Came, Ledger, Running, Unpublished, Warrant};
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{Abort, AppName, Editions};

/// The records of publishers, as the node reaches those who keep them.
#[derive(Debug)]
pub struct Records {
    inbox: Inbox,
    quic: Quic,
    client: Arc<Client<Near, Wall>>,
}

/// Who keeps the records of a space.
enum Keeper {
    /// The meta shard.
    Meta(Arc<Replica>),
    /// The shards of the space, whose members take nobody's word.
    Committee(SpaceId),
}

impl Records {
    /// Those that the replica of the meta shard in `inbox` knows the leader
    /// of, which is asked over `quic`, and the spaces that `client` reaches.
    #[must_use]
    pub const fn new(inbox: Inbox, quic: Quic, client: Arc<Client<Near, Wall>>) -> Self {
        Self {
            inbox,
            quic,
            client,
        }
    }

    /// Who keeps the records of the space called `name`.
    async fn keeper(&self, name: &SpaceName) -> Result<Keeper, Unpublished> {
        let known = match self.client.space(name) {
            // It may be one that shares its shard, of which no registry tells.
            None => self.client.learn_named(name).await,
            known @ Some(_) => known,
        };
        let own = known.filter(|id| self.client.assurance(*id) == Some(Assurance::Bft));
        if let Some(space) = own {
            return Ok(Keeper::Committee(space));
        }
        let meta = self.inbox.replica(ShardId::META);
        meta.map(Keeper::Meta)
            .ok_or_else(|| Unpublished::unasked(MetaError::NoLeader))
    }

    fn controller(&self) -> Controller<'_, Client<Near, Wall>> {
        Controller::new(&self.client)
    }

    /// Has the shards of `space` put the version that `publication` brings in
    /// place, by the token of `warrant`.
    async fn bring(
        &self,
        space: SpaceId,
        publication: &Publication,
        warrant: Warrant,
    ) -> Result<Came, Unpublished> {
        // The shards would refuse the token, but could not tell why.
        if publication.plan().is_some() {
            let why = "in a bft space a controller signs the plan of a version that some people get \
                       first: bring it to be tried, or ask without a plan";
            return Err(Unpublished::Refused(why.to_owned()));
        }
        let ask = warrant.ask();
        let Some(version) = publication.consignment() else {
            return self.close(space, warrant).await;
        };
        let cargo = Cargo::new(
            (
                Commission::new(
                    warrant.token().to_owned(),
                    warrant.key().cloned(),
                    ask.clone(),
                    version.manifest().clone(),
                ),
                Pass::new(*publication.fingerprint()),
            ),
            (version.app().clone(), version.debut()),
            version.body(),
        );
        let cargo = cargo.with(version.parts());
        let bearer = Bearer::new(&*self.client);
        let why = match bearer.bring(space, &cargo).await.map_err(unasked)? {
            Brought::InPlace => return Ok(Came::Placed),
            Brought::Lacking(parts) => return Ok(Came::Lacking(parts)),
            Brought::Refused(why) => why,
            _ => return Err(unasked(ELSE)),
        };
        let turn = self.controller().turn(space, version.app()).await;
        let turn = turn.map_err(unasked)?;
        if ask.is_overtaken(turn) {
            return Ok(Came::Overtaken(turn));
        }
        Err(Unpublished::Refused(why))
    }

    /// Has the shards of `space` remove the app for the pull request that
    /// `warrant` closes.
    async fn close(&self, space: SpaceId, warrant: Warrant) -> Result<Came, Unpublished> {
        let ask = warrant.ask().clone();
        let id = ask.publisher();
        let found = self.controller().publishers(space, Some(id)).await;
        let found = found.map_err(unasked)?.remove(&id);
        let app = found.and_then(|standing| standing.enrolment().app_for(ask.right()));
        let app = app.ok_or_else(|| Unpublished::Refused("there is no such publisher".into()))?;
        let key = warrant.key().cloned();
        let commission = Commission::bare(warrant.token().to_owned(), key, ask);
        let bearer = Bearer::new(&*self.client);
        let came = bearer.close(space, (commission, &app)).await;
        match came.map_err(unasked)? {
            Brought::InPlace => Ok(Came::Placed),
            Brought::Refused(why) => Err(Unpublished::Refused(why)),
            Brought::Lacking(_) | _ => Err(unasked(ELSE)),
        }
    }
}

/// The live version of `app` in `space`, as a node that keeps it tells `shards`,
/// if there is one.
pub(super) async fn running(
    shards: &impl oleaph_client::Shards,
    space: SpaceId,
    app: &AppName,
) -> Result<Option<Running>, Error> {
    let shown = app.clone().into();
    // That it is `Send` is settled here, for any shards: the compiler gives up on
    // that of whoever asks `Client`, which is made of too many others.
    let asked: Pin<Box<dyn Future<Output = _> + Send>> =
        Box::pin(Direct::new(shards).face(space, &shown));
    match asked.await {
        Ok((digest, faced)) => {
            let makings = faced.built().and_then(Makings::read);
            Ok(Some(Running::new(digest, makings)))
        }
        Err(Error::Refused(Abort::Uninstalled)) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Why nothing came of what the shards were told.
const ELSE: &str = "the shards answered something else";

fn unasked(why: impl Display) -> Unpublished {
    Unpublished::unasked(why)
}

impl Ledger for Records {
    async fn standing(
        &self,
        space: &SpaceName,
        id: PublisherId,
    ) -> Result<Option<Standing>, Unpublished> {
        match self.keeper(space).await? {
            Keeper::Meta(meta) => {
                let meta = Meta::new(&meta, &self.quic);
                meta.standing(space.clone(), id).await.map_err(unasked)
            }
            Keeper::Committee(own) => {
                let found = self.controller().publishers(own, Some(id)).await;
                Ok(found.map_err(unasked)?.remove(&id))
            }
        }
    }

    async fn publish(
        &self,
        space: &SpaceName,
        publication: Publication,
        warrant: Warrant,
    ) -> Result<Came, Unpublished> {
        match self.keeper(space).await? {
            Keeper::Meta(meta) => {
                let meta = Meta::new(&meta, &self.quic);
                let came = meta.publish(space.clone(), publication).await;
                came.map(Came::Recorded).map_err(unasked)
            }
            Keeper::Committee(own) => self.bring(own, &publication, warrant).await,
        }
    }

    fn catalog(&self, space: &SpaceName) -> Option<Catalog<impl Store>> {
        let known = self.client.space(space)?;
        // What a bucket lacks is sent: it has to tell of all it has now.
        Some(Catalog::new(Keys::current(&self.client, known)))
    }

    async fn editions(
        &self,
        space: &SpaceName,
        app: &AppName,
    ) -> Result<Option<Editions>, Unpublished> {
        let known = self.client.space(space);
        let known = known.ok_or_else(|| unasked("the node does not know the space yet"))?;
        if self.client.assurance(known) == Some(Assurance::Bft) {
            return match self.controller().versions(known, app).await {
                Ok(kept) => Ok(Some(kept)),
                Err(Error::Refused(Abort::Uninstalled)) => Ok(None),
                Err(error) => Err(unasked(error)),
            };
        }
        Ok(self.client.installed(known, app).map(|(kept, _)| kept))
    }

    async fn running(
        &self,
        space: &SpaceName,
        app: &AppName,
    ) -> Result<Option<Running>, Unpublished> {
        let known = self.client.space(space);
        let known = known.ok_or_else(|| unasked("the node does not know the space yet"))?;
        running(&*self.client, known, app).await.map_err(unasked)
    }
}
