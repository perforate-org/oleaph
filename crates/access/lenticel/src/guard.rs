//! A condition on one number, as part of a script.

use oleaph_storage::{Bounds, Op};

/// Fails the script it is in unless `key` holds `number` as it applies, or
/// `None` if no key can hold it. A key without a value holds zero.
pub(crate) fn only_if(key: Vec<u8>, number: u64) -> Option<Op> {
    let number = i64::try_from(number).ok()?;
    Some(Op::Add {
        key,
        by: 0,
        within: Bounds::new(number, number)?,
    })
}
