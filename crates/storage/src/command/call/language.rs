//! The languages that calls are written in, and what a node runs each with.

use std::sync::{Arc, OnceLock};

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_data::Formats;

use super::{Body, Call, Duty};
use crate::command::body::{Card, Digest};
use crate::command::install::{Exceeds, Measure, Sizes};
use crate::command::outcall::Response;
use crate::command::outcall::inbound::Incoming;
use crate::command::script::library::Library;
use crate::command::script::{Holding, Session, Unread};
use crate::error::{Error, Result};
use crate::outcome::Interpreted;

/// The language of a call's body: each has its own [`Interpret`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Language {
    /// Lua scripts and libraries, as Redis runs them.
    Lua,
    /// Wasm components, the procedures of applications.
    Wasm,
}

/// The session a script runs on.
pub type Calling<'session, 'held> = Session<'held, dyn Holding<Error = Unread> + Send + 'session>;

/// What a node runs scripts of another language with.
pub trait Interpret: Send + Sync {
    /// Runs `body`, the script `call` names, on `session`, at the moment
    /// the session runs at: what it replies, in the form its gateway
    /// reads. Every replica runs it on the same keys at the same moment,
    /// so it must come to the same: it reads no clock, file or random
    /// source but the session and the call.
    fn interpret(&self, body: Body<'_>, call: &Call, session: &mut Calling<'_, '_>) -> Interpreted;

    /// Reads `code` as a library, as `FUNCTION LOAD` does: its name and
    /// the functions it registers, or the error that refuses it.
    ///
    /// # Errors
    ///
    /// When `code` is no library: what it says, its code first.
    fn register(&self, code: &[u8]) -> Result<Library, String>;

    /// The cards of the procedures `body` holds, by which a question may
    /// be answered: none unless it names some.
    ///
    /// # Errors
    ///
    /// When `body` holds no procedures of the language, or they could not
    /// say: what went wrong.
    fn catalog(&self, _body: Body<'_>) -> Result<Vec<Card>, String> {
        Ok(Vec::new())
    }

    /// Runs the HTTP handler of `body`, which `call` names, with
    /// `incoming` on `session`, as [`Interpret::interpret`] runs a
    /// procedure: the response it gives, or why it gave none, which the
    /// call replies as it failed. A language with no handlers gives none.
    /// Nothing that it wrote or asked for applies unless it gave a
    /// response, and one that is no server error.
    ///
    /// # Errors
    ///
    /// When the handler gave no response: what went wrong.
    fn visit(
        &self,
        _body: Body<'_>,
        _call: &Call,
        _incoming: Incoming,
        _session: &mut Calling<'_, '_>,
    ) -> Result<Response, Vec<u8>> {
        Err(b"ERR the language has no HTTP handlers".to_vec())
    }

    /// The formats of the data of the app that `body` is, which it has said
    /// if any changed: only the first unless the language says.
    ///
    /// # Errors
    ///
    /// When it could not say, or what it said makes no sense: why.
    fn formats(&self, _body: Body<'_>) -> Result<Formats, String> {
        Ok(Formats::default())
    }

    /// Has `body` do its `duty`, which `call` tells more of, on `session`, as
    /// [`Interpret::interpret`] runs a procedure: `None` when it has nothing
    /// to do for it, as every body of a language with no apps.
    fn own(
        &self,
        _duty: Duty,
        _body: Body<'_>,
        _call: &Call,
        _session: &mut Calling<'_, '_>,
    ) -> Option<Interpreted> {
        None
    }

    /// Whether the modules `body` holds are within `sizes`, and it is of
    /// the language, read before an app of it is installed: so unless
    /// the language says.
    ///
    /// # Errors
    ///
    /// [`Unadmitted::Exceeds`] or [`Unadmitted::Unfit`]: why it may not
    /// be installed.
    fn admit(&self, _body: &[u8], _sizes: &Sizes) -> Result<(), Unadmitted> {
        Ok(())
    }

    /// Starts to make `body`, of `digest`, ready to run, apart from the
    /// caller, unless it is: how ready it is. A call of it waits on no
    /// more than what is left. Ready at once unless the language says.
    ///
    /// It must not change what any call of `body` comes to, only when.
    fn prepare(&self, _digest: Digest, _body: Arc<[u8]>) -> Readiness {
        Readiness::Ready
    }

    /// How ready the body of `digest` is, starting nothing, or `None` when
    /// it was never to be prepared here, as far as it knows. Ready unless
    /// the language says.
    fn readiness(&self, _digest: Digest) -> Option<Readiness> {
        Some(Readiness::Ready)
    }

    /// How `body` meets the web: by its procedures, unless it exports an
    /// HTTP handler. A language with no handlers meets it by procedures.
    fn face(&self, _body: Body<'_>) -> Face {
        Face::Procedures
    }
}

/// How an app meets the web, at `/<space>/<app>/`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Face {
    /// A request names one of its procedures: `/<space>/<app>/<procedure>`.
    Procedures,
    /// Its HTTP handler answers every request under the app's path.
    Handler,
}

