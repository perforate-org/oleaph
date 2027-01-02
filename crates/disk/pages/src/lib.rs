//! A page space kept on disk: numbered 4 KiB pages, the newest
//! checkpoint of them in files that are never written again, and the
//! pages changed since in memory.
//!
//! [`Pages`] is the space. A write copies its page into memory, where
//! writes stay until a checkpoint: [`Pages::freeze`] sets the changed
//! pages aside, [`Freezing::write`] writes them to an overlay file on any
//! thread while writes go on, and [`Pages::installing`] gives the list of
//! files that makes the overlay the newest checkpoint, once
//! [`Pages::adopt`] goes by it. Overlays pile up over the base file, and
//! [`Pages::merging`] merges them, with each other in tiers or into a new
//! base once they hold half as many pages, again on any thread.
//! A read looks at memory first, then the overlays, newest first, then
//! the base; a page never written reads as zeros.
//!
//! A crash loses what was not installed: the space opens at its newest
//! checkpoint. Each checkpoint carries a few bytes of its owner's,
//! [`Checkpoint::meta`], written with it in the same step, such as where
//! a tree over the pages starts and up to where it applied a log.
//!
//! ```
//! use oleaph_pages::{Install, PageId, Pages};
//!
//! let dir = tempfile::tempdir()?;
//! let mut pages = Pages::open(dir.path())?;
//! pages.write(PageId::new(3))?[0] = 7;
//! let written = pages.freeze(b"applied 1".to_vec()).expect("none frozen").write()?;
//! pages.adopt(pages.installing(Install::Checkpoint(written))?)?;
//! drop(pages);
//!
//! let pages = Pages::open(dir.path())?;
//! assert_eq!(pages.read(PageId::new(3))?[0], 7);
//! assert_eq!(pages.checkpoint().map(|newest| newest.meta()), Some(&b"applied 1"[..]));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod cache;
mod error;
mod layer;
mod merge;
mod page;
mod space;

pub use error::PagesError;
pub use oleaph_wal::disk::GoesOn;
pub use page::{PAGE, Page, PageId};
pub use space::{
    Checkpoint, Freezing, Install, Listed, Listing, Merged, Merging, Pages, Pinned, Replaced,
    Written,
};
