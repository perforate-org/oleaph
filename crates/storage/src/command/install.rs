//! Installing apps on a shard: the Wasm components its calls may name by
//! an app's name rather than by digest, and who may write its keys.
//!
//! An app is a name the shard maps to the digest of a component it keeps.
//! Installing a new version under the name is one command in the log, so
//! every replica runs the calls before it with the old version and those
//! after with the new one. Each app keeps the keys of its area
//! ([`AppName::area`]): while it is installed, only its own calls write
//! them. A shard whose keys only apps may write refuses every other
//! write, and still serves every read.

use std::fmt;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_data::Format;

use crate::command::app::AppName;
use crate::command::body::Digest;
use crate::error::{Error, Result};
use crate::span::Prefix;

mod bucket;
mod config;
mod daemons;
mod destinations;
mod editions;
mod grants;
mod limits;
mod lineup;
mod parts;
mod settings;
mod sign_ins;
mod steer;

pub use bucket::{BadBucketName, BucketName};
pub use config::{BadConfig, Config};
pub use daemons::{BadDaemonName, BadDaemons, DaemonName, Daemons};
pub use destinations::{BadDestination, Destination, Destinations};
pub use editions::{BadEdition, BadShown, Candidate, Debut, Edition, Editions, Role, Shown, Start};
pub use grants::{BadGrant, Grant, Grants};
pub(crate) use limits::Readings;
pub use limits::{
    BadCurb, BadLimits, BadPauses, BadReads, Curb, Limits, Pause, Pauses, Pausing, Reads,
};
pub use lineup::{Lineup, Listed, Revision};
pub use parts::{
    Backed, BadPart, BadSizes, Exceeds, Lacked, Manifest, Measure, Packed, Sizes, Unmade, Unpacked,
};
pub(crate) use settings::Settings;
pub use settings::{
    Allowance, BadBodies, BadHeap, BadRecording, BadSearchable, Bodies, Heap, Recording, Searchable,
};
pub use sign_ins::{BadSignIns, Given, SignInApp, SignIns, Whereabouts};
pub use steer::Steer;

/// Who may write a shard's keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Writers {
    /// Any command that writes: the default.
    #[default]
    Anyone,
    /// Only the calls of the apps installed on the shard: a write of any
    /// other command is refused with [`Abort::Guarded`]. Reads are not.
    ///
    /// [`Abort::Guarded`]: crate::Abort::Guarded
    Apps,
}

/// Text that names no [`Writers`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error("the writers are `anyone` or `apps`")]
pub struct BadWriters;

impl FromStr for Writers {
    type Err = BadWriters;

    fn from_str(name: &str) -> Result<Self, BadWriters> {
        match name {
            "anyone" => Ok(Self::Anyone),
            "apps" => Ok(Self::Apps),
            _ => Err(BadWriters),
        }
    }
}

/// `anyone` or `apps`.
impl fmt::Display for Writers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Anyone => "anyone",
            Self::Apps => "apps",
        })
    }
}

/// The tag of [`Writers::Anyone`].
const ANYONE: u8 = 0;
/// The tag of [`Writers::Apps`].
const APPS: u8 = 1;

impl Writers {
    /// Appends its tag.
    fn encode(self, out: &mut Vec<u8>) {
        out.push(match self {
            Self::Anyone => ANYONE,
            Self::Apps => APPS,
        });
    }

    /// Reads what [`Writers::encode`] wrote off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            ANYONE => Ok(Self::Anyone),
            APPS => Ok(Self::Apps),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// How many instructions a call of a script or an app that may write may
/// run on a shard: one that only reads has its own, [`ReadFuel`].
///
/// A unit is about one Wasm instruction, and a Lua instruction burns
/// several, for as long as it takes. A call that runs out fails, and
/// writes nothing. Every replica runs a call with the same fuel, its
/// shard's, so all come to the same end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Fuel(u64);

impl Fuel {
    /// A billion, a shard's fuel until its space says another: some
    /// quarter of a second of a processor. An Express app burned 370
    /// million to read 1 MiB of JSON, and 680 to read 2 MiB.
    pub const DEFAULT: Self = Self(1_000_000_000);

    /// The most an operator may let a call burn, ten billion: some seconds,
    /// for which the other writes of its shard wait.
    pub const MOST: Self = Self(10_000_000_000);

