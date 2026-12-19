//! The tree over a ledger's state, as the ledger grows it height by
//! height: in the ledger's own thread, or in a thread of its own.
//!
//! Hashing the leaves a height changed and the branches above them takes
//! about as long as applying the height. The ledger reads what the
//! leaves hold while its state is at the height ([`Growth`]), and once it
//! lets the tree grow apart ([`Arborist::apart`]), goes on to the next
//! height while a thread of the tree's own brings the tree up to date.
//! Whatever reads the tree waits for that thread to catch up; what each
//! height's tree says of the state comes as [`Grown`], in order, as soon
//! as it is there.

use std::collections::VecDeque;
use std::io;
use std::sync::Arc;
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};

use oleaph_crypto::merkle::Digest;
use parking_lot::{Condvar, MappedMutexGuard, Mutex, MutexGuard};

use super::certified::{Growth, Outline, StateTree, Summary};
use crate::checkpoint::Height;

/// What the tree of one height says of the state there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grown {
    height: Height,
    attested: Digest,
    outline: Outline,
}

impl Grown {
    /// The height.
    #[must_use]
    pub const fn height(&self) -> Height {
        self.height
    }

    /// The attested root of the state at the height.
    #[must_use]
    pub const fn attested(&self) -> Digest {
        self.attested
    }

    /// The outline of the state at the height.
    #[must_use]
    pub const fn outline(&self) -> &Outline {
        &self.outline
    }
}

/// Grows a ledger's [`StateTree`].
#[derive(Debug)]
pub(crate) struct Arborist {
    grove: Arc<Grove>,
    /// The thread that grows the tree, once it grows apart.
    apart: Option<Apart>,
}

/// The tree, and what grew of it, as the ledger and the tree's thread
/// both reach them.
#[derive(Debug, Default)]
struct Grove {
    kept: Mutex<Kept>,
    /// Told whenever a height grew.
    grew: Condvar,
}

#[derive(Debug, Default)]
struct Kept {
    tree: StateTree,
    /// How many heights were handed to grow, and how many grew.
    handed: u64,
    grown: u64,
    /// The heights that grew, not yet taken.
    ready: VecDeque<Grown>,
}

impl Kept {
    /// Counts one more height handed to grow.
    const fn hand(&mut self) {
        self.handed = self.handed.saturating_add(1);
    }

    /// Grows `growth` as `height`'s, which says `summary` besides.
    fn grow(&mut self, (height, summary, growth): Job) {
        self.tree.grow(growth);
        let attested = self.tree.attested(&summary);
        let outline = self.tree.outline(summary.clone());
        self.tree.seal(height, summary);
        self.grown = self.grown.saturating_add(1);
        self.ready.push_back(Grown {
            height,
            attested,
            outline,
        });
    }
}

/// A height for the tree's thread to grow.
type Job = (Height, Summary, Growth);

/// The tree's own thread: it ends, and is joined, when the sender drops.
#[derive(Debug)]
struct Apart {
    jobs: Option<Sender<Job>>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Apart {
    fn drop(&mut self) {
        drop(self.jobs.take());
        if let Some(thread) = self.thread.take() {
            let _ended = thread.join();
        }
    }
}

impl Arborist {
    /// Grows `tree`, in the ledger's own thread.
    pub(crate) fn new(tree: StateTree) -> Self {
        Self {
            grove: Arc::new(Grove {
                kept: Mutex::new(Kept {
                    tree,
                    ..Kept::default()
                }),
                grew: Condvar::new(),
            }),
            apart: None,
        }
    }

    /// Grows the tree from now on in a thread of its own, named `name`,
    /// and calls `grew` there each time a height grew.
    ///
    /// # Errors
    ///
    /// When the thread cannot be started.
    pub(crate) fn apart(
        &mut self,
        name: String,
        grew: impl Fn() + Send + 'static,
    ) -> io::Result<()> {
        let (jobs, taken) = mpsc::channel::<Job>();
        let grove = Arc::clone(&self.grove);
        let thread = thread::Builder::new().name(name).spawn(move || {
            for job in taken {
                grove.kept.lock().grow(job);
                let _woken = grove.grew.notify_all();
                grew();
            }
        })?;
        // What the old thread was handed it grows before it ends.
        self.apart = Some(Apart {
            jobs: Some(jobs),
            thread: Some(thread),
        });
        Ok(())
    }

    /// Grows `growth` as the tree of `height`, which says `summary`
    /// besides: at once, or in the tree's own thread.
    pub(crate) fn grow(&self, height: Height, summary: Summary, growth: Growth) {
        let job = (height, summary, growth);
        let sender = self.apart.as_ref().and_then(|apart| apart.jobs.as_ref());
        // Handed before it is sent: what reads the tree waits for it.
        self.grove.kept.lock().hand();
        let unsent = match sender {
            Some(sender) => sender.send(job).err().map(|mpsc::SendError(unsent)| unsent),
            None => Some(job),
        };
        // Without a thread, or with one gone, the ledger grows it itself.
        if let Some(unsent) = unsent {
            self.grove.kept.lock().grow(unsent);
        }
    }

    /// The tree, once every height handed to it grew.
    pub(crate) fn tree(&self) -> MappedMutexGuard<'_, StateTree> {
        MutexGuard::map(self.caught_up(), |kept| &mut kept.tree)
    }

    /// Takes the tree's place with `tree`, once every height handed to
    /// it grew: what grew of the old one is still taken.
    pub(crate) fn replace(&self, tree: StateTree) {
        self.caught_up().tree = tree;
    }

    /// The heights that grew since it was asked last, in order.
    pub(crate) fn grown(&self) -> Vec<Grown> {
        self.grove.kept.lock().ready.drain(..).collect()
    }

    fn caught_up(&self) -> MutexGuard<'_, Kept> {
        let mut kept = self.grove.kept.lock();
        while kept.grown < kept.handed {
            self.grove.grew.wait(&mut kept);
        }
        kept
    }
}

impl Clone for Arborist {
    /// The tree as it is once caught up, grown in the clone's own thread.
    fn clone(&self) -> Self {
        Self::new(self.tree().clone())
    }
}

impl PartialEq for Arborist {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.grove, &other.grove) || {
            let tree = self.tree().clone();
            tree == *other.tree()
        }
    }
}

impl Eq for Arborist {}
