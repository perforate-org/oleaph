//! The native half of `@oleaph/client`, Oleaph DB's client for JavaScript.
//!
//! It binds what every language's client shares (`oleaph_driver`) as a
//! [Node-API] module. JavaScript lays keys and values out itself
//! (`@oleaph/data`), so only bytes cross between the two, one buffer each way
//! a call, because an object made for each entry would cost more than the
//! entry.
//!
//! - [`bridge`] is what JavaScript sees.
//! - `answers` hands answers over, those ready at once together.
//!
//! [Node-API]: https://nodejs.org/api/n-api.html

mod answers;
pub mod bridge;