    /// `instructions` instructions.
    #[must_use]
    pub const fn new(instructions: u64) -> Self {
        Self(instructions)
    }

    /// How many instructions.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// Appends it, 8 bytes little-endian.
    fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.0.to_le_bytes());
    }

    /// Reads what [`Fuel::encode`] wrote off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self(reader.read()?))
    }
}

impl Default for Fuel {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Text that is not a [`Fuel`]: a whole number of instructions, up to
/// [`Fuel::MOST`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error("fuel is a whole number of instructions, at most {}", Fuel::MOST)]
pub struct BadFuel;

impl FromStr for Fuel {
    type Err = BadFuel;

    fn from_str(text: &str) -> Result<Self, BadFuel> {
        text.parse()
            .map(Self)
            .ok()
            .filter(|fuel| *fuel <= Self::MOST)
            .ok_or(BadFuel)
    }
}

/// The number of instructions.
impl fmt::Display for Fuel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// How many instructions a call that only reads may run, where the replicas
/// asked answer it and no log orders it.
///
/// No write of the shard waits for it, and only those asked run it, so it
/// may be more than the [`Fuel`] of a call that every replica runs as it
/// applies it. A call that only reads and yet goes through the log runs
/// within that.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ReadFuel(Fuel);

impl ReadFuel {
    /// Five billion, until a shard's space says another: a second and a
    /// quarter of a processor, as the queries of an ICP canister may take.
    pub const DEFAULT: Self = Self(Fuel::new(5_000_000_000));

    /// The most a space may say, [`Fuel::MOST`].
    pub const MOST: Self = Self(Fuel::MOST);

    /// `fuel`, if a call that only reads may be let burn as much.
    ///
    /// # Errors
    ///
    /// When it is more than [`ReadFuel::MOST`].
    pub fn new(fuel: Fuel) -> Result<Self, BadFuel> {
        if fuel <= Fuel::MOST {
            Ok(Self(fuel))
        } else {
            Err(BadFuel)
        }
    }

    /// The fuel.
    #[must_use]
    pub const fn fuel(self) -> Fuel {
        self.0
    }

    /// Appends it, as [`Fuel::encode`] does.
    fn encode(self, out: &mut Vec<u8>) {
        self.0.encode(out);
    }

    /// Reads what [`ReadFuel::encode`] wrote off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Self::new(Fuel::decode(reader)?).map_err(|_| DecodeError::Invalid)
    }
}

impl Default for ReadFuel {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl FromStr for ReadFuel {
    type Err = BadFuel;

