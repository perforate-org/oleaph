//! What Python sees: a cluster joined, its spaces, and what a key held as
//! it was looked at. `oleaph/` wraps each; programs use those.
//!
//! A call copies what it was handed, starts the work on Tokio's threads, and
//! returns the future of its answer, or the answer where the cluster was joined
//! by [`connect_now`].
#![expect(
    clippy::missing_errors_doc,
    reason = "every call fails as the module says, or when Python has no memory left"
)]

use std::path::PathBuf;

use pyo3::exceptions::PyOSError;
use pyo3::prelude::*;
use pyo3::types::PyBytes;
use pyo3::{IntoPyObjectExt as _, intern};

use oleaph_driver::GivenKey;

use crate::answers::Answers;
use crate::work::raised;

/// An answer, or the future of one.
type Answered<'py> = PyResult<Bound<'py, PyAny>>;

/// Joins the cluster at `url`.
///
/// It is joined as the client that holds a key, or the secret in a directory,
/// believing the charters in the files `charters`, with room for `cache` bytes
/// of copies.
#[pyfunction]
pub fn connect(
    py: Python<'_>,
    url: Option<String>,
    holding: (Option<String>, Option<PathBuf>),
    charters: Vec<PathBuf>,
    cache: Option<usize>,
) -> Answered<'_> {
    let asyncio = py.import(intern!(py, "asyncio"))?;
    let event_loop = asyncio.call_method0(intern!(py, "get_running_loop"))?;
    let answers = Answers::on(event_loop.unbind()).map_err(PyOSError::new_err)?;
    joining(py, answers, (url, holding, charters, cache))
}

/// The same, for a program that waits for the answers of its calls.
#[pyfunction]
pub fn connect_now(
    py: Python<'_>,
    url: Option<String>,
    holding: (Option<String>, Option<PathBuf>),
    charters: Vec<PathBuf>,
    cache: Option<usize>,
) -> Answered<'_> {
    joining(py, Answers::Now, (url, holding, charters, cache))
}

/// What a cluster is joined by, as [`connect`] is given it.
type Joining = (
    Option<String>,
    (Option<String>, Option<PathBuf>),
    Vec<PathBuf>,
    Option<usize>,
);

fn joining(
    py: Python<'_>,
    answers: Answers,
    (url, (key, key_dir), charters, cache): Joining,
) -> Answered<'_> {
    let work = oleaph_driver::Cluster::join(url, GivenKey::new(key, key_dir), charters, cache);
    answers.clone().answer(py, work, |py, joined| {
        answers.hold(py)?;
        Cluster { joined, answers }.into_py_any(py)
    })
}

/// The public key a node lets the client that holds `key`, or the secret in
/// `key_dir`, in by.
#[pyfunction]
pub fn public_key(
    py: Python<'_>,
    key: Option<String>,
    key_dir: Option<PathBuf>,
) -> PyResult<String> {
    let key = GivenKey::new(key, key_dir);
    key.public().map_err(|failure| raised(py, &failure))
}

/// A new key of a client, and its public half.
#[pyfunction]
pub fn new_key(py: Python<'_>) -> PyResult<(String, String)> {
    oleaph_driver::new_key().map_err(|failure| raised(py, &failure))
}

/// The principal of the user whom the program knows as `id`.
#[pyfunction]
#[must_use]
pub fn principal_of(id: &str) -> String {
    oleaph_driver::principal_of(id)
}

/// The query `text`, in `"sql"` or `"gql"`, with a `?` for each value in it.
#[pyfunction]
#[must_use]
pub fn shape(language: &str, text: &str) -> String {
    oleaph_driver::shape(language, text)
}

/// A cluster joined.
#[pyclass(frozen, module = "oleaph._native")]
#[derive(Debug)]
pub struct Cluster {
    joined: oleaph_driver::Cluster,
    answers: Answers,
}

#[pymethods]
impl Cluster {
    /// The space named `name`, or else the one the URL names.
    #[pyo3(signature = (name))]
    pub fn space<'py>(&self, py: Python<'py>, name: Option<String>) -> Answered<'py> {
        let answers = self.answers.clone();
        let work = self.joined.space(name);
        self.answers
            .answer(py, work, |py, here| Space { here, answers }.into_py_any(py))
    }

    /// Leaves the cluster once what is under way is done.
    pub fn close(&self, py: Python<'_>) -> PyResult<()> {
        if self.joined.leave() {
            self.answers.release(py)?;
        }
        Ok(())
    }
}

/// A space of a cluster joined, whose keys and values are bytes: each
/// call is as `oleaph_driver::Space` says.
#[pyclass(frozen, module = "oleaph._native")]
#[derive(Debug)]
pub struct Space {
    here: oleaph_driver::Space,
    answers: Answers,
}

