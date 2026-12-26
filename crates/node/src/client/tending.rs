//! Moving copies of buckets between places, and reading them back.

use std::fmt::Write as _;

use oleaph_keeper::{Carried, Checked, Trouble, carry as carry_all, check as check_all};

use crate::NodeError;
use crate::args::tending::{Carrying, Checking};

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
