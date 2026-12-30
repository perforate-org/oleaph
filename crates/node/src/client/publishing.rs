//! Putting versions of apps for the CI jobs that ask the node to, over HTTP.
//!
//! The meta shard records who publishes the apps of a crash fault tolerant
//! space, and takes this node's word for what a job may do. The shards of a
//! Byzantine fault tolerant one record that themselves, and take no word but
//! that of the job's own token.

use std::fmt::Display;
use std::sync::Arc;

use oleaph_bft::{Commission, Pass};
use oleaph_client::{Bearer, Brought, Cargo, Client, Controller, Error, Shards as _};
use oleaph_jobs::{PublisherId, Right};
use oleaph_meta::{Assurance, Meta, MetaError, Publication, SpaceName, Standing};
use oleaph_net::{Inbox, Near, Quic, Replica, Wall};
use oleaph_objects::{Catalog, Keys, Store};
use oleaph_publish::{Came, Ledger, Unpublished, Warrant};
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
    fn keeper(&self, name: &SpaceName) -> Result<Keeper, Unpublished> {
        let known = self.client.space(name);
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
        let Some(version) = publication.consignment() else {
            let why = "a bft space has no apps for pull requests yet";
            return Err(Unpublished::Refused(why.to_owned()));
        };
        // The shards would refuse the token, but could not tell why.
        if publication.plan().is_some() {
            let why = "in a bft space a controller signs the plan of a version that some people get \
                       first: bring it to be tried, or ask without a plan";
            return Err(Unpublished::Refused(why.to_owned()));
        }
        let ask = warrant.ask();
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
            _ => return Err(unasked("the shards answered something else")),
        };
        if ask.right() == Right::Live {
            let turn = self.controller().turn(space, version.app()).await;
            let turn = turn.map_err(unasked)?;
            if turn != ask.turn() {
                return Ok(Came::Overtaken(turn));
            }
        }
        Err(Unpublished::Refused(why))
    }
}

fn unasked(why: impl Display) -> Unpublished {
    Unpublished::unasked(why)
}

impl Ledger for Records {
    async fn standing(
        &self,
        space: &SpaceName,
        id: PublisherId,
    ) -> Result<Option<Standing>, Unpublished> {
        match self.keeper(space)? {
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
        match self.keeper(space)? {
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
}