#[pymethods]
impl Space {
    /// What it is called.
    #[getter]
    #[must_use]
    pub fn name(&self) -> &str {
        self.here.name()
    }

    /// The value `key` holds, or nothing.
    pub fn get<'py>(&self, py: Python<'py>, key: &[u8]) -> Answered<'py> {
        self.answers.bytes(py, self.here.get(key))
    }

    /// The value `key` holds, after how much longer it is there, or nothing.
    pub fn get_expiring<'py>(&self, py: Python<'py>, key: &[u8]) -> Answered<'py> {
        self.answers.bytes(py, self.here.get_expiring(key))
    }

    /// The values the keys of the frame `keys` hold, as a frame.
    pub fn get_many<'py>(&self, py: Python<'py>, keys: &[u8]) -> Answered<'py> {
        self.answers.bytes(py, self.here.get_many(keys))
    }

    /// The same, if a copy that is good is kept of each.
    #[must_use]
    pub fn copies<'py>(&self, py: Python<'py>, keys: &[u8]) -> Option<Bound<'py, PyBytes>> {
        let copies = self.here.copies(keys)?;
        Some(PyBytes::new(py, &copies))
    }

    /// The same, by the copies that are good.
    pub fn cached<'py>(&self, py: Python<'py>, keys: &[u8]) -> Answered<'py> {
        self.answers.bytes(py, self.here.cached(keys))
    }

    /// The entries the window of the frame `asked` asks for.
    pub fn range<'py>(&self, py: Python<'py>, asked: &[u8]) -> Answered<'py> {
        self.answers.long(py, |stop| self.here.range(asked, stop))
    }

    /// The first of the entries [`Space::range`] reads, and the frame
    /// to ask for the next page with.
    pub fn page<'py>(&self, py: Python<'py>, asked: &[u8]) -> Answered<'py> {
        self.answers.bytes(py, self.here.page(asked))
    }

    /// Applies the writes of the frame `writes`, all or none: what its adds
    /// came to, as a frame.
    pub fn write<'py>(&self, py: Python<'py>, writes: &[u8]) -> Answered<'py> {
        self.answers.bytes(py, self.here.write(writes))
    }

    /// The space's graph, all of it.
    #[must_use]
    pub fn graph(&self) -> Graph {
        Graph {
            graph: oleaph_driver::Graph::new(self.here.clone()),
            answers: self.answers.clone(),
        }
    }

    /// Questions to follow: none yet.
    #[must_use]
    pub fn live(&self) -> Live {
        Live {
            live: oleaph_driver::Live::new(&self.here),
            answers: self.answers.clone(),
        }
    }

    /// A transaction of the space.
    pub fn transact(&self, py: Python<'_>) -> PyResult<Transaction> {
        let begun = self
            .here
            .transact()
            .map_err(|failure| raised(py, &failure))?;
        let answers = self.answers.clone();
        Ok(Transaction { begun, answers })
    }

    /// What `key` holds, to write to it while it still does.
    pub fn look<'py>(&self, py: Python<'py>, key: &[u8]) -> Answered<'py> {
        let answers = self.answers.clone();
        self.answers.answer(py, self.here.look(key), |py, seen| {
            Look { seen, answers }.into_py_any(py)
        })
    }
}

/// A transaction under way: each call writes the frame `writes` first, and is
/// as `oleaph_driver::Transaction` says.
#[pyclass(frozen, module = "oleaph._native")]
#[derive(Debug)]
pub struct Transaction {
    begun: oleaph_driver::Transaction,
    answers: Answers,
}

#[pymethods]
impl Transaction {
    /// The values the keys of the frame `keys` hold, as a frame.
    pub fn get_many<'py>(&self, py: Python<'py>, writes: &[u8], keys: &[u8]) -> Answered<'py> {
        self.answers.bytes(py, self.begun.get_many(writes, keys))
    }

    /// The entries the window of the frame `asked` asks for.
    pub fn range<'py>(&self, py: Python<'py>, writes: &[u8], asked: &[u8]) -> Answered<'py> {
        self.answers.bytes(py, self.begun.range(writes, asked))
    }

    /// What the statement of the frame `asked` comes to.
    pub fn query<'py>(&self, py: Python<'py>, writes: &[u8], asked: &[u8]) -> Answered<'py> {
        self.answers.bytes(py, self.begun.query(writes, asked))
    }

    /// Commits all it wrote, or none.
    pub fn commit<'py>(&self, py: Python<'py>, writes: &[u8]) -> Answered<'py> {
        self.answers.bytes(py, self.begun.commit(writes))
    }

    /// Ends it without a write: whether what it read stood at one moment.
    pub fn verify<'py>(&self, py: Python<'py>) -> Answered<'py> {
        self.answers.bytes(py, self.begun.verify())
    }
}

