//! `oleaph`: run a replica, make a node key, run a client, serve Redis clients, or run a resident program. See [`oleaph_node::args`].

use std::io::{self, BufWriter, Write as _};
use std::pin::Pin;
use std::process::ExitCode;
use std::time::Duration;

use oleaph_node::args::{self, Invocation};
use oleaph_node::{NodeError, client};
use tokio::runtime;

/// The allocator. glibc's spent about a sixth of a leader's CPU under
/// load (`malloc_consolidate` among it); with mimalloc a pipelined client
/// gets 1.2 to 1.4 times the writes and about twice the reads. It asks for
/// no huge pages, of which a node with a graph of a million edges took some
/// 50 MB more and, under load, up to 200, to answer no sooner.
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// How long a thread that blocks waits for more to do before it ends: each
/// keeps some megabytes of what it let go of to itself until then, and one is
/// begun in a fraction of a millisecond.
const LINGER: Duration = Duration::from_secs(1);

/// Has the allocator look through the pages of this thread, and let go of those
/// that nothing uses.
fn collect() {
    #[expect(unsafe_code, reason = "the allocator is written in C")]
    // SAFETY: it takes no pointer, and may be called from any thread.
    unsafe {
        libmimalloc_sys::mi_collect(false);
    }
}

/// How much stack a thread has. A query goes deeper into it with each pattern and
/// each query within it, and one that runs out of it ends the whole node. Only what
/// is used of it takes memory.
const STACK: usize = 8 << 20;

fn main() -> ExitCode {
    oleaph_idle::collecting_by(collect);
    let mut runtime = runtime::Builder::new_multi_thread();
    let outcome = match runtime
        .enable_all()
        .thread_stack_size(STACK)
        .thread_keep_alive(LINGER)
        .on_thread_park(oleaph_idle::tidy)
        .build()
    {
        Ok(runtime) => runtime.block_on(asked()),
        Err(error) => Err(error.to_string()),
    };
    report(outcome).unwrap_or(ExitCode::FAILURE)
}

/// Does what the arguments ask: what to show of it, if anything, or why not.
async fn asked() -> Result<Option<String>, String> {
    match args::parse(std::env::args().skip(1)) {
        Ok(invocation) => apart(|| done(invocation))
            .await
            .map_err(|error| error.to_string()),
        Err(usage) => Err(usage.to_string()),
    }
}

/// Does what `invocation` asks: what to show of it, if anything.
async fn done(invocation: Invocation) -> Result<Option<String>, NodeError> {
    let shown = match invocation {
        Invocation::Key(dir, purpose) => oleaph_node::key(&dir, purpose)?.to_string(),
        Invocation::Secret(dir) => oleaph_node::secret(&dir)?,
        Invocation::Url(dir, at) => oleaph_node::url(&dir, at)?.to_string(),
        Invocation::Version => format!("oleaph {}", env!("CARGO_PKG_VERSION")),
        Invocation::Vote(dir, seating) => oleaph_node::vote(&dir, seating)?.to_string(),
        Invocation::Principal(dir, purpose) => oleaph_node::principal(&dir, purpose)?.to_string(),
        Invocation::Pass(passing) => passing.sign()?,
        Invocation::RedisPassword(listing) => listing.made()?,
        Invocation::Operator(path) => {
            let key = oleaph_node::operator_key(&path)?;
            format!("{key}\n{}", key.principal())
        }
        Invocation::OperatorSign(path, statement) => oleaph_node::operator_sign(&path, &statement)?,
        Invocation::Archive(place) => oleaph_node::charter::past::restore::covered(place.read()?)?,
        Invocation::Program(fetching) => fetching.fetch()?,
        Invocation::Seal(path) => args::archival::key::add(&path)?,
        Invocation::Recovery(making) => making.make()?,
        Invocation::Recover(recovering) => recovering.recover()?,
        Invocation::Reseal(place) => place.reseal()?.to_string(),
        Invocation::Replay(replaying) => {
            let mut out = BufWriter::new(io::stdout().lock());
            let replayed = oleaph_node::charter::past::replay::replay(&replaying, &mut out);
            out.flush()?;
            replayed?;
            return Ok(None);
        }
        Invocation::Rewind(rewinding) => {
            oleaph_node::charter::past::rewind::rewind(&rewinding).await?
        }
        Invocation::Console(inviting) => inviting.invite().await?,
        Invocation::Run(settings) => {
            apart(|| oleaph_node::run(*settings)).await?;
            return Ok(None);
        }
        Invocation::Client(session) => client::session(&session).await?,
        Invocation::Redis(gateway) => {
            client::redis(&gateway).await?;
            return Ok(None);
        }
        Invocation::Apps(installing) => client::installing::install(installing).await?,
        Invocation::Deploy(deploying) => client::installing::deploy(deploying).await?,
        Invocation::Follow(following) => {
            client::installing::following::follow(&following).await?;
            return Ok(None);
        }
        Invocation::Radicle(radicle) => {
            client::installing::radicle::follow(&radicle).await?;
            return Ok(None);
        }
        Invocation::Link(asked) => client::installing::linking::link(&asked.0, &asked.1).await?,
        Invocation::Logs(looking) => {
            apart(|| client::watch::logs::show(&looking)).await?;
            return Ok(None);
        }
        Invocation::Changes(tracing) => {
            apart(|| client::watch::changes::tell(&tracing)).await?;
            return Ok(None);
        }
        Invocation::Forward(told) => client::watch::forwarding::forward(&told).await?,
        Invocation::Statements(counting) => client::watch::statements::show(&counting).await?,
        Invocation::Space(lodger) => client::lodge(&lodger).await?,
        Invocation::Mcp(joining) => {
            client::mcp(&joining).await?;
            return Ok(None);
        }
        Invocation::Daemon(resident) => {
            apart(|| client::daemon::run(&resident)).await?;
            return Ok(None);
        }
        Invocation::Keep(told) => client::keeping::keep(&told).await?,
        Invocation::Keeper(told) => client::keeping::keeper(&told).await?,
        Invocation::Kept(told) => client::keeping::kept(&told).await?,
        Invocation::Bring(told) => client::keeping::bring(&told).await?,
        Invocation::Carry(told) => client::tending::carry(&told).await?,
        Invocation::Check(told) => client::tending::check(&told).await?,
        Invocation::Prune(told) => client::tending::prune(&told).await?,
        _ => return Err(io::Error::other("unsupported command").into()),
    };
    Ok(Some(shown))
}

/// What `begin` starts, on the heap: made in a frame of its own, so that the
/// frame of who awaits it does not grow by it.
fn apart<F: Future>(begin: impl FnOnce() -> F) -> Pin<Box<F>> {
    Box::pin(begin())
}

/// Shows the outcome: what to show on stdout, if anything, or the error on
/// stderr.
fn report(outcome: Result<Option<String>, String>) -> io::Result<ExitCode> {
    match outcome {
        Ok(None) => Ok(ExitCode::SUCCESS),
        Ok(Some(shown)) => {
            writeln!(io::stdout(), "{shown}")?;
            Ok(ExitCode::SUCCESS)
        }
        Err(error) => {
            writeln!(io::stderr(), "oleaph: {error}")?;
            Ok(ExitCode::FAILURE)
        }
    }
}
