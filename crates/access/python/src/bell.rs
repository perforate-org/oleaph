//! How a thread that ended a call wakes the event loop.

pub(crate) use system::Bell;

/// A socket the loop reads as it does any other. Ringing it needs no lock of
/// the interpreter's.
#[cfg(unix)]
mod system {
    use std::io::{self, Read as _, Write as _};
    use std::net::Shutdown;
    use std::os::fd::AsRawFd as _;
    use std::os::unix::net::UnixStream;

    use pyo3::prelude::*;
    use pyo3::{PyClass, PyClassInitializer, intern};

    pub(crate) struct Bell {
        rung: UnixStream,
        heard: UnixStream,
    }

    impl Bell {
        /// # Errors
        ///
        /// When no socket opens.
        pub(crate) fn new() -> io::Result<Self> {
            let (rung, heard) = UnixStream::pair()?;
            rung.set_nonblocking(true)?;
            heard.set_nonblocking(true)?;
            rung.shutdown(Shutdown::Read)?;
            Ok(Self { rung, heard })
        }

        /// Has `event_loop` call what listens.
        pub(crate) fn ring<T>(&self, _event_loop: &Py<PyAny>, _listener: impl FnOnce() -> T) {
            // Full, it is rung already.
            let _rung = (&self.rung).write(&[1]);
        }

        /// Quiet again: ringing it calls the listener anew.
        pub(crate) fn hush(&self) {
            let _heard = (&self.heard).read(&mut [0; 64]);
        }

        /// Has `event_loop` call `listener` whenever it is rung.
        pub(crate) fn listen<T: PyClass + Into<PyClassInitializer<T>>>(
            &self,
            event_loop: &Bound<'_, PyAny>,
            listener: T,
        ) -> PyResult<()> {
            let py = event_loop.py();
            let listener = Py::new(py, listener)?;
            let heard = self.heard.as_raw_fd();
            let _none = event_loop.call_method1(intern!(py, "add_reader"), (heard, listener))?;
            Ok(())
        }

        /// Has `event_loop` listen no more.
        pub(crate) fn ignore(&self, event_loop: &Bound<'_, PyAny>) -> PyResult<()> {
            let py = event_loop.py();
            let heard = self.heard.as_raw_fd();
            let _read = event_loop.call_method1(intern!(py, "remove_reader"), (heard,))?;
            Ok(())
        }
    }
}

/// A call of the loop's own for other threads: the event loop asyncio has on
/// Windows reads no socket it did not open. It takes the interpreter's lock,
/// though once for all the answers that are ready together.
#[cfg(not(unix))]
mod system {
    use std::io;

    use pyo3::prelude::*;
    use pyo3::{PyClass, PyClassInitializer, intern};

    pub(crate) struct Bell;

    impl Bell {
        #[expect(
            clippy::unnecessary_wraps,
            reason = "a bell of sockets can fail to open"
        )]
        pub(crate) const fn new() -> io::Result<Self> {
            Ok(Self)
        }

        /// Has `event_loop` call `listener`.
        #[expect(clippy::unused_self, reason = "a bell of sockets is written to")]
        pub(crate) fn ring<T: PyClass + Into<PyClassInitializer<T>>>(
            &self,
            event_loop: &Py<PyAny>,
            listener: impl FnOnce() -> T,
        ) {
            // An interpreter that is shutting down, and a loop that was
            // closed, have nobody left who awaits an answer.
            let _called = Python::try_attach(|py| {
                let listener = Py::new(py, listener())?;
                let soon = intern!(py, "call_soon_threadsafe");
                event_loop
                    .bind(py)
                    .call_method1(soon, (listener,))
                    .map(drop)
            });
        }

        #[expect(clippy::unused_self, reason = "a bell of sockets is read")]
        pub(crate) const fn hush(&self) {}

        #[expect(
            clippy::unused_self,
            clippy::unnecessary_wraps,
            reason = "a loop has to be told to read a bell of sockets"
        )]
        pub(crate) fn listen<T>(
            &self,
            _event_loop: &Bound<'_, PyAny>,
            _listener: T,
        ) -> PyResult<()> {
            Ok(())
        }

        #[expect(
            clippy::unused_self,
            clippy::unnecessary_wraps,
            reason = "a loop has to be told to read a bell of sockets no more"
        )]
        pub(crate) const fn ignore(&self, _event_loop: &Bound<'_, PyAny>) -> PyResult<()> {
            Ok(())
        }
    }
}
