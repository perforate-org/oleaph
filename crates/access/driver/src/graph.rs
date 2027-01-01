//! The graph of a space, asked in bytes, as whoever it is asked for sees it.

use std::future::Future;
use std::sync::Arc;

use oleaph_client::Client;
use oleaph_crypto::Principal;
use oleaph_net::{Quic, Wall};
use oleaph_query::{Queries, Statement};
use oleaph_storage::Deadline;

use crate::failure::{Code, Failure};
use crate::frame::Answer;
use crate::link::Joined;
use crate::space::Space;
use crate::stop::Stop;

/// The principal of the user whom a program that signs its users in itself
/// knows as `id`, as text.
#[must_use]
pub fn principal_of(id: &str) -> String {
    Principal::of_user(id).to_string()
}

/// For whom a graph is asked.
#[derive(Debug, Clone, Copy)]
enum Asker {
    /// The program itself, which the space is open to.
    Program,
    /// A user of it, who sees and does what they were granted: who they are,
    /// or `None` for one who did not sign in.
    User(Option<Principal>),
}

impl Asker {
    /// The queries of what is `joined`, asked for them.
    fn queries(self, joined: &Joined) -> Queries<'_, Arc<Client<Quic, Wall>>> {
        let queries = Queries::knowing(joined.client(), joined.known());
        match self {
            Self::Program => queries,
            Self::User(user) => queries.by(user),
        }
    }
}

/// The graph of a space, as whoever it is asked for sees it.
#[derive(Debug, Clone)]
pub struct Graph {
    space: Space,
    asker: Asker,
}

impl Graph {
    /// That of `space`, all of it.
    #[must_use]
    pub const fn new(space: Space) -> Self {
        Self {
            space,
            asker: Asker::Program,
        }
    }

    /// The same, as the user whose principal is the text `user` sees and
    /// changes it, by what they were granted; `None` is one who did not sign
    /// in.
    ///
    /// # Errors
    ///
    /// When the text is not a principal.
    pub fn for_user(&self, user: Option<&str>) -> Result<Self, Failure> {
        let user = user.map(str::parse).transpose().map_err(|why| {
            let why = format!(
                "a user goes by a principal, and one is made of an id of yours with \
                 `principalOf` or `principal_of`: {why}"
            );
            Failure::new(Code::InvalidArgument, &why)
        })?;
        Ok(Self {
            space: self.space.clone(),
            asker: Asker::User(user),
        })
    }

    /// What the statement of the frame `asked` comes to, as a frame, unless
    /// `stop` comes first to one that changes nothing.
    pub fn query(&self, asked: &[u8], stop: Stop) -> impl Future<Output = Answer> + Send + use<> {
        let (by, asked) = (self.asker, Statement::decode(asked));
        self.space.answer(move |here, joined| async move {
            let asked = asked?;
            let queries = by.queries(&joined);
            let answer = Box::pin(stop.or(queries.answer(here, &asked), || asked.only_reads()));
            Ok(Some(oleaph_query::frame::answer(&answer.await?)?))
        })
    }

    /// The graph as it is now, for reads that agree with each other.
    ///
    /// # Errors
    ///
    /// When the cluster was left.
    pub fn snapshot(&self) -> Result<Snapshot, Failure> {
        let joined = self.space.joined()?;
        let now = oleaph_client::Snapshot::now(joined.client(), self.space.id());
        Ok(Snapshot {
            graph: self.clone(),
            moment: now.moment(),
        })
    }
}

/// The graph of a space as of one moment.
#[derive(Debug, Clone)]
pub struct Snapshot {
    graph: Graph,
    moment: Deadline,
}

impl Snapshot {
    /// What the statement of the frame `asked` finds, as a frame, unless `stop`
    /// comes first. One that changes the graph fails.
    pub fn query(&self, asked: &[u8], stop: Stop) -> impl Future<Output = Answer> + Send + use<> {
        let (moment, by, asked) = (self.moment, self.graph.asker, Statement::decode(asked));
        self.graph.space.answer(move |here, joined| async move {
            let asked = asked?;
            let queries = by.queries(&joined);
            let answer = asked.answered(async |within, text, parameters| {
                let queries = queries.within(within);
                Ok::<_, Failure>(queries.read_at((here, moment), text, parameters).await?)
            });
            let answer = stop.or(answer, || true).await?;
            Ok(Some(oleaph_query::frame::answer(&answer)?))
        })
    }
}