    fn from_str(text: &str) -> Result<Self, BadFuel> {
        text.parse().map(Self)
    }
}

/// The number of instructions.
impl fmt::Display for ReadFuel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A change to the apps a shard has installed, to who may write it, or
/// to what a call may use.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Install {
    /// The app is the Wasm component `body` from now on, in place of the
    /// version it was, if it was one.
    App {
        /// Its name.
        app: AppName,
        /// The component's body.
        body: Vec<u8>,
    },
    /// The app is no more: calls of it are refused from now on, and it is
    /// granted nothing.
    Removal(AppName),
    /// What the app keeps its own goes, a batch of keys for each command that
    /// says so, and with the last batch the app, as [`Install::Removal`] says:
    /// for as long as it is installed, some may be left.
    Erasure(AppName),
    /// Who may write the shard's keys from now on.
    Writers(Writers),
    /// How many instructions each call that may write may run from now on.
    Fuel(Fuel),
    /// How many instructions each call that only reads may run from now on.
    ReadFuel(ReadFuel),
    /// How much memory each call of an app may hold from now on.
    Heap(Heap),
    /// How large the bodies of the requests and responses of each app may be
    /// from now on.
    Bodies(Bodies),
    /// Where the shard's apps may call out to from now on.
    Destinations(Destinations),
    /// The daemons of other spaces that may call the shard's apps from now on.
    Daemons(Daemons),
    /// The apps whose sign-ins the shard's apps take from now on: whom they say
    /// that a key speaks for is who calls. A crash fault tolerant shard takes no
    /// notice.
    SignIns(SignIns),
    /// Whether the shard's replicas index its values for search from now
    /// on.
    Searchable(Searchable),
    /// Whether the shard's replicas keep what each write changed from now on.
    Recording(Recording),
    /// The keys outside its area the app may reach from now on, in place
    /// of those it was granted before.
    Grants {
        /// The app.
        app: AppName,
        /// What it may reach.
        grants: Grants,
    },
    /// What the setup of the app is told from now on.
    Config {
        /// The app.
        app: AppName,
        /// What it is told.
        config: Config,
    },
    /// What curbs the app from now on, for what it spent beyond what its
    /// space lets it.
    Curb {
        /// The app.
        app: AppName,
        /// What curbs it.
        curb: Curb,
    },
    /// What the app's space lets it spend from now on. The meta shard
    /// records it, and judges by it what the app spent: a shard takes no
    /// notice.
    Limits {
        /// The app.
        app: AppName,
        /// What it may spend.
        limits: Limits,
    },
    /// What nobody may ask the app for a while, from now on.
    Pause {
        /// The app.
        app: AppName,
        /// What changes of that.
        pausing: Pausing,
    },
    /// How many nodes answer the calls of the app that only read from now on.
    /// A Byzantine fault tolerant shard keeps it for the nodes that ask: how
    /// it applies calls does not change.
    Reads {
        /// The app.
        app: AppName,
        /// How many answer.
        reads: Reads,
    },
    /// How large the space lets the body of an app be from now on.
    /// The meta shard records it, and admits by it each app's version it
    /// is asked to install: a shard takes no notice.
    Sizes(Sizes),
    /// A part of the body of an app to come, which a Byzantine fault
    /// tolerant shard holds until an [`Install::Assembly`] names it:
    /// [`Packed::PART`] bytes at most, once unpacked. Any other shard
    /// takes a body whole, and no notice of this.
    Part(Packed),
    /// The app has, from now on, the version that a manifest says the parts
    /// of: what a Byzantine fault tolerant shard that holds them, from this
    /// controller or of another app, reads as [`Install::App`] or
    /// [`Install::Trial`]. Any
    /// other shard takes no notice.
    Assembly {
        /// Its name.
        app: AppName,
        /// Whether the app runs it.
        debut: Debut,
        /// What its body is made of.
        manifest: Manifest,
    },
    /// Each member of a Byzantine fault tolerant shard is to make ready
    /// the body this says the parts of, which it holds and goes on holding
    /// for as long as a part just sent: an [`Install::Assembly`] of them
    /// then switches to a body that runs at once. It changes no app. Any
    /// other shard takes no notice.
    Preparation(Manifest),
    /// The jobs or the machine that a line of text tells of may put versions
    /// of the app from now on, without a controller's key: on a Byzantine
    /// fault tolerant shard, which reads the line. A crash fault tolerant
    /// space keeps its publishers on the meta shard, and its shards take no
    /// notice.
    Enrolment {
        /// The app.
        app: AppName,
        /// The number the publisher goes by.
        publisher: [u8; 16],
        /// The bucket that the files of its versions go to, if they may have
        /// any: the shard only keeps the name.
        bucket: Option<BucketName>,
        /// Who that is.
        line: Box<str>,
    },
    /// The publisher of this number may put none any more: as
    /// [`Install::Enrolment`].
    Dismissal([u8; 16]),
    /// The app is, from now on, the version of this digest, which it keeps,
    /// if its live one has changed this many times and no more: what a
    /// Byzantine fault tolerant shard, which counts them, reads as
    /// [`Install::Switch`]. Any other shard takes no notice.
    Approval {
        /// Its name.
        app: AppName,
        /// The digest of its body.
        digest: Digest,
        /// How often its live version has changed.
        turn: u64,
    },
    /// The apps are, from now on, these, with these versions, whose bodies
    /// every replica's process finds for itself where it fetches those it
    /// lacks ([`fetch_modules_with`](crate::fetch_modules_with)): the log
    /// carries none. A shard at that [`Revision`] or a later one takes no
    /// notice. It is for a crash fault tolerant shard, proposed once the
    /// meta shard records the bodies; a Byzantine fault tolerant one, whose
    /// members trust no such record, takes it from no one.
    Versions(Lineup),
    /// The app is, from now on, of these versions, and is set up first if they
    /// say that it [starts](Start::Starting) and the shard holds its first
    /// key. It is for the shards that take [`Install::Versions`], which run no
    /// setup, and like it carries no body. A shard at a later [`Revision`]
    /// refuses it, as the body may be gone, and one at an earlier revision
    /// stays there, as it may run other versions that were replaced since. A
    /// Byzantine fault tolerant shard, which keeps the bodies, takes it from
    /// its own rules alone, for a version on its way to everybody.
    Setup {
        /// The revision of the records that say so.
        revision: Revision,
        /// Its name.
        app: AppName,
        /// Its versions.
        editions: Editions,
    },
    /// The app, which is installed, keeps this Wasm component beside the
    /// one it is, to be tried: a shard that has no such app takes no notice.
    Trial {
        /// Its name.
        app: AppName,
        /// The component.
        body: Vec<u8>,
    },
    /// The app is the Wasm component `body` from now on, as [`Install::App`]
    /// says, also when that cannot write this format, which the app wrote until
    /// now: there is no way back to a version of before then.
    Leaving {
        /// Its name.
        app: AppName,
        /// The component.
        body: Vec<u8>,
        /// The format.
        format: Format,
    },
    /// The app is, from now on, the version of this digest, which it keeps
    /// ([`Editions::switch`]): a shard that keeps no such version of it takes
    /// no notice.
    Switch {
        /// Its name.
        app: AppName,
        /// The digest of its body.
        digest: Digest,
    },
    /// Some values of the app that are not in the format it writes now are
    /// written in that one, as the app's own code does it, a few for each
    /// command that says so: a shard with none left takes no notice.
    Rewriting(AppName),
    /// The app, which is installed, writes from now on the newest format that
    /// both the version it runs and the one of this digest, which it keeps,
    /// can write. It is for a Byzantine fault tolerant shard, whose controller
    /// says it once every shard of the space runs the version, as the meta
    /// shard's records do elsewhere ([`Install::Versions`]).
    Format {
        /// Its name.
        app: AppName,
        /// The digest of a version: the one that runs, or one to go back to.
        with: Digest,
    },
    /// What becomes of a version of the app that some people get before
    /// everybody does, in a Byzantine fault tolerant shard. Any other goes by
    /// the meta shard's record, and takes no notice.
    Steer {
        /// Its name.
        app: AppName,
        /// What becomes of the version.
        steer: Steer,
    },
    /// This change, to the apps of an area of the shard instead of its own.
    Within {
        /// What the area's keys start with.
        area: Prefix,
        /// The change, which is of no area itself.
        install: Box<Self>,
    },
}

