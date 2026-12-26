//! `oleaph`: run a replica, make a node key, run a client, serve Redis clients, or run a resident program. See [`oleaph_node::args`].

use std::io::Write as _;
use std::process::ExitCode;

use oleaph_node::args::{self, Invocation};

/// The allocator. glibc's spent about a sixth of a leader's CPU under
/// load (`malloc_consolidate` among it); with mimalloc a pipelined client
/// gets 1.2 to 1.4 times the writes and about twice the reads.
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[tokio::main]
async fn main() -> ExitCode {
    let outcome = match args::parse(std::env::args().skip(1)) {
        Ok(Invocation::Key(dir, purpose)) => oleaph_node::key(&dir, purpose)
            .map(|key| Some(key.to_string()))
            .map_err(|error| error.to_string()),
        Ok(Invocation::Vote(dir, seating)) => oleaph_node::vote(&dir, seating)
            .map(|key| Some(key.to_string()))
            .map_err(|error| error.to_string()),
        Ok(Invocation::Caller(dir)) => oleaph_node::caller(&dir)
            .map(|principal| Some(principal.to_string()))
            .map_err(|error| error.to_string()),
        Ok(Invocation::Operator(path)) => oleaph_node::operator_key(&path)
            .map(|key| Some(format!("{key}\n{}", key.principal())))
            .map_err(|error| error.to_string()),
        Ok(Invocation::OperatorSign(path, statement)) => {
            oleaph_node::operator_sign(&path, &statement)
                .map(Some)
                .map_err(|error| error.to_string())
        }
        Ok(Invocation::Archive(place)) => place
            .open()
            .map_err(Into::into)
            .and_then(oleaph_node::restore::covered)
            .map(Some)
            .map_err(|error| error.to_string()),
        Ok(Invocation::Seal(path)) => args::archival::key::add(&path)
            .map(Some)
            .map_err(|error| error.to_string()),
        Ok(Invocation::Recovery(making)) => {
            making.make().map(Some).map_err(|error| error.to_string())
        }
        Ok(Invocation::Recover(recovering)) => recovering
            .recover()
            .map(Some)
            .map_err(|error| error.to_string()),
        Ok(Invocation::Reseal(place)) => place
            .reseal()
            .map(|resealed| Some(resealed.to_string()))
            .map_err(|error| error.to_string()),
        Ok(Invocation::Rewind(rewinding)) => oleaph_node::charter::rewind::rewind(&rewinding)
            .await
            .map(Some)
            .map_err(|error| error.to_string()),
        Ok(Invocation::Run(settings)) => oleaph_node::run(*settings)
            .await
            .map(|()| None)
            .map_err(|error| error.to_string()),
        Ok(Invocation::Client(session)) => oleaph_node::client::session(&session)
            .await
            .map(Some)
            .map_err(|error| error.to_string()),
        Ok(Invocation::Redis(gateway)) => oleaph_node::client::redis(&gateway)
            .await
            .map(|()| None)
            .map_err(|error| error.to_string()),
        Ok(Invocation::Apps(installing)) => oleaph_node::client::install(installing)
            .await
            .map(Some)
            .map_err(|error| error.to_string()),
        Ok(Invocation::Namespace(lodger)) => oleaph_node::client::lodge(&lodger)
            .await
            .map(Some)
            .map_err(|error| error.to_string()),
        Ok(Invocation::Mcp(joining)) => oleaph_node::client::mcp(&joining)
            .await
            .map(|()| None)
            .map_err(|error| error.to_string()),
        Ok(Invocation::Daemon(resident)) => oleaph_node::client::daemon::run(&resident)
            .await
            .map(|()| None)
            .map_err(|error| error.to_string()),
        Ok(Invocation::Keep(told)) => oleaph_node::client::keeping::keep(&told)
            .await
            .map(Some)
            .map_err(|error| error.to_string()),
        Ok(Invocation::Keeper(told)) => oleaph_node::client::keeping::keeper(&told)
            .await
            .map(Some)
            .map_err(|error| error.to_string()),
        Ok(Invocation::Kept(told)) => oleaph_node::client::keeping::kept(&told)
            .await
            .map(Some)
            .map_err(|error| error.to_string()),
        Ok(Invocation::Bring(told)) => oleaph_node::client::keeping::bring(&told)
            .await
            .map(Some)
            .map_err(|error| error.to_string()),
        Ok(Invocation::Carry(told)) => oleaph_node::client::tending::carry(&told)
            .await
            .map(Some)
            .map_err(|error| error.to_string()),
        Ok(Invocation::Check(told)) => oleaph_node::client::tending::check(&told)
            .await
            .map(Some)
            .map_err(|error| error.to_string()),
        Ok(_) => Err("unsupported command".to_owned()),
        Err(usage) => Err(usage.to_string()),
    };
    report(outcome).unwrap_or(ExitCode::FAILURE)
}

/// Shows the outcome: what to show on stdout, if anything, or the error on
/// stderr.
fn report(outcome: Result<Option<String>, String>) -> std::io::Result<ExitCode> {
    match outcome {
        Ok(None) => Ok(ExitCode::SUCCESS),
        Ok(Some(shown)) => {
            writeln!(std::io::stdout(), "{shown}")?;
            Ok(ExitCode::SUCCESS)
        }
        Err(error) => {
            writeln!(std::io::stderr(), "oleaph: {error}")?;
            Ok(ExitCode::FAILURE)
        }
    }
}
