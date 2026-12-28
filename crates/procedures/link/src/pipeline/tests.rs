use super::*;

const GITHUB: &str = include_str!("tests/github.yml");
const GITLAB_S: &str = include_str!("tests/gitlab.yml");

/// The jobs of the repository at `url` that deploy the shop.
fn pipeline(url: &str, publishing: Publishing) -> Pipeline {
    let facts = Facts {
        repository: 1,
        owner: 2,
        branch: None,
    };
    let build = r#"npm ci && npm run "build""#.to_owned();
    let branch = ("main".parse().unwrap(), publishing);
    let repository = url.parse().unwrap();
    Pipeline::new("shop".parse().unwrap(), (repository, facts), branch, build)
}

/// How its publishers read.
fn publishers(pipeline: &Pipeline) -> [String; 2] {
    pipeline
        .publishers()
        .unwrap()
        .map(|publisher| publisher.to_string())
}

#[test]
fn github_runs_a_file_of_the_app_s_own() {
    let shop = pipeline("https://github.com/octocat/shop", Publishing::Live);
    let path = ".github/workflows/oleaph-shop.yml";
    let jobs = shop.jobs();
    assert_eq!((jobs.path.as_str(), jobs.text.as_str()), (path, GITHUB));
    assert_eq!(shop.include(), None);
    let who = format!("github https://token.actions.githubusercontent.com 1 2 {path}");
    let both = [format!("{who} live branch:main"), format!("{who} pr")];
    assert_eq!(publishers(&shop), both);
}

#[test]
fn gitlab_runs_what_its_one_file_includes() {
    let shop = pipeline("https://gitlab.example/g/shop", Publishing::Live);
    let jobs = shop.jobs();
    let path = ".gitlab/oleaph-shop.yml";
    assert_eq!((jobs.path.as_str(), jobs.text.as_str()), (path, GITLAB_S));
    let include = shop.include().unwrap();
    assert_eq!(include.path, ".gitlab-ci.yml");
    assert_eq!(
        include.text,
        "include:\n  - local: .gitlab/oleaph-shop.yml\n"
    );
    let who = "gitlab https://gitlab.example 1 2 .gitlab-ci.yml";
    let both = [format!("{who} live branch:main"), format!("{who} pr")];
    assert_eq!(publishers(&shop), both);
}

#[test]
fn a_candidate_waits_for_a_controller() {
    let github = pipeline("https://github.com/octocat/shop", Publishing::Candidate);
    let asks = "format('--pr {0}', github.event.number) || '--preview' }}";
    assert!(github.jobs().text.contains(asks));
    let gitlab = pipeline("https://gitlab.example/g/shop", Publishing::Candidate);
    let tells = "OLEAPH_OPTIONS: \"--preview\"";
    assert!(gitlab.jobs().text.contains(tells));
    for shop in [github, gitlab] {
        let [branch, pulls] = publishers(&shop);
        assert!(branch.ends_with(" candidate branch:main"), "{branch}");
        assert!(pulls.ends_with(" pr"), "{pulls}");
    }
}

#[test]
fn a_branch_is_one_that_needs_no_quotes() {
    for name in ["main", "release/1.0", "a_b-c"] {
        assert_eq!(name.parse::<Branch>(), Ok(Branch(name.to_owned())));
    }
    for name in ["", "-main", "a b", "a\"b", "a$b", "${{ secrets }}"] {
        assert_eq!(name.parse::<Branch>(), Err(NotPlain), "{name}");
    }
}
