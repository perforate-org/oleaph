//! `math.random` and `math.randomseed` as a script sees them, as those of
//! Redis: each run starts from a seed of its own, made of the call, so that
//! every replica draws the same; and from a seed that the script sets, it draws
//! what it does on Redis.

use std::cell::Cell;

use oleaph_storage::{Call, Digest};

/// How many values one step of the generator has at most, less one.
const MOST: f64 = 2_147_483_647.0;

/// The seed of `call`'s draws, run at `now`: of its digest, keys,
/// arguments, number and moment.
pub(crate) fn seed(digest: Digest, call: &Call, now: u64) -> u64 {
    let mut state = 0xCBF2_9CE4_8422_2325_u64 ^ now;
    let mut mix = |bytes: &[u8]| {
        for &byte in bytes {
            state ^= u64::from(byte);
            state = state.wrapping_mul(0x0100_0000_01B3);
        }
        state ^= 0xFF;
        state = state.wrapping_mul(0x0100_0000_01B3);
    };
    mix(digest.bytes());
    for word in call.keys().iter().chain(call.args()) {
        mix(word);
    }
    if let Some(number) = call.request() {
        mix(&number.bytes());
    }
    state
}

/// Where the draws of the running script stand: the state's
/// application data while it runs.
struct Drawing(Cell<u64>);

/// Seeds the draws of the script about to run in `lua`.
pub(crate) fn begin(lua: &mlua::Lua, seed: u64) {
    let _before = lua.set_app_data(Drawing(Cell::new(seed)));
}

/// Puts into `math` a `random` that draws from the seed of the running
/// script, and a `randomseed` that sets it.
pub(crate) fn install(lua: &mlua::Lua, math: &mlua::Table) -> mlua::Result<()> {
    math.raw_set(
        "random",
        lua.create_function(|lua, bounds: mlua::Variadic<f64>| draw(&drawing(lua)?.0, &bounds))?,
    )?;
    math.raw_set(
        "randomseed",
        lua.create_function(|lua, seed: f64| {
            let whole = lua.coerce_integer(mlua::Value::Number(seed.trunc()))?;
            drawing(lua)?.0.set(started(whole.unwrap_or_default()));
            Ok(())
        })?,
    )
}

fn drawing(lua: &mlua::Lua) -> mlua::Result<mlua::AppDataRef<'_, Drawing>> {
    lua.app_data_ref::<Drawing>()
        .ok_or_else(|| mlua::Error::RuntimeError("ERR math.random outside a script".to_owned()))
}

/// Where the draws start from the `seed` that a script sets, of which only the
/// low 32 bits count.
const fn started(seed: i64) -> u64 {
    let [first, second, third, fourth, ..] = seed.to_le_bytes();
    // As POSIX's `srand48` puts them, over 0x330E.
    u64::from_le_bytes([0x0E, 0x33, first, second, third, fourth, 0, 0])
}

/// The next draw from `state`, as Lua's `math.random` takes `bounds`:
/// none for a number in `[0, 1)`, `m` for a whole one in `[1, m]`, `m, n`
/// for one in `[m, n]`.
#[expect(clippy::float_arithmetic, reason = "Lua's numbers are doubles")]
fn draw(state: &Cell<u64>, bounds: &[f64]) -> mlua::Result<f64> {
    let next = fraction(step(state));
    let (low, high) = match *bounds {
        [] => return Ok(next),
        [high] => (1.0, high.trunc()),
        [low, high] => (low.trunc(), high.trunc()),
        _ => {
            return Err(mlua::Error::RuntimeError(
                "ERR wrong number of arguments to 'random'".to_owned(),
            ));
        }
    };
    if low <= high {
        Ok((next * (high - low + 1.0)).floor() + low)
    } else {
        Err(mlua::Error::RuntimeError(
            "ERR interval is empty".to_owned(),
        ))
    }
}

/// Steps `state` on as POSIX's `lrand48` does, which Redis draws with, and
/// returns the 31 bits that it draws.
fn step(state: &Cell<u64>) -> u32 {
    let next = state.get().wrapping_mul(0x5_DEEC_E66D).wrapping_add(0xB);
    let next = next & 0xFFFF_FFFF_FFFF;
    state.set(next);
    u32::try_from(next >> 17).unwrap_or_default()
}

/// The number in `[0, 1)` of what one step draws: the greatest is 0 again.
#[expect(clippy::float_arithmetic, reason = "Lua's numbers are doubles")]
fn fraction(drawn: u32) -> f64 {
    f64::from(drawn) % MOST / MOST
}

#[cfg(test)]
mod tests;
