//! Libraries of functions, as `FUNCTION LOAD` takes them: code whose
//! first line, `#!lua name=<library>`, names the library and its
//! engine, and whose rest registers functions with
//! `redis.register_function`.

/// The code Lua runs of `library`: all but its first line, as Redis
/// runs it, so that the line numbers of its errors count from the
/// line after.
pub(crate) fn code(library: &[u8]) -> &[u8] {
    library
        .iter()
        .position(|&byte| byte == b'\n')
        .and_then(|end| library.get(end.saturating_add(1)..))
        .unwrap_or_default()
}

/// The name `library`'s first line gives it.
///
/// # Errors
///
/// When the first line names no library, or names another engine than
/// Lua: what Redis says then.
pub(crate) fn name(library: &[u8]) -> Result<Vec<u8>, String> {
    let line = library
        .split(|&byte| byte == b'\n')
        .next()
        .unwrap_or_default();
    let Some(line) = line.strip_prefix(b"#!") else {
        return Err("ERR Missing library metadata".to_owned());
    };
    let mut parts = line
        .split(|&byte| byte == b' ')
        .filter(|part| !part.is_empty());
    let engine = parts.next().unwrap_or_default();
    let mut name = None;
    for part in parts {
        match part.strip_prefix(b"name=") {
            Some(given) => name = Some(given.to_vec()),
            None => {
                return Err(format!(
                    "ERR Invalid metadata value given: {}",
                    String::from_utf8_lossy(part)
                ));
            }
        }
    }
    let name = name.ok_or_else(|| "ERR Library name was not given".to_owned())?;
    if !engine.eq_ignore_ascii_case(b"lua") {
        return Err(format!(
            "ERR Engine '{}' not found",
            String::from_utf8_lossy(engine)
        ));
    }
    if name.is_empty()
        || !name
            .iter()
            .all(|&byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return Err("ERR Library names can only contain letters, numbers, or underscores(_) and must be at least one character long".to_owned());
    }
    Ok(name)
}

#[cfg(test)]
mod tests;