/// The tag of [`Install::App`].
const APP: u8 = 0;
/// The tag of [`Install::Removal`].
const REMOVAL: u8 = 1;
/// The tag of [`Install::Writers`].
const WRITERS: u8 = 2;
/// The tag of [`Install::Fuel`].
const FUEL: u8 = 3;
/// The tag of [`Install::Destinations`].
const DESTINATIONS: u8 = 4;
/// The tag of [`Install::Searchable`].
const SEARCHABLE: u8 = 5;
/// The tag of [`Install::Grants`].
const GRANTS: u8 = 6;
/// The tag of [`Install::Curb`].
const CURB: u8 = 7;
/// The tag of [`Install::Limits`].
const LIMITS: u8 = 8;
/// The tag of [`Install::Sizes`].
const SIZES: u8 = 9;
/// The tag of [`Install::Part`].
const PART: u8 = 10;
/// The tag of [`Install::Assembly`].
const ASSEMBLY: u8 = 11;
/// The tag of [`Install::Preparation`].
const PREPARATION: u8 = 12;
/// The tag of [`Install::Heap`].
const HEAP: u8 = 13;
/// The tag of [`Install::Bodies`].
const BODIES: u8 = 14;
/// The tag of [`Install::Versions`].
const VERSIONS: u8 = 15;
/// The tag of [`Install::ReadFuel`].
const READ_FUEL: u8 = 16;
/// The tag of [`Install::Trial`].
const TRIAL: u8 = 17;
/// The tag of [`Install::Switch`].
const SWITCH: u8 = 18;
/// The tag of [`Install::Erasure`].
const ERASURE: u8 = 19;
/// The tag of [`Install::Config`].
const CONFIG: u8 = 20;
/// The tag of [`Install::Setup`].
const SETUP: u8 = 21;
/// The tag of [`Install::Rewriting`].
const REWRITING: u8 = 22;
/// The tag of [`Install::Format`].
const FORMAT: u8 = 23;
/// The tag of [`Install::Enrolment`].
const ENROLMENT: u8 = 24;
/// The tag of [`Install::Dismissal`].
const DISMISSAL: u8 = 25;
/// The tag of [`Install::Approval`].
const APPROVAL: u8 = 26;
/// The tag of [`Install::Steer`].
const STEER: u8 = 27;
/// The tag of [`Install::Leaving`].
const LEAVING: u8 = 28;
/// The tag of [`Install::Within`].
const WITHIN: u8 = 29;
/// The tag of [`Install::Daemons`].
const DAEMONS: u8 = 30;
/// The tag of [`Install::Reads`].
const READS: u8 = 31;
/// The tag of [`Install::Pause`].
const PAUSE: u8 = 32;
/// The tag of [`Install::Recording`].
const RECORDING: u8 = 33;
/// The tag of [`Install::SignIns`].
const SIGN_INS: u8 = 34;

