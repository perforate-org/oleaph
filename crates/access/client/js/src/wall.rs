//! JavaScript's clock, timers and tasks.

use std::future::Future;
use std::pin::pin;
use std::time::Duration;

use futures_util::future::{Either, select};
use js_sys::{Function, Promise};
use oleaph_client::{Task, Time};
use oleaph_storage::Deadline;
use send_wrapper::SendWrapper;
use wasm_bindgen::JsValue;
use wasm_bindgen::prelude::wasm_bindgen;
use wasm_bindgen_futures::{JsFuture, spawn_local};

/// The longest that a timer waits at once, in milliseconds.
const LONGEST: u32 = i32::MAX.unsigned_abs();

#[wasm_bindgen]
extern "C" {
    /// A browser answers it with a number, and Node.js with an object.
    #[wasm_bindgen(js_name = setTimeout)]
    fn set_timeout(rings: &Function, millis: u32) -> JsValue;

    #[wasm_bindgen(js_name = clearTimeout)]
    fn clear_timeout(timer: &JsValue);
}

/// The clock on the wall and the timers, as JavaScript has them.
#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct Wall;

/// A timer, until it is dropped.
struct Timer {
    timer: SendWrapper<JsValue>,
    rings: SendWrapper<JsFuture>,
}

impl Timer {
    fn of(length: Duration) -> Self {
        let millis = u32::try_from(length.as_millis()).unwrap_or(LONGEST);
        let mut timer = JsValue::UNDEFINED;
        let rings = Promise::new(&mut |rings, _| {
            timer = set_timeout(&rings, millis.min(LONGEST));
        });
        Self {
            timer: SendWrapper::new(timer),
            rings: SendWrapper::new(JsFuture::from(rings)),
        }
    }

    async fn rings(mut self) {
        // It never fails.
        let _rung = (&mut self.rings).await;
    }
}

impl Drop for Timer {
    /// It would keep Node.js from ending, if it still were to ring.
    fn drop(&mut self) {
        clear_timeout(&self.timer);
    }
}

impl Time for Wall {
    fn now(&self) -> Deadline {
        #[expect(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "JavaScript counts whole milliseconds since 1970"
        )]
        let millis = js_sys::Date::now() as u64;
        Deadline::from_millis(millis)
    }

    async fn pause(&self, length: Duration) {
        Timer::of(length).rings().await;
    }

    async fn within<F>(&self, limit: Duration, future: F) -> Option<F::Output>
    where
        F: Future + Send,
        F::Output: Send,
    {
        match select(pin!(future), pin!(Timer::of(limit).rings())).await {
            Either::Left((output, _)) => Some(output),
            Either::Right(_) => None,
        }
    }

    fn apart(task: Task) -> Result<(), Task> {
        spawn_local(task);
        Ok(())
    }
}