/// The interpreter of each language of this process, once one is given.
static LUA: OnceLock<Arc<dyn Interpret>> = OnceLock::new();
static WASM_INTERPRETER: OnceLock<Arc<dyn Interpret>> = OnceLock::new();

/// Runs calls of `language` with `interpreter` from now on.
///
/// It runs them in every state of this process: one interpreter of each
/// language for the process, as every replica of a shard must run a
/// call alike. A process given none for a language aborts every call of
/// it ([`Abort::Uninterpreted`](crate::Abort::Uninterpreted)).
///
/// # Errors
///
/// `interpreter` back when the process has one of `language` already.
pub fn interpret_with(
    language: Language,
    interpreter: Arc<dyn Interpret>,
) -> Result<(), Arc<dyn Interpret>> {
    interpreters(language).set(interpreter)
}

/// Where the interpreter of `language` is kept.
const fn interpreters(language: Language) -> &'static OnceLock<Arc<dyn Interpret>> {
    match language {
        Language::Lua => &LUA,
        Language::Wasm => &WASM_INTERPRETER,
    }
}

/// Reads `code` as a Lua library with the process's interpreter: its
/// name and the functions it registers.
///
/// # Errors
///
/// When the process has no Lua interpreter, or `code` is no library.
pub fn register(code: &[u8]) -> Result<Library, Unregistered> {
    interpreter(Language::Lua)
        .ok_or(Unregistered::Uninterpreted)?
        .register(code)
        .map_err(Unregistered::Refused)
}

/// The cards of the procedures `body`, of `language`, holds, as the
/// process's interpreter of the language reads them.
///
/// # Errors
///
/// When the process has no interpreter of `language`, or it could not
/// read the cards.
pub fn catalog(language: Language, body: Body<'_>) -> Result<Vec<Card>, Uncatalogued> {
    interpreter(language)
        .ok_or(Uncatalogued::Uninterpreted)?
        .catalog(body)
        .map_err(Uncatalogued::Unread)
}

/// The formats of the data of the app that `body`, of `language`, is, as the
/// process's interpreter of the language reads them.
///
/// # Errors
///
/// When the process has no interpreter of `language`, or it could not read
/// them.
pub fn formats(language: Language, body: Body<'_>) -> Result<Formats, Uncatalogued> {
    interpreter(language)
        .ok_or(Uncatalogued::Uninterpreted)?
        .formats(body)
        .map_err(Uncatalogued::Unread)
}

/// How ready an app's body is to run in this process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Readiness {
    /// Its calls run at once.
    Ready,
    /// It is being made ready: a call of it now waits until it is.
    Preparing,
    /// It cannot run: every call of it fails.
    Unfit,
}

/// Has the process prepare `body`, of `digest`: how ready it is.
///
/// The process's interpreter of apps' components prepares it, as
/// [`Interpret::prepare`] says. A process with no such interpreter runs
/// no app, so has nothing to prepare.
#[must_use = "a body not ready may be left for later"]
pub fn prepare(digest: Digest, body: Arc<[u8]>) -> Readiness {
    interpreter(Language::Wasm).map_or(Readiness::Ready, |interpreter| {
        interpreter.prepare(digest, body)
    })
}

