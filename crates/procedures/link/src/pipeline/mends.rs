//! The jobs that bring the fixes of Go to an app that is written in it.
//!
//! Such an app has Go's standard library in it, so a fix of that reaches it
//! only once it is built again. A patch release of `oleaph-go` builds apps with
//! the version of Go that has the fix: the jobs look each day whether there is
//! one, and build what is live again with it.

use oleaph_storage::AppName;
use serde_json::Value;

use super::{BUILT, INSTALLS, Publishing};

/// The module that apps in Go are built with.
const SDK: &str = "github.com/perforate-org/oleaph-go";

/// What the command that builds an app in Go has in it.
const BUILDS: &str = "oleaph-go build";

/// The jobs that a pipeline has for the fixes of Go: none, unless it builds an
/// app in Go.
pub(super) struct Mends<'pipeline>(Option<InGo<'pipeline>>);

/// An app in Go, and how it is built and deployed.
struct InGo<'pipeline> {
    app: &'pipeline AppName,
    publishing: Publishing,
    build: &'pipeline str,
}

impl<'pipeline> Mends<'pipeline> {
    /// Those for `app`, which the command `build` builds, and whose versions come
    /// to what `publishing` says.
    pub(super) fn of(
        app: &'pipeline AppName,
        publishing: Publishing,
        build: &'pipeline str,
    ) -> Self {
        let app = InGo {
            app,
            publishing,
            build,
        };
        Self(Some(app).filter(|app| app.build.contains(BUILDS)))
    }

    /// `text` where there are such jobs, and else `otherwise`.
    const fn or<'text>(&self, text: &'text str, otherwise: &'text str) -> &'text str {
        match self.0 {
            Some(_) => text,
            None => otherwise,
        }
    }

