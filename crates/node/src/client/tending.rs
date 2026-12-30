//! Moving copies of buckets between places, and reading them back.

use std::fmt::Write as _;
use std::io::{self, Write as _};
use std::time::SystemTime;

use oleaph_keeper::{
    Carried, Checked, Pruned, Trouble, carry as carry_all, check as check_all, prune as prune_all,
};

use crate::NodeError;
use crate::args::keeping::tending::{Carrying, Checking, Pruning};

/// Carries the copies at one place to another, as `carrying` tells.
///
/// # Errors
///
/// When the places cannot be told or read, or not all could be carried.
pub async fn carry(carrying: &Carrying) -> Result<String, NodeError> {
    let (from, to) = carrying.open()?;
    let copies = carry_all(from, to).await?;
    if copies.is_empty() {
        return Ok("no copies".to_owned());
    }
    let lines = copies.iter().map(|(copy, carried)| match carried {
        Ok(carried) => shown(copy, carried),
        Err(trouble) => format!("{copy}: not carried: {trouble}"),
    });
    let shown = lines.collect::<Vec<_>>().join("\n");
    let whole = |carried: &Result<Carried, Trouble>| {
        carried
            .as_ref()
            .is_ok_and(|carried| carried.lacking.is_empty())
    };
    if copies.iter().all(|(_, carried)| whole(carried)) {
        Ok(shown)
    } else {
        Err(NodeError::Uncopied(shown))
    }
}

/// How the copy `copy` was carried.
fn shown(copy: &str, carried: &Carried) -> String {
    let Carried {
        put,
        bytes,
        there,
        lacking,
        ..
    } = carried;
    let mut shown = format!("{copy}: {put} files put, {bytes} bytes, {there} there already");
    for file in lacking {
        // Writing to a string does not fail.
        let _written = write!(shown, "\n  {file} was lost or damaged there");
    }
    shown
}

/// Reads the copies at the places that `checking` tells, all of them.
///
/// # Errors
///
/// When the places cannot be told, or one cannot be read or has a file that
/// is not as it was put and stays so.
pub async fn check(checking: &Checking) -> Result<String, NodeError> {
    let (mut lines, mut whole) = (Vec::new(), true);
    for (at, donors) in checking.open()? {
        let place = at.name().clone();
        match check_all(at, donors).await {
            Ok(checked) => {
                whole &= checked.is_mended();
                let Checked { files, bytes, .. } = checked;
                lines.push(format!("{place}: {files} files read, {bytes} bytes whole"));
                lines.extend(checked.found.iter().map(ToString::to_string));
            }
            Err(trouble) => {
                whole = false;
                lines.push(format!("{place}: not read: {trouble}"));
            }
        }
    }
    let shown = lines.join("\n");
    if whole {
        Ok(shown)
    } else {
        Err(NodeError::Damaged(shown))
    }
}

/// Removes from the copies at the places that `pruning` tells what is too old,
/// one place after the other, for the others to be copied to meanwhile.
///
/// # Errors
///
/// When the places cannot be told, or a copy could not be pruned.
pub async fn prune(pruning: &Pruning) -> Result<String, NodeError> {
    let since = pruning.since(SystemTime::now());
    let mut left = Vec::new();
    for place in pruning.open()? {
        let name = place.name().clone();
        writeln!(io::stdout(), "{name}: this may take four hours")?;
        let copies = match prune_all(place, since).await {
            Ok(copies) => copies,
            Err(trouble) => {
                left.push(format!("{name}: not pruned: {trouble}"));
                continue;
            }
        };
        for (copy, pruned) in copies {
            match pruned {
                Ok(Pruned { files, bytes, .. }) => {
                    writeln!(
                        io::stdout(),
                        "{copy} at {name}: {files} files removed, {bytes} bytes"
                    )?;
                }
                Err(trouble) => left.push(format!("{copy} at {name}: not pruned: {trouble}")),
            }
        }
    }
    if left.is_empty() {
        Ok("all is pruned".to_owned())
    } else {
        Err(NodeError::Unpruned(left.join("\n")))
    }
}