/// Appends `tag | app`, which what is about one app begins with.
fn put_app(out: &mut Vec<u8>, tag: u8, app: &AppName) -> Result<()> {
    out.push(tag);
    app.encode(out)
}

/// Appends `tag | name | body` for a version of `app` with its `body`.
fn put_body(out: &mut Vec<u8>, tag: u8, (app, body): (&AppName, &[u8])) -> Result<()> {
    put_app(out, tag, app)?;
    put_bytes(out, body).map_err(Error::too_large)
}

/// Appends `tag | name | body | format u32` for a version of `app` with its
/// `body`, which leaves `format` for good.
fn put_leaving(out: &mut Vec<u8>, version: (&AppName, &[u8]), format: Format) -> Result<()> {
    put_body(out, LEAVING, version)?;
    out.extend_from_slice(&format.get().to_le_bytes());
    Ok(())
}

/// Appends `tag | revision u64 | name | versions` for an app to set up.
fn put_setup(
    out: &mut Vec<u8>,
    revision: Revision,
    (app, editions): (&AppName, &Editions),
) -> Result<()> {
    out.push(SETUP);
    revision.encode(out);
    app.encode(out)?;
    editions.encode(out);
    Ok(())
}

/// Appends `tag | name | publisher | bucket | line` for a publisher of `app`,
/// the last two length prefixed: no bucket is one without a name.
fn put_enrolment(
    out: &mut Vec<u8>,
    (app, publisher): (&AppName, &[u8; 16]),
    bucket: Option<&BucketName>,
    line: &str,
) -> Result<()> {
    put_app(out, ENROLMENT, app)?;
    out.extend_from_slice(publisher);
    let bucket = bucket.map_or(&[][..], BucketName::as_bytes);
    let mut texts = [bucket, line.as_bytes()].into_iter();
    let put = texts.try_for_each(|text| put_bytes(out, text));
    put.map_err(Error::too_large)
}

/// Appends `tag | setting` for what holds for every app of the space.
fn put_setting(out: &mut Vec<u8>, tag: u8, setting: impl FnOnce(&mut Vec<u8>)) {
    out.push(tag);
    setting(out);
}

/// Appends `tag | name | digest` for what one version is to `app`.
fn put_version(out: &mut Vec<u8>, tag: u8, (app, digest): (&AppName, &Digest)) -> Result<()> {
    put_app(out, tag, app)?;
    digest.encode(out);
    Ok(())
}

/// Appends `tag | prefix | change` for a change in `area`.
fn put_within(out: &mut Vec<u8>, (area, change): (&Prefix, &Install)) -> Result<()> {
    out.push(WITHIN);
    Prefix::put(Some(area), out).map_err(Error::too_large)?;
    change.encode(out)
}

/// Appends `tag | name | digest | turn u64` for a version of `app` to switch to
/// after so many changes.
fn put_approval(out: &mut Vec<u8>, version: (&AppName, &Digest), turn: u64) -> Result<()> {
    put_version(out, APPROVAL, version)?;
    out.extend_from_slice(&turn.to_le_bytes());
    Ok(())
}

