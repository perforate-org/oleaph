//! A machine's upkeep beside its images, and how a leader slows down while a
//! quorum's disks are behind.

use super::paced::Paced;
use super::*;
use crate::image::Imaged;
use crate::node::imager::{self, Busy, Imager, Job, Served};
use crate::node::{Kept, Strain, Upkeep};

/// What a [`Record`]'s machine has to do on its disk, and how far it is behind.
#[derive(Debug, Clone)]
pub(super) struct Chores(Arc<Mutex<(Vec<Chore>, Strain)>>);

/// None, and no strain.
impl Default for Chores {
    fn default() -> Self {
        Self(Arc::new(Mutex::new((Vec::new(), Strain::NONE))))
    }
}

impl Chores {
    /// The next, which comes to what it says.
    pub(super) fn next(&self) -> Option<Box<dyn Upkeep>> {
        let chore = self.0.lock().unwrap().0.pop()?;
        Some(Box::new(chore))
    }

    pub(super) fn strain(&self) -> Strain {
        self.0.lock().unwrap().1
    }

    fn due(&self, chores: Vec<Chore>) {
        self.0.lock().unwrap().0 = chores;
    }

    fn strained(&self, strain: Strain) {
        self.0.lock().unwrap().1 = strain;
    }

    fn left(&self) -> usize {
        self.0.lock().unwrap().0.len()
    }
}

#[derive(Debug)]
enum Chore {
    /// It comes to this at once.
    Comes(Kept),
    Lasts(Lasting),
    Fails,
}

impl Upkeep for Chore {
    fn run(self: Box<Self>, goes_on: &dyn Fn() -> io::Result<()>) -> io::Result<Kept> {
        match *self {
            Self::Comes(kept) => Ok(kept),
            Self::Lasts(lasting) => Box::new(lasting).run(goes_on),
            Self::Fails => Err(io::Error::other("no room on the disk")),
        }
    }
}

/// Upkeep that ends once it is told to, or once its replica stopped.
#[derive(Debug)]
struct Lasting(mpsc::Receiver<()>);

impl Upkeep for Lasting {
    fn run(self: Box<Self>, goes_on: &dyn Fn() -> io::Result<()>) -> io::Result<Kept> {
        while self.0.recv_timeout(Duration::from_millis(1)).is_err() {
            goes_on()?;
        }
        Ok(Kept::Done)
    }
}

struct Breaking;

impl Upkeep for Breaking {
    fn run(self: Box<Self>, _goes_on: &dyn Fn() -> io::Result<()>) -> io::Result<Kept> {
        breaks();
        Ok(Kept::Done)
    }
}

type Image = Vec<Vec<u8>>;

/// Ends the upkeep once an image was taken, where it has the way to.
struct Serving {
    ends: Mutex<Option<mpsc::Sender<()>>>,
    images: AtomicU64,
    kept: Mutex<Vec<Result<Kept, String>>>,
    stopped: AtomicBool,
}

impl Serving {
    fn new(ends: Option<mpsc::Sender<()>>) -> Self {
        Self {
            ends: Mutex::new(ends),
            images: AtomicU64::new(0),
            kept: Mutex::default(),
            stopped: AtomicBool::new(false),
        }
    }

    /// What came of the upkeep it served.
    fn came(self) -> Vec<Result<Kept, String>> {
        self.kept.into_inner().unwrap()
    }
}

impl Served<Image> for Serving {
    fn imaged(&self, imaged: io::Result<Imaged<Image>>) {
        assert!(imaged.is_ok(), "the image is taken");
        let _before = self.images.fetch_add(1, Ordering::SeqCst);
        let ends = self.ends.lock().unwrap().take();
        if let Some(ends) = ends {
            ends.send(()).unwrap();
        } else {
            self.stopped.store(true, Ordering::SeqCst);
        }
    }

