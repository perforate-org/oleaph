//! What links a repository at GitHub or a GitLab to an app, for its CI jobs to
//! deploy the app: the numbers that the service knows the [`Repository`] by,
//! which make its jobs [publishers](oleaph_jobs::Publisher), and the
//! [files](Pipeline) that have the service run them.
//!
//! A [`Wish`] says which. It asks the service, and has the publishers added,
//! but writes no file: a [`Pipeline`] says what to write.
//!
//! With an [`Application`] of its own, [`GitHub`] tells a node which
//! repositories there are, and of private ones too.

mod asking;
mod github;
mod pipeline;
mod repository;
mod service;

pub use self::asking::{Roll, Unlinked, Wish};
pub use self::github::{
    Application, Form, GitHub, NoOrganization, Organization, Picked, Refused, Visibility,
};
pub use self::pipeline::{Branch, NotPlain, Page, Pipeline, Publishing};
pub use self::repository::{Facts, NoRepository, Repository, Unanswered};
