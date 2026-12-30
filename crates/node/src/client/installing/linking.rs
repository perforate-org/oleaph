//! Having the CI jobs of a repository deploy an app.

use std::fs::OpenOptions;
use std::io::{self, ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use oleaph_fetch::Authorities;
use oleaph_link::{NoRepository, Page, Publishing, Repository};
use oleaph_storage::AppName;

use crate::NodeError;
use crate::args::Joining;
use crate::args::project::linking::Linking;
use crate::args::project::settings::Settings;

use super::{Joined, SETTINGS, checkout};

/// A repository is not linked to an app.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unlinked {
    /// The folder is no checkout of a repository that has a known page.
    #[error("which repository? Name it with --repository: the remote `origin` tells none")]
    Remoteless(#[source] Option<NoRepository>),
    /// The project says already where the app goes.
    #[error("oleaph.toml has [deploy.{0}] already: remove it to link {0} anew")]
    Settled(AppName),
    /// A file could not be read or written.
    #[error("{}: {error}", .file.display())]
    File {
        /// The file.
        file: PathBuf,
        /// Why it could not.
        #[source]
        error: io::Error,
    },
}

/// Has the CI jobs of the repository that `linking` names deploy its app.
///
/// It adds them to the publishers of the app's space, which it joins as
/// `joining` says, and writes the files that have them run into the folder. It
/// says what it did.
///
/// # Errors
///
/// When the repository is not known to its service, the folder says already
/// where the app goes, the space is not joined or adds no publishers for this
/// client, and when a file is not written.
pub async fn link(joining: &Joining, linking: &Linking) -> Result<String, NodeError> {
    let folder = Path::new("");
    let joined = Joined::to(joining).await?;
    let wish = linking.wish(origin, joined.usual())?;
    let app = &wish.app;
    if Settings::tell_of(&folder.join(SETTINGS), app)? {
        return Err(Unlinked::Settled(app.clone()).into());
    }
    let token = wish.repository.token(|name| std::env::var(name).ok());
    let pipeline = wish.pipeline(authorities(linking.authority())?, token);
    let pipeline = pipeline.await?;
    let jobs = pipeline.jobs();
    let kept = folder.join(&jobs.path);
    if kept.exists() {
        let error = ErrorKind::AlreadyExists.into();
        return Err(Unlinked::File { file: kept, error }.into());
    }
    let [branch, pulls] = wish.enrol(&pipeline, &joined).await?;
    let section = linking.section([branch, pulls]);
    let mut said = vec![format!("publishers of {app}: {branch} and {pulls}")];
    said.extend(written(folder, &section, (&jobs, pipeline.include()))?);
    let comes = match wish.publishing {
        Publishing::Candidate => format!(
            "the versions of {app} are kept to try from then on, for a controller to switch to. \
             The first is a controller's to install"
        ),
        Publishing::Live | _ => format!("{app} is deployed from then on"),
    };
    said.push(format!("ok: commit these files, and {comes}"));
    Ok(said.join("\n"))
}

/// Those that everyone trusts, and the one whose certificate is in `file`.
pub(crate) fn authorities(file: Option<&Path>) -> Result<Authorities, Unlinked> {
    let Some(file) = file else {
        return Ok(Authorities::default());
    };
    let unread = |error| Unlinked::File {
        file: file.to_owned(),
        error,
    };
    let pem = std::fs::read(file).map_err(unread)?;
    let vouching = Authorities::default().and(&pem);
    vouching.map_err(|error| unread(io::Error::other(error)))
}

/// The repository that the checkout in the folder came from.
fn origin() -> Result<Repository, Unlinked> {
    let url = checkout::origin().ok_or(Unlinked::Remoteless(None))?;
    let read = url.parse();
    read.map_err(|error| Unlinked::Remoteless(Some(error)))
}

/// Writes into `folder` the section of the settings and the files of the jobs:
/// tells of each, and of what is left to add to one that the project has.
fn written(
    folder: &Path,
    section: &str,
    (jobs, include): (&Page, Option<Page>),
) -> Result<Vec<String>, Unlinked> {
    let mut said = Vec::new();
    let settings = folder.join(SETTINGS);
    let there = settings.metadata().is_ok_and(|found| found.len() > 0);
    let before = if there { "\n" } else { "" };
    put(
        &settings,
        &format!("{before}{section}"),
        OpenOptions::new().append(true).create(true),
    )?;
    said.push(format!("wrote {SETTINGS}"));
    put(
        &folder.join(&jobs.path),
        &jobs.text,
        OpenOptions::new().write(true).create_new(true),
    )?;
    said.push(format!("wrote {}", jobs.path));
    let Some(include) = include else {
        return Ok(said);
    };
    let whole = folder.join(&include.path);
    if whole.exists() {
        said.push(format!("add this to {}:\n{}", include.path, include.text));
    } else {
        put(
            &whole,
            &include.text,
            OpenOptions::new().write(true).create_new(true),
        )?;
        said.push(format!("wrote {}", include.path));
    }
    Ok(said)
}

/// Puts `text` into `file`, opened as `options` say, in a folder that is made
/// for it.
fn put(file: &Path, text: &str, options: &OpenOptions) -> Result<(), Unlinked> {
    let folder = file.parent().unwrap_or_else(|| Path::new(""));
    let made = if folder.as_os_str().is_empty() {
        Ok(())
    } else {
        std::fs::create_dir_all(folder)
    };
    let done = made
        .and_then(|()| options.open(file))
        .and_then(|mut opened| opened.write_all(text.as_bytes()));
    done.map_err(|error| Unlinked::File {
        file: file.to_owned(),
        error,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(path: &str, text: &str) -> Page {
        Page::new(path.to_owned(), text.to_owned())
    }

    //= docs/apps.md#link-a-repository
    //# No file is written over, and a publisher that is there already is not
    //# added again.
    #[test]
    fn what_a_project_has_is_not_written_over() {
        let folder = tempfile::tempdir().unwrap();
        let read = |name: &str| std::fs::read_to_string(folder.path().join(name)).unwrap();
        let jobs = page(".gitlab/a.yml", "a: 1\n");
        let include = page(".gitlab-ci.yml", "include: a\n");
        // Nothing is set apart from settings that are empty.
        std::fs::write(folder.path().join(SETTINGS), "").unwrap();
        let first = written(folder.path(), "[a]\n", (&jobs, Some(include))).unwrap();
        let wrote = ["oleaph.toml", ".gitlab/a.yml", ".gitlab-ci.yml"];
        assert_eq!(first, wrote.map(|name| format!("wrote {name}")));
        assert_eq!(wrote.map(read), ["[a]\n", "a: 1\n", "include: a\n"]);

        let other = page(".gitlab/b.yml", "b: 1\n");
        let next = page(".gitlab-ci.yml", "include: b\n");
        let second = written(folder.path(), "[b]\n", (&other, Some(next))).unwrap();
        let left = "add this to .gitlab-ci.yml:\ninclude: b\n";
        assert_eq!(second.last().unwrap(), left);
        assert_eq!(wrote.map(read), ["[a]\n\n[b]\n", "a: 1\n", "include: a\n"]);

        let again = written(folder.path(), "", (&jobs, None)).unwrap_err();
        assert!(again.to_string().contains(".gitlab/a.yml: "), "{again}");
    }
}
