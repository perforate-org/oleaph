//! `math.random` as a script sees it: drawn from a generator seeded by
//! the call, so every replica draws the same.

use std::cell::Cell;

use oleaph_storage::Call;

/// The seed of `call`'s draws, run at `now`: of its digest, keys,
/// arguments and moment.
pub(crate) fn seed(call: &Call, now: u64) -> u64 {
    let mut state = 0xCBF2_9CE4_8422_2325_u64 ^ now;
    let mut mix = |bytes: &[u8]| {
        for &byte in bytes {
            state ^= u64::from(byte);
            state = state.wrapping_mul(0x0100_0000_01B3);
        }
        state ^= 0xFF;
        state = state.wrapping_mul(0x0100_0000_01B3);
    };
    mix(call.digest().bytes());
    for word in call.keys().iter().chain(call.args()) {
        mix(word);
    }
    state | 1
}

/// Gives `lua` a `math.random` that draws from `seed`, and a
/// `math.randomseed` that changes nothing.
pub(crate) fn install(lua: &mlua::Lua, seed: u64) -> mlua::Result<()> {
    let math: mlua::Table = lua.globals().get("math")?;
    let state = Cell::new(seed);
    math.set(
        "random",
        lua.create_function(move |_, bounds: mlua::Variadic<i64>| draw(&state, &bounds))?,
    )?;
    math.set(
        "randomseed",
        lua.create_function(|_, _seed: mlua::Value| Ok(()))?,
    )
}

/// The next draw from `state`, as Lua's `math.random` takes `bounds`:
/// none for a number in `[0, 1)`, `m` for an integer in `[1, m]`, `m, n`
/// for one in `[m, n]`.
fn draw(state: &Cell<u64>, bounds: &[i64]) -> mlua::Result<mlua::Value> {
    let next = step(state);
    let (low, high) = match *bounds {
        [] => return Ok(mlua::Value::Number(fraction(next))),
        [high] => (1, high),
        [low, high] => (low, high),
        _ => {
            return Err(mlua::Error::RuntimeError(
                "ERR wrong number of arguments to 'random'".to_owned(),
            ));
        }
    };
    let span = high
        .checked_sub(low)
        .and_then(|span| u64::try_from(span).ok())
        .and_then(|span| span.checked_add(1))
        .ok_or_else(|| mlua::Error::RuntimeError("ERR interval is empty".to_owned()))?;
    let offset = next
        .checked_rem(span)
        .and_then(|offset| i64::try_from(offset).ok())
        .unwrap_or(0);
    Ok(mlua::Value::Integer(low.saturating_add(offset)))
}

/// Steps `state` on, xorshift64*.
fn step(state: &Cell<u64>) -> u64 {
    let mut x = state.get();
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    state.set(x);
    x.wrapping_mul(0x2545_F491_4F6C_DD1D)
}

/// A double in `[0, 1)` of the top 52 bits of `bits`: one in `[1, 2)`
/// with them as its fraction, less one.
#[expect(clippy::float_arithmetic, reason = "Lua's numbers are doubles")]
fn fraction(bits: u64) -> f64 {
    f64::from_bits(0x3FF0_0000_0000_0000 | (bits >> 12)) - 1.0
}
