//! What Python sees: a cluster joined, its namespaces, and what a key held as
//! it was looked at. `oleaph/` wraps each; programs use those.
//!
//! A call copies what it was handed, starts the work on Tokio's threads, and
//! returns the future of its answer.
#![expect(
    clippy::missing_errors_doc,
    reason = "every call fails as the module says, or when Python has no memory left"
)]

use std::path::PathBuf;

use pyo3::exceptions::PyOSError;
use pyo3::prelude::*;
use pyo3::{IntoPyObjectExt as _, intern};

use crate::answers::{Answers, raised};

/// A future of the event loop.
type Future<'py> = PyResult<Bound<'py, PyAny>>;

/// Joins a cluster, whose calls are awaited on the event loop that runs now.
///
/// It is joined as the client whose secret is in `dir`, asking `peers`, each
/// `<id>=<addr>,<key>`, first, and believing the charters in the files
/// `charters`.
#[pyfunction]
pub fn connect(
    py: Python<'_>,
    dir: PathBuf,
    peers: Vec<String>,
    charters: Vec<PathBuf>,
) -> Future<'_> {
    let asyncio = py.import(intern!(py, "asyncio"))?;
    let event_loop = asyncio.call_method0(intern!(py, "get_running_loop"))?;
    let answers = Answers::on(event_loop.unbind()).map_err(PyOSError::new_err)?;
    let work = oleaph_driver::Cluster::join(dir, peers, charters);
    answers.clone().answer(py, work, |py, joined| {
        answers.hold(py)?;
        Cluster { joined, answers }.into_py_any(py)
    })
}

/// The public key a node lets the client whose secret is in `dir` in by.
#[pyfunction]
#[expect(
    clippy::needless_pass_by_value,
    reason = "PyO3 hands a path over by value"
)]
pub fn client_key(py: Python<'_>, dir: PathBuf) -> PyResult<String> {
    oleaph_driver::client_key(&dir).map_err(|failure| raised(py, &failure))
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
    /// The namespace named `name`.
    pub fn namespace<'py>(&self, py: Python<'py>, name: String) -> Future<'py> {
        let answers = self.answers.clone();
        let work = self.joined.namespace(name);
        self.answers.answer(py, work, |py, here| {
            Namespace { here, answers }.into_py_any(py)
        })
    }

    /// Leaves the cluster once what is under way is done.
    pub fn close(&self, py: Python<'_>) -> PyResult<()> {
        if self.joined.leave() {
            self.answers.release(py, 1)?;
        }
        Ok(())
    }
}

/// A namespace of a cluster joined, whose keys and values are bytes: each
/// call is as `oleaph_driver::Namespace` says.
#[pyclass(frozen, module = "oleaph._native")]
#[derive(Debug)]
pub struct Namespace {
    here: oleaph_driver::Namespace,
    answers: Answers,
}

#[pymethods]
impl Namespace {
    /// The value `key` holds, or nothing.
    pub fn get<'py>(&self, py: Python<'py>, key: &[u8]) -> Future<'py> {
        self.answers.bytes(py, self.here.get(key))
    }

    /// The values the keys of the frame `keys` hold, as a frame.
    pub fn get_all<'py>(&self, py: Python<'py>, keys: &[u8]) -> Future<'py> {
        self.answers.bytes(py, self.here.get_all(keys))
    }

    /// The entries from `start` on, before `end` if there is one.
    pub fn range<'py>(&self, py: Python<'py>, start: &[u8], end: Option<&[u8]>) -> Future<'py> {
        self.answers.bytes(py, self.here.range(start, end))
    }

    /// The first of the entries [`Namespace::range`] reads, and where the
    /// next page starts.
    pub fn page<'py>(&self, py: Python<'py>, start: &[u8], end: Option<&[u8]>) -> Future<'py> {
        self.answers.bytes(py, self.here.page(start, end))
    }

    /// Applies the puts and removes of the frame `writes`, all or none.
    pub fn write<'py>(&self, py: Python<'py>, writes: &[u8]) -> Future<'py> {
        self.answers.bytes(py, self.here.write(writes))
    }

    /// Applies the writes of the frame `writes` on their one shard, if
    /// their conditions hold.
    pub fn run<'py>(&self, py: Python<'py>, writes: &[u8]) -> Future<'py> {
        self.answers.bytes(py, self.here.run(writes))
    }

    /// What the graph read of the frame `read` finds.
    pub fn read_graph<'py>(&self, py: Python<'py>, read: &[u8]) -> Future<'py> {
        self.answers.bytes(py, self.here.read_graph(read))
    }

    /// What the graph change of the frame `change` did.
    pub fn change_graph<'py>(&self, py: Python<'py>, change: &[u8]) -> Future<'py> {
        self.answers.bytes(py, self.here.change_graph(change))
    }

    /// Adds the node the frame `node` asks for.
    pub fn add_node<'py>(&self, py: Python<'py>, node: &[u8]) -> Future<'py> {
        self.answers.bytes(py, self.here.add_node(node))
    }

    /// What the query of the frame `asked` answers.
    pub fn query<'py>(&self, py: Python<'py>, asked: &[u8]) -> Future<'py> {
        self.answers.bytes(py, self.here.query(asked))
    }

    /// Calls the label of the frame `named` what it says.
    pub fn name_label<'py>(&self, py: Python<'py>, named: &[u8]) -> Future<'py> {
        self.answers.bytes(py, self.here.name_label(named))
    }

    /// The graph as it is now, for reads that agree with each other.
    pub fn snapshot(&self, py: Python<'_>) -> PyResult<Snapshot> {
        let then = self
            .here
            .snapshot()
            .map_err(|failure| raised(py, &failure))?;
        let answers = self.answers.clone();
        Ok(Snapshot { then, answers })
    }

    /// What `key` holds, to write to it while it still does.
    pub fn look<'py>(&self, py: Python<'py>, key: &[u8]) -> Future<'py> {
        let answers = self.answers.clone();
        self.answers.answer(py, self.here.look(key), |py, seen| {
            Look { seen, answers }.into_py_any(py)
        })
    }
}

/// The graph of a namespace as of one moment.
#[pyclass(frozen, module = "oleaph._native")]
#[derive(Debug)]
pub struct Snapshot {
    then: oleaph_driver::Snapshot,
    answers: Answers,
}

#[pymethods]
impl Snapshot {
    /// What each graph read of the frame `reads` finds, in their order.
    pub fn read<'py>(&self, py: Python<'py>, reads: &[u8]) -> Future<'py> {
        self.answers.bytes(py, self.then.read(reads))
    }

    /// The nodes the walk of the frame `walk` comes to.
    pub fn follow<'py>(&self, py: Python<'py>, walk: &[u8]) -> Future<'py> {
        self.answers.bytes(py, self.then.follow(walk))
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

    /// Applies the writes of the frame `writes` as [`Namespace::run`]
    /// does, if the key was not written since.
    pub fn run<'py>(&self, py: Python<'py>, writes: &[u8]) -> Future<'py> {
        self.answers.bytes(py, self.seen.run(writes))
    }
}