    fn kept(&self, kept: io::Result<Kept>) {
        let kept = kept.map_err(|error| error.to_string());
        self.kept.lock().unwrap().push(kept);
    }

    fn goes_on(&self) -> io::Result<()> {
        if self.stopped.load(Ordering::SeqCst) {
            return Err(io::Error::other("it stopped"));
        }
        Ok(())
    }
}

/// An imager handed `upkeep` and then an image, as `served` is told of both.
fn beside(upkeep: Box<dyn Upkeep>, served: &Serving) {
    let (jobs, handed) = mpsc::channel::<Job<Ready<Image>>>();
    let mut imager = Imager::Thread(Some(jobs), Busy::Idle);
    assert_eq!(imager.keep(upkeep).unwrap(), None, "its thread does it");
    assert!(imager.idle(), "an image may be taken meanwhile");
    let _later = imager
        .hand(Ready::new(Index::new(1), Image::new()))
        .unwrap();
    imager.close();
    assert_eq!(imager.keep(Box::new(Breaking)).unwrap(), None, "closed");
    imager::serve(&handed, served);
    assert_eq!(served.images.load(Ordering::SeqCst), 1);
}

#[test]
fn images_are_taken_while_upkeep_goes_on() {
    let (ends, ended) = mpsc::channel();
    let served = Serving::new(Some(ends));
    // It ends only once the image after it was taken.
    beside(Box::new(Lasting(ended)), &served);
    assert_eq!(served.came(), [Ok(Kept::Done)]);
}

#[test]
fn upkeep_ends_early_once_its_replica_stopped() {
    let (_never, ended) = mpsc::channel();
    let served = Serving::new(None);
    beside(Box::new(Lasting(ended)), &served);
    assert_eq!(served.came(), [Err("it stopped".to_owned())]);
}

#[test]
fn upkeep_that_panics_is_an_error_of_the_machine() {
    let served = Serving::new(None);
    beside(Box::new(Breaking), &served);
    let panicked = "the machine's upkeep panicked".to_owned();
    assert_eq!(served.came(), [Err(panicked)]);
}

#[test]
fn a_replica_has_all_done_that_is_due_until_some_is_moot() {
    let mut driver = bare_driver();
    let chores = driver.machine.chores.clone();
    chores.due([Kept::Done; 3].map(Chore::Comes).into());
    driver
        .flow
        .keep_up(&mut driver.machine, &driver.imager)
        .unwrap();
    assert_eq!(chores.left(), 0, "one after another");
    chores.due(
        [Kept::Done, Kept::Moot, Kept::Done]
            .map(Chore::Comes)
            .into(),
    );
    driver
        .flow
        .keep_up(&mut driver.machine, &driver.imager)
        .unwrap();
    assert_eq!(chores.left(), 1, "the machine took another state");
}

/// Three replicas, the one that leads, and what its machine has to do: `chore`,
/// which its imager is handed with the next image.
fn busy(chore: Chore) -> (Cluster, Handle, Record) {
    let cluster = Cluster::new();
    let _at = cluster.commit(b"one");
    let leader = cluster.leader();
    let handle = cluster.handle(leader).unwrap();
    let machine = cluster.machines[&leader].clone();
    machine.chores.strained(Strain::MOST);
    machine.chores.due(vec![chore]);
    handle.compact();
    (cluster, handle, machine)
}

/// Whether `came` holds within a while, asked while `machine` applies nothing.
fn comes(machine: &Record, came: impl Fn() -> bool) -> bool {
    let now_and_then = HEARSAY.checked_div(10).unwrap_or_default();
    (0..ATTEMPTS).any(|_| {
        came() || {
            let _applied = machine.applied_within(now_and_then, |_| came());
            came()
        }
    })
}