/// The graph of a space: each call is as `oleaph_driver::Graph` says.
#[pyclass(frozen, module = "oleaph._native")]
#[derive(Debug)]
pub struct Graph {
    graph: oleaph_driver::Graph,
    answers: Answers,
}

#[pymethods]
impl Graph {
    /// The same, as the user whose principal is `user` sees and changes it, or
    /// one who did not sign in.
    #[pyo3(signature = (user))]
    pub fn for_user(&self, py: Python<'_>, user: Option<&str>) -> PyResult<Self> {
        let graph = self.graph.for_user(user);
        Ok(Self {
            graph: graph.map_err(|failure| raised(py, &failure))?,
            answers: self.answers.clone(),
        })
    }

    /// Questions to follow: none yet.
    #[must_use]
    pub fn live(&self) -> Live {
        Live {
            live: oleaph_driver::Live::beside(&self.graph),
            answers: self.answers.clone(),
        }
    }

    /// What the statement of the frame `asked` comes to.
    pub fn query<'py>(&self, py: Python<'py>, asked: &[u8]) -> Answered<'py> {
        self.answers.long(py, |stop| self.graph.query(asked, stop))
    }

    /// The rows of what the statement of the frame `asked` finds.
    #[must_use]
    pub fn stream(&self, asked: &[u8]) -> Rows {
        Rows {
            rows: self.graph.stream(asked),
            answers: self.answers.clone(),
        }
    }

    /// The graph as it is now, for reads that agree with each other.
    pub fn snapshot(&self, py: Python<'_>) -> PyResult<Snapshot> {
        let then = self.graph.snapshot();
        Ok(Snapshot {
            then: then.map_err(|failure| raised(py, &failure))?,
            answers: self.answers.clone(),
        })
    }
}

/// Some questions whose answers are told again when they change: each call is
/// as `oleaph_driver::Live` says.
#[pyclass(frozen, module = "oleaph._native")]
#[derive(Debug)]
pub struct Live {
    live: oleaph_driver::Live,
    answers: Answers,
}

#[pymethods]
impl Live {
    /// Asks what the keys of the frame `keys` hold in `space`, too.
    pub fn get_many(&self, py: Python<'_>, space: &Space, keys: &[u8]) -> PyResult<()> {
        let asked = self.live.get_many(&space.here, keys);
        asked.map_err(|failure| raised(py, &failure))
    }

    /// Asks for the entries of the window of the frame `asked` in `space`, too.
    pub fn range(&self, py: Python<'_>, space: &Space, asked: &[u8]) -> PyResult<()> {
        let asked = self.live.range(&space.here, asked);
        asked.map_err(|failure| raised(py, &failure))
    }

    /// Asks what the statement of the frame `asked` finds in `graph`, too.
    pub fn query(&self, py: Python<'_>, graph: &Graph, asked: &[u8]) -> PyResult<()> {
        let asked = self.live.query(&graph.graph, asked);
        asked.map_err(|failure| raised(py, &failure))
    }

    /// Those answers that are others than were told before, once there are any.
    pub fn next<'py>(&self, py: Python<'py>) -> Answered<'py> {
        self.answers.long(py, |stop| self.live.next(stop))
    }
}

/// The rows of an answer: each call is as `oleaph_driver::Rows` says.
#[pyclass(frozen, module = "oleaph._native")]
#[derive(Debug)]
pub struct Rows {
    rows: oleaph_driver::Rows,
    answers: Answers,
}

#[pymethods]
impl Rows {
    /// The next page as a frame, or nothing after the last.
    pub fn next<'py>(&self, py: Python<'py>) -> Answered<'py> {
        self.answers.long(py, |stop| self.rows.next(stop))
    }
}

/// The graph of a space as of one moment.
#[pyclass(frozen, module = "oleaph._native")]
#[derive(Debug)]
pub struct Snapshot {
    then: oleaph_driver::Snapshot,
    answers: Answers,
}

#[pymethods]
impl Snapshot {
    /// What the statement of the frame `asked` finds.
    pub fn query<'py>(&self, py: Python<'py>, asked: &[u8]) -> Answered<'py> {
        self.answers.long(py, |stop| self.then.query(asked, stop))
    }
}

/// What a key held as it was looked at.
#[pyclass(frozen, module = "oleaph._native")]
#[derive(Debug)]
pub struct Look {
    seen: oleaph_driver::Look,
    answers: Answers,
}

#[pymethods]
impl Look {
    /// The value it held, or nothing.
    #[must_use]
    pub fn held(&self) -> Option<&[u8]> {
        self.seen.held()
    }

    /// Applies the writes of the frame `writes` if the key was
    /// not written since.
    pub fn write<'py>(&self, py: Python<'py>, writes: &[u8]) -> Answered<'py> {
        self.answers.bytes(py, self.seen.write(writes))
    }
}