/// Appends `tag | name | reads` for how many nodes answer the reads of `app`.
fn put_reads(out: &mut Vec<u8>, app: &AppName, reads: Reads) -> Result<()> {
    put_app(out, READS, app)?;
    reads.encode(out);
    Ok(())
}

/// Appends `tag | name | steer` for what becomes of the version of `app` on
/// its way.
fn put_steer(out: &mut Vec<u8>, app: &AppName, steer: &Steer) -> Result<()> {
    put_app(out, STEER, app)?;
    steer.encode(out);
    Ok(())
}

/// Reads a length-prefixed text off the front of `reader`.
fn text<'r>(reader: &mut Reader<'r>) -> Result<&'r str, DecodeError> {
    std::str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)
}

impl Install {
    /// That `app` has the version of `body` from now on, as `debut` says.
    #[must_use]
    pub fn of((app, body): (AppName, Vec<u8>), debut: Debut) -> Self {
        match debut {
            Debut::Live => Self::App { app, body },
            Debut::Trial => Self::Trial { app, body },
            Debut::Leaving(format) => Self::Leaving { app, body, format },
        }
    }

    /// The app that this gives a version, the body of that, and how it comes.
    #[must_use]
    pub fn version(&self) -> Option<(&AppName, &[u8], Debut)> {
        match self {
            Self::App { app, body } => Some((app, body, Debut::Live)),
            Self::Trial { app, body } => Some((app, body, Debut::Trial)),
            Self::Leaving { app, body, format } => Some((app, body, Debut::Leaving(*format))),
            Self::Removal(_)
            | Self::Erasure(_)
            | Self::Writers(_)
            | Self::Fuel(_)
            | Self::ReadFuel(_)
            | Self::Heap(_)
            | Self::Bodies(_)
            | Self::Destinations(_)
            | Self::Searchable(_)
            | Self::Recording(_)
            | Self::Daemons(_)
            | Self::SignIns(_)
            | Self::Grants { .. }
            | Self::Config { .. }
            | Self::Curb { .. }
            | Self::Limits { .. }
            | Self::Pause { .. }
            | Self::Sizes(_)
            | Self::Part(_)
            | Self::Assembly { .. }
            | Self::Preparation(_)
            | Self::Versions(_)
            | Self::Setup { .. }
            | Self::Switch { .. }
            | Self::Rewriting(_)
            | Self::Format { .. }
            | Self::Enrolment { .. }
            | Self::Dismissal(_)
            | Self::Approval { .. }
            | Self::Steer { .. }
            | Self::Within { .. }
            | Self::Reads { .. } => None,
        }
    }