/// How ready the app's body of `digest` is to run in this process, or
/// `None` when it was not told to [`prepare`] it, as
/// [`Interpret::readiness`] says. A process that runs no app has nothing
/// to prepare.
#[must_use]
pub fn readiness(digest: Digest) -> Option<Readiness> {
    interpreter(Language::Wasm).map_or(Some(Readiness::Ready), |interpreter| {
        interpreter.readiness(digest)
    })
}

/// How `body`, of `language`, meets the web, as the process's
/// interpreter of the language reads it: by its procedures when the
/// process has no interpreter of `language`.
#[must_use]
pub fn face(language: Language, body: Body<'_>) -> Face {
    interpreter(language).map_or(Face::Procedures, |interpreter| interpreter.face(body))
}

/// Whether `body`, of `language`, may be installed as an app's in a
/// space whose sizes are `sizes`.
///
/// It may be no larger than they let a body be, and its modules must be
/// within them as the process's interpreter of the language reads them.
///
/// # Errors
///
/// As [`Unadmitted`] says.
pub fn admit(language: Language, body: &[u8], sizes: &Sizes) -> Result<(), Unadmitted> {
    let length = u64::try_from(body.len()).unwrap_or(u64::MAX);
    sizes.admit(Measure::Body(length))?;
    interpreter(language)
        .ok_or(Unadmitted::Uninterpreted)?
        .admit(body, sizes)
}

/// Why a body may not be installed as an app's.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unadmitted {
    /// It, or a module it holds, is larger than its space lets it be.
    #[error(transparent)]
    Exceeds(#[from] Exceeds),
    /// The process has no interpreter of its language.
    #[error("the process runs no procedures of the language")]
    Uninterpreted,
    /// It is not of its language, or breaks a rule of it, as this says.
    #[error("{0}")]
    Unfit(String),
}

/// The tag of [`Unadmitted::Exceeds`].
const EXCEEDS: u8 = 0;
/// The tag of [`Unadmitted::Uninterpreted`].
const UNINTERPRETED: u8 = 1;
/// The tag of [`Unadmitted::Unfit`].
const UNFIT: u8 = 2;

impl Unadmitted {
    /// Appends `0 | exceeds`, `1`, or `2 | says` with what it says length
    /// prefixed.
    ///
    /// # Errors
    ///
    /// When what it says is too long to prefix.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        match self {
            Self::Exceeds(exceeds) => {
                out.push(EXCEEDS);
                exceeds.encode(out);
            }
            Self::Uninterpreted => out.push(UNINTERPRETED),
            Self::Unfit(says) => {
                out.push(UNFIT);
                put_bytes(out, says.as_bytes()).map_err(Error::too_large)?;
            }
        }
        Ok(())
    }

    /// Reads what [`Unadmitted::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            EXCEEDS => Ok(Self::Exceeds(Exceeds::decode(reader)?)),
            UNINTERPRETED => Ok(Self::Uninterpreted),
            UNFIT => {
                let says =
                    std::str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
                Ok(Self::Unfit(says.to_owned()))
            }
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// Why the cards of a body, or the formats of its data, could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Uncatalogued {
    /// The process has no interpreter of its language.
    #[error("the process runs no procedures of the language")]
    Uninterpreted,
    /// The interpreter could not read them, and said this.
    #[error("{0}")]
    Unread(String),
}

/// Why code could not be read as a library.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unregistered {
    /// The process has no interpreter.
    #[error("the process runs no scripts")]
    Uninterpreted,
    /// The interpreter refused it, and said this.
    #[error("{0}")]
    Refused(String),
}

/// The interpreter of `language` of this process, if it has one.
pub(super) fn interpreter(language: Language) -> Option<&'static dyn Interpret> {
    interpreters(language).get().map(AsRef::as_ref)
}
