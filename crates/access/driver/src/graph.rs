//! The graph of a space, asked in bytes, as whoever it is asked for sees it.

use std::future::Future;

use oleaph_crypto::Principal;
use oleaph_doors::Load;
use oleaph_query::{Room, Statement};
use oleaph_storage::{Deadline, Delivery};

use crate::asker::{Asker, Asking};
use crate::failure::{Code, Failure};
use crate::frame::Answer;
use crate::rows::Rows;
use crate::space::Space;
use crate::stop::Stop;

/// The principal of the user whom a program that signs its users in itself
/// knows as `id`, as text.
#[must_use]
pub fn principal_of(id: &str) -> String {
    Principal::of_user(id).to_string()
}

/// The graph of a space, as whoever it is asked for sees it.
#[derive(Debug, Clone)]
pub struct Graph {
    space: Space,
    asking: Asking,
}

impl Graph {
    /// That of `space`, all of it.
    #[must_use]
    pub const fn new(space: Space) -> Self {
        Self {
            space,
            asking: Asking::of(Asker::Program),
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
        Ok(self.by(Asker::User(user)))
    }

    /// The same, asked by the user `user`, or by one who did not sign in, whom
    /// somebody else found out.
    #[must_use]
    pub fn as_user(&self, user: Option<Principal>) -> Self {
        self.by(Asker::User(user))
    }

    fn by(&self, asker: Asker) -> Self {
        Self {
            space: self.space.clone(),
            asking: self.asking.by(asker),
        }
    }

    /// The same, for one request, whose answer takes its memory of what `load`
    /// does.
    #[must_use]
    pub fn sharing(self, load: Load) -> Self {
        let asking = self.asking.within(Room::sharing(load));
        Self { asking, ..self }
    }

    /// What the statement of the frame `asked` comes to, as a frame, unless
    /// `stop` comes first to one that changes nothing.
    pub fn query(&self, asked: &[u8], stop: Stop) -> impl Future<Output = Answer> + Send + use<> {
        let (asking, asked) = (self.asking.clone(), Statement::decode(asked));
        self.space.answer(move |here, joined| async move {
            let asked = asked?;
            let queries = asking.queries(joined.client(), joined.names());
            let answer = Box::pin(stop.or(queries.answer(here, &asked), || asked.only_reads()));
            Ok(Some(oleaph_query::frame::answer(&answer.await?)?))
        })
    }

    /// The rows of what the statement of the frame `asked` finds, however many
    /// there are.
    #[must_use]
    pub fn stream(&self, asked: &[u8]) -> Rows {
        Rows::new(self.space.clone(), self.asking.clone(), asked)
    }

    /// The same, asked by a request which changes what it changes once, however
    /// often it comes, as `delivery` says, if it is a user's who signed in.
    #[must_use]
    pub fn once(&self, delivery: Delivery) -> Self {
        self.by(match self.asking.asker() {
            Asker::User(Some(user)) => Asker::Once(user, delivery),
            other @ (Asker::Program | Asker::User(None) | Asker::Once(..)) => other,
        })
    }

    /// The space it is of.
    pub(crate) const fn space(&self) -> &Space {
        &self.space
    }

    /// All of the space, for the program itself.
    ///
    /// # Errors
    ///
    /// When the graph is asked for a user: maps know no permissions.
    pub fn whole(&self) -> Result<&Space, Failure> {
        match self.asking.asker() {
            Asker::Program => Ok(&self.space),
            Asker::User(_) | Asker::Once(..) => Err(Failure::rejected(
                &"a user asks for the graph alone: the space's maps know no permissions",
            )),
        }
    }

    /// For whom it is asked.
    pub(crate) const fn asker(&self) -> Asker {
        self.asking.asker()
    }

    /// The graph as it is now, for reads that agree with each other.
    ///
    /// # Errors
    ///
    /// When the cluster was left.
    pub fn snapshot(&self) -> Result<Snapshot, Failure> {
        let joined = self.space.joined()?;
        let now = oleaph_client::Snapshot::now(joined.client(), self.space.id());
        Ok(self.at(now.moment()))
    }

    /// The graph as of `moment`, which an earlier snapshot was of.
    #[must_use]
    pub fn at(&self, moment: Deadline) -> Snapshot {
        Snapshot {
            graph: self.clone(),
            moment,
        }
    }
}

/// The graph of a space as of one moment.
#[derive(Debug, Clone)]
pub struct Snapshot {
    graph: Graph,
    moment: Deadline,
}

impl Snapshot {
    /// The moment it is of.
    #[must_use]
    pub const fn moment(&self) -> Deadline {
        self.moment
    }

    /// What the statement of the frame `asked` finds, as a frame, unless `stop`
    /// comes first. One that changes the graph fails.
    pub fn query(&self, asked: &[u8], stop: Stop) -> impl Future<Output = Answer> + Send + use<> {
        let (moment, asking) = (self.moment, self.graph.asking.clone());
        let asked = Statement::decode(asked);
        self.graph.space.answer(move |here, joined| async move {
            let asked = asked?;
            let queries = asking.queries(joined.client(), joined.names());
            let answer = asked.answered(async |within, text, parameters| {
                let queries = queries.within(within);
                Ok::<_, Failure>(queries.read_at((here, moment), text, parameters).await?)
            });
            let answer = stop.or(answer, || true).await?;
            Ok(Some(oleaph_query::frame::answer(&answer)?))
        })
    }
}