    /// Appends `0 | name | body` for an app, `1 | name` for a removal,
    /// `2 | writers` for who may write, `3 | fuel u64` for how much a call
    /// may run, `4 | destinations` for where apps may call out to, or
    /// `5 | searchable` for whether replicas index values, or
    /// `6 | name | grants` for what an app may reach outside its area,
    /// `7 | name | curb` for what curbs it, `8 | name | stored u64 |
    /// burned u64` for what it may spend, `9 | sizes` for how large
    /// a body may be, `10 | part` for a part of a body, packed,
    /// `11 | name | debut u8 | manifest` for a body put together,
    /// `12 | manifest` for one to make ready, `13 | MiB u16`
    /// for how much memory a call may hold, `14 | bodies` for how large the
    /// bodies of requests and responses may be, `15 | lineup` for
    /// every app of the space, whose bodies the log does not carry, `16 | fuel u64` for how
    /// much a call that only reads may run, `17 | name | body` for a version
    /// to try, `18 | name | digest` for one to switch to, `19 | name` for one
    /// that goes with all its keys, `20 | name | config` for what a setup
    /// is told, `21 | revision u64 | name | versions` for an app to set up,
    /// `22 | name` for one whose values are to be in the format it writes
    /// now, `23 | name | digest` for one that writes what that version
    /// knows, `24 | name | number | line` for a publisher, `25 | number` for
    /// one that is none any more, `26 | name | digest | turn u64` for a
    /// version to switch to after so many changes, `27 | name | steer` for one
    /// on its way to everybody, `28 | name | body | format u32` for a version
    /// that leaves that format for good, `29 | prefix | change` for a change in
    /// an area, `30 | daemons` for which daemons may call apps, or
    /// `31 | name | reads` for how many nodes answer the reads of one, or
    /// `32 | name | pausing` for what nobody may ask an app, or
    /// `34 | sign-ins` for which apps sign people in, the name,
    /// the body, the config, the line and the prefix length prefixed.
    ///
    /// # Errors
    ///
    /// [`Error::BatchTooLarge`] when the body is too long to prefix.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        match self {
            Self::App { app, body } => put_body(out, APP, (app, body))?,
            Self::Removal(app) => put_app(out, REMOVAL, app)?,
            Self::Erasure(app) => put_app(out, ERASURE, app)?,
            Self::Writers(writers) => put_setting(out, WRITERS, |out| writers.encode(out)),
            Self::Fuel(fuel) => put_setting(out, FUEL, |out| fuel.encode(out)),
            Self::ReadFuel(fuel) => put_setting(out, READ_FUEL, |out| fuel.encode(out)),
            Self::Heap(heap) => put_setting(out, HEAP, |out| heap.encode(out)),
            Self::Bodies(bodies) => put_setting(out, BODIES, |out| bodies.encode(out)),
            Self::Destinations(destinations) => {
                out.push(DESTINATIONS);
                destinations.encode(out)?;
            }
            Self::Daemons(daemons) => {
                out.push(DAEMONS);
                daemons.encode(out)?;
            }
            Self::SignIns(apps) => {
                out.push(SIGN_INS);
                apps.encode(out)?;
            }
            Self::Searchable(searchable) => {
                put_setting(out, SEARCHABLE, |out| searchable.encode(out));
            }
            Self::Recording(recording) => put_setting(out, RECORDING, |out| recording.encode(out)),
            Self::Grants { app, grants } => {
                put_app(out, GRANTS, app)?;
                grants.encode(out)?;
            }
            Self::Config { app, config } => {
                put_app(out, CONFIG, app)?;
                config.encode(out)?;
            }
            Self::Curb { app, curb } => {
                put_app(out, CURB, app)?;
                curb.encode(out);
            }
            Self::Limits { app, limits } => {
                put_app(out, LIMITS, app)?;
                limits.encode(out);
            }
            Self::Pause { app, pausing } => {
                put_app(out, PAUSE, app)?;
                pausing.encode(out)?;
            }
            Self::Reads { app, reads } => put_reads(out, app, *reads)?,
            Self::Sizes(sizes) => put_setting(out, SIZES, |out| sizes.encode(out)),
            Self::Part(part) => {
                out.push(PART);
                put_bytes(out, part.bytes()).map_err(Error::too_large)?;
            }
            Self::Assembly {
                app,
                debut,
                manifest,
            } => {
                put_app(out, ASSEMBLY, app)?;
                debut.encode(out);
                manifest.encode(out)?;
            }
            Self::Preparation(manifest) => {
                out.push(PREPARATION);
                manifest.encode(out)?;
            }
            Self::Versions(lineup) => {
                out.push(VERSIONS);
                lineup.encode(out)?;
            }
            Self::Setup {
                revision,
                app,
                editions,
            } => put_setup(out, *revision, (app, editions))?,
            Self::Trial { app, body } => put_body(out, TRIAL, (app, body))?,
            Self::Leaving { app, body, format } => put_leaving(out, (app, body), *format)?,
            Self::Switch { app, digest } => put_version(out, SWITCH, (app, digest))?,
            Self::Enrolment {
                app,
                publisher,
                bucket,
                line,
            } => put_enrolment(out, (app, publisher), bucket.as_ref(), line)?,
            Self::Dismissal(publisher) => out.extend([&[DISMISSAL], &publisher[..]].concat()),
            Self::Steer { app, steer } => put_steer(out, app, steer)?,
            Self::Rewriting(app) => put_app(out, REWRITING, app)?,
            Self::Format { app, with } => put_version(out, FORMAT, (app, with))?,
            Self::Approval { app, digest, turn } => put_approval(out, (app, digest), *turn)?,
            Self::Within { area, install } => put_within(out, (area, install))?,
        }
        Ok(())
    }

    /// Reads what [`Install::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            WITHIN => {
                let area = Prefix::read(reader)?.ok_or(DecodeError::Invalid)?;
                let install = Box::new(Self::plain(reader.read()?, reader)?);
                Ok(Self::Within { area, install })
            }
            tag => Self::plain(tag, reader),
        }
    }

    /// Reads what follows `tag` of a change of no area.
    fn plain(tag: u8, reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match tag {
            APP => Ok(Self::App {
                app: AppName::decode(reader)?,
                body: reader.bytes()?.to_vec(),
            }),
            REMOVAL => Ok(Self::Removal(AppName::decode(reader)?)),
            ERASURE => Ok(Self::Erasure(AppName::decode(reader)?)),
            WRITERS => Ok(Self::Writers(Writers::decode(reader)?)),
            FUEL => Ok(Self::Fuel(Fuel::decode(reader)?)),
            READ_FUEL => Ok(Self::ReadFuel(ReadFuel::decode(reader)?)),
            HEAP => Ok(Self::Heap(Heap::decode(reader)?)),
            BODIES => Ok(Self::Bodies(Bodies::decode(reader)?)),
            DESTINATIONS => Ok(Self::Destinations(Destinations::decode(reader)?)),
            DAEMONS => Ok(Self::Daemons(Daemons::decode(reader)?)),
            SIGN_INS => Ok(Self::SignIns(SignIns::decode(reader)?)),
            SEARCHABLE => Ok(Self::Searchable(Searchable::decode(reader)?)),
            RECORDING => Ok(Self::Recording(Recording::decode(reader)?)),
            GRANTS => Ok(Self::Grants {
                app: AppName::decode(reader)?,
                grants: Grants::decode(reader)?,
            }),
            CONFIG => Ok(Self::Config {
                app: AppName::decode(reader)?,
                config: Config::decode(reader)?,
            }),
            CURB => Ok(Self::Curb {
                app: AppName::decode(reader)?,
                curb: Curb::decode(reader)?,
            }),
            PAUSE => Ok(Self::Pause {
                app: AppName::decode(reader)?,
                pausing: Pausing::decode(reader)?,
            }),
            LIMITS => Ok(Self::Limits {
                app: AppName::decode(reader)?,
                limits: Limits::decode(reader)?,
            }),
            READS => Ok(Self::Reads {
                app: AppName::decode(reader)?,
                reads: Reads::decode(reader)?,
            }),
            SIZES => Ok(Self::Sizes(Sizes::decode(reader)?)),
            PART => Ok(Self::Part(Packed::kept(reader.bytes()?))),
            ASSEMBLY => Ok(Self::Assembly {
                app: AppName::decode(reader)?,
                debut: Debut::decode(reader)?,
                manifest: Manifest::decode(reader)?,
            }),
            PREPARATION => Ok(Self::Preparation(Manifest::decode(reader)?)),
            VERSIONS => Ok(Self::Versions(Lineup::decode(reader)?)),
            SETUP => Ok(Self::Setup {
                revision: Revision::decode(reader)?,
                app: AppName::decode(reader)?,
                editions: Editions::decode(reader)?,
            }),
            TRIAL => Ok(Self::Trial {
                app: AppName::decode(reader)?,
                body: reader.bytes()?.to_vec(),
            }),
            LEAVING => Ok(Self::Leaving {
                app: AppName::decode(reader)?,
                body: reader.bytes()?.to_vec(),
                format: Format::new(reader.read()?),
            }),
            SWITCH => Ok(Self::Switch {
                app: AppName::decode(reader)?,
                digest: Digest::decode(reader)?,
            }),
            STEER => Ok(Self::Steer {
                app: AppName::decode(reader)?,
                steer: Steer::decode(reader)?,
            }),
            REWRITING => Ok(Self::Rewriting(AppName::decode(reader)?)),
            FORMAT => Ok(Self::Format {
                app: AppName::decode(reader)?,
                with: Digest::decode(reader)?,
            }),
            ENROLMENT => Ok(Self::Enrolment {
                app: AppName::decode(reader)?,
                publisher: reader.read()?,
                bucket: match text(reader)? {
                    "" => None,
                    name => Some(name.parse().map_err(|_| DecodeError::Invalid)?),
                },
                line: text(reader)?.into(),
            }),
            DISMISSAL => Ok(Self::Dismissal(reader.read()?)),
            APPROVAL => Ok(Self::Approval {
                app: AppName::decode(reader)?,
                digest: Digest::decode(reader)?,
                turn: reader.read()?,
            }),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

#[cfg(test)]
mod tests;