#[test]
fn a_leader_sees_what_its_upkeep_did_without_another_image() {
    let (tells, told) = mpsc::channel();
    let (_cluster, handle, machine) = busy(Chore::Lasts(Lasting(told)));
    assert!(
        comes(&machine, || handle.allowed().is_some()),
        "its disk is behind"
    );
    machine.chores.strained(Strain::NONE);
    tells.send(()).unwrap();
    assert!(
        comes(&machine, || handle.allowed().is_none()),
        "it is no more"
    );
}

#[test]
fn upkeep_that_fails_stops_its_replica() {
    let (_cluster, handle, machine) = busy(Chore::Fails);
    assert!(comes(&machine, || !handle.runs()), "it cannot go on");
}

#[test]
fn a_replica_stops_without_a_failure_while_its_upkeep_goes_on() {
    let (_never, told) = mpsc::channel();
    let (mut cluster, handle, machine) = busy(Chore::Lasts(Lasting(told)));
    assert!(
        comes(&machine, || machine.chores.left() == 0),
        "it is under way"
    );
    drop(handle);
    let leader = cluster.leader();
    cluster.stop(leader);
}

/// A shard of three that n1 leads, and a write in it.
fn led() -> Paced {
    let mut paced = Paced::new(3);
    let founding = paced.handle(1).found((1..=3).map(node).collect());
    assert!(paced.until(&founding, 200).is_some(), "founded");
    write(&mut paced);
    paced
}

fn write(paced: &mut Paced) {
    let proposed = paced.handle(1).propose(b"a".to_vec());
    assert!(
        matches!(paced.until(&proposed, 200), Some(Outcome::Applied(..))),
        "it commits"
    );
}

/// The machine of `id` is behind by `strain`, as its replica sees after its
/// next image, and the leader hears.
fn strain(paced: &mut Paced, id: u64, strain: Strain) {
    paced.machine(id).chores.strained(strain);
    write(paced);
    for _ in 0..10 {
        paced.turn();
    }
    paced.handle(id).compact();
    for _ in 0..10 {
        paced.turn();
    }
}

/// What n1 allows.
fn allowed(paced: &Paced) -> Option<u64> {
    paced.handle(1).allowed().map(std::num::NonZeroU64::get)
}

//= docs/cluster.md#when-disks-are-slower-than-writes
//# once the disks of most of its replicas are behind with that, its leader takes writes more slowly.
#[test]
fn a_leader_slows_down_while_a_quorum_is_behind() {
    let mut paced = led();
    assert_eq!(allowed(&paced), None, "every disk keeps up");
    strain(&mut paced, 2, Strain::MOST);
    assert_eq!(allowed(&paced), None, "a quorum keeps up");
    strain(&mut paced, 3, Strain::new(400));
    let some = allowed(&paced).unwrap();
    strain(&mut paced, 3, Strain::new(800));
    let less = allowed(&paced).unwrap();
    assert_eq!(some, less * 4, "half as much for each fifth");
    assert_eq!(paced.handle(2).allowed(), None, "no one asks a follower");
    strain(&mut paced, 3, Strain::NONE);
    assert_eq!(allowed(&paced), None, "it caught up");
}

#[test]
fn a_leader_slows_down_while_it_is_behind_itself() {
    let mut paced = led();
    strain(&mut paced, 1, Strain::new(200));
    assert!(allowed(&paced).is_some(), "it holds what it takes");
    strain(&mut paced, 1, Strain::NONE);
    assert_eq!(allowed(&paced), None);
}

#[test]
fn what_a_follower_told_counts_for_a_while() {
    let mut paced = led();
    strain(&mut paced, 2, Strain::MOST);
    strain(&mut paced, 3, Strain::MOST);
    assert!(allowed(&paced).is_some());
    // n3 is gone: no quorum but that of n1 and n2 is left.
    paced.cut_off(3);
    for _ in 0..500 {
        paced.turn();
    }
    assert!(allowed(&paced).is_some(), "n2 is behind still");
    strain(&mut paced, 2, Strain::NONE);
    assert_eq!(allowed(&paced), None, "whatever n3 told");
}