    /// What else has the pipeline run.
    pub(super) const fn trigger(&self) -> &'static str {
        self.or(
            "  # Each day, for the fixes of Go: see `fixes`. GitHub drops runs at the full hour.
  schedule:
    - cron: \"37 5 * * *\"
",
            "",
        )
    }

    /// What such a run waits for: GitHub drops one that waits when another
    /// comes, and that must be no push.
    pub(super) const fn group(&self) -> &'static str {
        self.or("github.event.schedule || ", "")
    }

    /// The steps that get Go.
    pub(super) const fn toolchain(&self) -> &'static str {
        self.or(
            "      - uses: actions/setup-go@v7
        with:
          go-version-file: go.mod
",
            "",
        )
    }

    /// When the usual build does not run.
    pub(super) const fn unless(&self) -> &'static str {
        self.or("github.event_name != 'schedule' && ", "")
    }

    /// The jobs that `deploy` waits for.
    pub(super) const fn needs(&self) -> &'static str {
        self.or("[build, fixes]", "build")
    }

    /// When `deploy` runs.
    pub(super) const fn condition(&self) -> &'static str {
        self.or(
            ">-
      !cancelled() && (needs.fixes.outputs.turn && needs.fixes.result == 'success' ||
      needs.build.result == 'success' && (github.event_name == 'push' ||
      github.event.pull_request.head.repo.id == github.event.repository.id))",
            "github.event_name == 'push' || \
             github.event.pull_request.head.repo.id == github.event.repository.id",
        )
    }

    /// The step that deploys what was built again, and how the one begins that
    /// deploys all else.
    pub(super) fn deploys(&self) -> String {
        let Some(InGo {
            app, publishing, ..
        }) = &self.0
        else {
            return "      - run: ".to_owned();
        };
        let (who, option) = match publishing {
            Publishing::Live => ("Some people get it first.", "--gradual"),
            Publishing::Candidate => ("A controller makes it live.", "--preview"),
        };
        format!(
            r#"      # {who} It is refused if something newer went live meanwhile.
      - if: needs.fixes.outputs.turn
        run: oleaph deploy {app} {option} --after "$TURN"
        env:
          TURN: ${{{{ needs.fixes.outputs.turn }}}}
      - if: ${{{{ !needs.fixes.outputs.turn }}}}
        run: "#
        )
    }

    /// The job that builds what is live again, and the one that has the branch
    /// follow.
    pub(super) fn job(&self) -> String {
        let Some(InGo { app, build, .. }) = &self.0 else {
            return String::new();
        };
        // As a string of the shell, so that no line of it ends the step's.
        let build = Value::String((*build).to_owned());
        format!(
            r#"  # An app has Go's standard library in it, so it is built again to get a fix of that:
  # the commit that is live, with the latest patch release of oleaph-go. Nothing else
  # changes. `security-updates = "manual"` in oleaph.toml leaves that to you.
  fixes:
    if: github.event_name == 'schedule'
    runs-on: ubuntu-latest
    outputs:
      turn: ${{{{ steps.build.outputs.turn }}}}
    steps:
      - run: {INSTALLS}
      - uses: actions/checkout@v6
        with:
          fetch-depth: 0
      - uses: actions/setup-go@v7
        with:
          go-version-file: go.mod
      - id: live
        run: oleaph deploy {app} --live >> "$GITHUB_OUTPUT"
      - id: look
        if: steps.live.outputs.commit
        run: |
          # The node says which commit is live: it has to be one of this branch.
          git merge-base --is-ancestor "$COMMIT" HEAD
          git checkout --quiet --detach "$COMMIT"
          go get {SDK}@patch
          go mod tidy
          version="$(go list -m -f '{{{{.Version}}}}' {SDK})"
          if [ "$version" != "$SDK" ]; then echo "later=$version" >> "$GITHUB_OUTPUT"; fi
        env:
          COMMIT: ${{{{ steps.live.outputs.commit }}}}
          SDK: ${{{{ steps.live.outputs.sdk }}}}
      - if: steps.look.outputs.later
        run: go test ./...
      - if: steps.look.outputs.later
        run: {build}
      - if: steps.look.outputs.later
        uses: actions/upload-artifact@v6
        with:
          name: built
          path: {BUILT}
      - if: steps.look.outputs.later
        run: |
          git checkout --quiet --force "$GITHUB_SHA"
          go get {SDK}@patch
          go mod tidy
          git diff -- go.mod go.sum > "$RUNNER_TEMP/go.diff"
      - if: steps.look.outputs.later
        uses: actions/upload-artifact@v6
        with:
          name: go.diff
          path: ${{{{ runner.temp }}}}/go.diff
      - id: build
        if: steps.look.outputs.later
        run: echo "turn=$TURN" >> "$GITHUB_OUTPUT"
        env:
          TURN: ${{{{ steps.live.outputs.turn }}}}
  # Opens a pull request that has the branch use that release too, as the next push
  # would go back to the one before.
  follow:
    needs: [fixes, deploy]
    if: ${{{{ !cancelled() && needs.deploy.result == 'success' && needs.fixes.outputs.turn }}}}
    runs-on: ubuntu-latest
    permissions:
      contents: write
      pull-requests: write
    steps:
      - uses: actions/checkout@v6
      - uses: actions/download-artifact@v7
        with:
          name: go.diff
          path: ${{{{ runner.temp }}}}
      - run: |
          if [ ! -s "$RUNNER_TEMP/go.diff" ]; then exit; fi
          git apply --include=go.mod --include=go.sum "$RUNNER_TEMP/go.diff"
          branch=oleaph-{app}-fixes
          if git fetch --quiet origin "$branch" && git diff --quiet FETCH_HEAD -- go.mod go.sum; then exit; fi
          git config user.name "github-actions[bot]"
          git config user.email "41898282+github-actions[bot]@users.noreply.github.com"
          title="Build {app} with an oleaph-go that has fixes of Go"
          git commit --quiet --message "$title" -- go.mod go.sum
          git push --quiet --force origin "HEAD:refs/heads/$branch"
          if [ "$(gh pr list --head "$branch" --json number --jq length)" = 0 ]; then
            gh pr create --head "$branch" --title "$title" --body "The live version was built again with it, and deployed. Merge this, so that the next push keeps it." ||
              echo "::warning::Open a pull request of the branch $branch yourself: the settings of the repository let no workflow do it"
          fi
        env:
          GH_TOKEN: ${{{{ github.token }}}}
"#
        )
    }
}
