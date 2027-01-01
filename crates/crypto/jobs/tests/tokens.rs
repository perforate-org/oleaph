//! Tokens as GitHub and GitLab give them, signed with a key made here.

#![expect(
    clippy::unwrap_used,
    clippy::unwrap_in_result,
    reason = "test code: a failure should panic with context"
)]

use std::pin::pin;
use std::sync::LazyLock;
use std::task::{Context, Poll, Waker};

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use aws_lc_rs::signature::{KeyPair as _, RSA_PKCS1_SHA256};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use oleaph_jobs::{
    Grant, Incomplete, Issuer, Job, Keyring, Malformed, Origin, Protection, Publisher, Refused,
    Right, Service, ServiceKey, Source, Token, Trigger, Untold, Untrusted, Unvouched, Vouched,
};
use proptest::prelude::{any, proptest};
use serde_json::{Value, json};

static PAIR: LazyLock<KeyPair> = LazyLock::new(|| KeyPair::generate(KeySize::Rsa2048).unwrap());

const HEADER: &str = r#"{"typ":"JWT","alg":"RS256","kid":"one"}"#;

fn key(id: &str) -> ServiceKey {
    // An `RSAPublicKey` of RFC 8017 ends in the modulus, then the exponent
    // 65537 with its own tag and length.
    let der = PAIR.public_key().as_ref();
    let rest = der.strip_suffix(&[2, 3, 1, 0, 1]).unwrap();
    let modulus = rest.last_chunk::<256>().unwrap();
    ServiceKey::new(id.to_owned(), modulus.to_vec()).unwrap()
}

fn signed(header: &str, claims: &str) -> String {
    let message = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header),
        URL_SAFE_NO_PAD.encode(claims)
    );
    let mut signature = vec![0; PAIR.public_modulus_len()];
    PAIR.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        message.as_bytes(),
        &mut signature,
    )
    .unwrap();
    format!("{message}.{}", URL_SAFE_NO_PAD.encode(signature))
}

fn gitlab() -> Issuer {
    Issuer::new("https://gitlab.example.com", Service::GitLab).unwrap()
}

/// What `issuer` vouches for by a token with these claims.
fn check(issuer: &Issuer, claims: &str) -> Result<Vouched, Untrusted> {
    Token::read(&signed(HEADER, claims))
        .unwrap()
        .check(issuer, &key("one"))
}

/// The claims of GitHub's own example, with the numbers it now adds.
fn of_github() -> Value {
    json!({
        "jti": "example-id",
        "sub": "repo:octo-org/octo-repo:environment:prod",
        "environment": "prod",
        "aud": "what the job asks for",
        "ref": "refs/heads/main",
        "sha": "example-sha",
        "repository": "octo-org/octo-repo",
        "repository_owner": "octo-org",
        "actor_id": "12",
        "repository_visibility": "private",
        "repository_id": "74",
        "repository_owner_id": "65",
        "run_id": "9001",
        "run_number": "10",
        "run_attempt": "2",
        "runner_environment": "github-hosted",
        "actor": "octocat",
        "workflow": "example-workflow",
        "head_ref": "",
        "base_ref": "",
        "event_name": "push",
        "ref_type": "branch",
        "workflow_ref": "octo-org/octo-repo/.github/workflows/deploy.yml@refs/heads/main",
        "iss": "https://token.actions.githubusercontent.com",
        "nbf": 1_632_492_967,
        "exp": 1_632_493_867,
        "iat": 1_632_493_567,
    })
}

/// The claims of GitLab's own example, with those added since.
fn of_gitlab() -> Value {
    json!({
        "namespace_id": "72",
        "namespace_path": "my-group",
        "project_id": "20",
        "project_path": "my-group/my-project",
        "job_project_id": "20",
        "user_id": "1",
        "user_login": "sample-user",
        "user_email": "sample-user@example.com",
        "user_identities": [{"provider": "github", "extern_uid": "2435223452345"}],
        "pipeline_id": "574",
        "pipeline_source": "push",
        "job_id": "302",
        "ref": "main",
        "ref_type": "branch",
        "ref_path": "refs/heads/main",
        "ref_protected": "true",
        "runner_id": 1,
        "runner_environment": "self-hosted",
        "sha": "714a629c0b401fdce83e847fc9589983fc6f46bc",
        "project_visibility": "public",
        "ci_config_ref_uri": "gitlab.example.com/my-group/my-project//.gitlab-ci.yml@refs/heads/main",
        "jti": "235b3a54-b797-45c7-ae9a-f72d7bc6ef5b",
        "iss": "https://gitlab.example.com",
        "iat": 1_681_395_193,
        "nbf": 1_681_395_188,
        "exp": 1_681_398_793,
        "sub": "project_path:my-group/my-project:ref_type:branch:ref:main",
        "aud": "what the job asks for",
    })
}

/// `claims` with `changes` in place of what they had, or without what is
/// null in them.
fn but(mut claims: Value, changes: &Value) -> String {
    let map = claims.as_object_mut().unwrap();
    for (name, value) in changes.as_object().unwrap() {
        if value.is_null() {
            let _was = map.remove(name);
        } else {
            let _was = map.insert(name.clone(), value.clone());
        }
    }
    claims.to_string()
}

fn on_github(changes: &Value) -> Result<Vouched, Untrusted> {
    check(&Issuer::github(), &but(of_github(), changes))
}

fn on_gitlab(changes: &Value) -> Result<Vouched, Untrusted> {
    check(&gitlab(), &but(of_gitlab(), changes))
}

fn github_job(changes: &Value) -> Result<Job, Untrusted> {
    on_github(changes).map(|vouched| vouched.job().unwrap().clone())
}

fn gitlab_job(changes: &Value) -> Result<Job, Untrusted> {
    on_gitlab(changes).map(|vouched| vouched.job().unwrap().clone())
}

fn branch(name: &str) -> Trigger {
    Trigger::Branch(name.to_owned())
}

#[test]
fn github_vouches_for_a_job() {
    let vouched = check(&Issuer::github(), &of_github().to_string()).unwrap();
    assert_eq!(vouched.id(), "example-id");
    assert_eq!(vouched.audience(), "what the job asks for");
    assert_eq!(
        (vouched.issued(), vouched.until()),
        (1_632_493_567, 1_632_493_867)
    );
    let job = vouched.job().unwrap();
    assert_eq!((job.repository().id(), job.repository().owner()), (74, 65));
    assert_eq!(job.repository().name(), "octo-org/octo-repo");
    assert_eq!(job.workflow(), ".github/workflows/deploy.yml");
    assert_eq!(job.trigger(), &branch("main"));
    assert_eq!(job.protection(), Protection::Unstated);
    assert_eq!(job.environment(), Some("prod"));
    assert_eq!(job.commit(), "example-sha");
    assert_eq!((job.run(), job.actor()), (9001, 12));
    assert_eq!(
        Origin::of(&vouched).to_string(),
        "github https://token.actions.githubusercontent.com 74 octo-org/octo-repo \
         branch:main example-sha 9001 12"
    );
}

#[test]
fn gitlab_vouches_for_a_job() {
    let vouched = check(&gitlab(), &of_gitlab().to_string()).unwrap();
    let job = vouched.job().unwrap();
    assert_eq!((job.repository().id(), job.repository().owner()), (20, 72));
    assert_eq!(job.repository().name(), "my-group/my-project");
    assert_eq!(job.workflow(), ".gitlab-ci.yml");
    assert_eq!(job.trigger(), &branch("main"));
    assert_eq!(job.protection(), Protection::Protected);
    assert_eq!(job.environment(), None);
    assert_eq!(job.commit(), "714a629c0b401fdce83e847fc9589983fc6f46bc");
    assert_eq!((job.run(), job.actor()), (574, 1));
    let origin = Origin::of(&vouched).to_string();
    assert_eq!(
        origin,
        "gitlab https://gitlab.example.com 20 my-group/my-project branch:main \
         714a629c0b401fdce83e847fc9589983fc6f46bc 574 1",
        "and nothing of who that is"
    );
}

#[test]
fn a_token_holds_from_one_moment_until_another() {
    let vouched = check(&Issuer::github(), &of_github().to_string()).unwrap();
    for (now, holds) in [
        (1_632_492_966, false),
        (1_632_492_967, true),
        (1_632_493_866, true),
        (1_632_493_867, false),
    ] {
        assert_eq!(vouched.holds_at(now), holds, "{now}");
    }
    let said = (vouched.from(), vouched.issued(), vouched.until());
    assert_eq!(said, (1_632_492_967, 1_632_493_567, 1_632_493_867));
}

#[test]
fn only_the_key_it_names_vouches_for_it() {
    let text = signed(HEADER, &of_github().to_string());
    let token = Token::read(&text).unwrap();
    assert_eq!(token.key_id(), "one");
    assert_eq!(
        token.check(&Issuer::github(), &key("two")),
        Err(Untrusted::OtherKey)
    );
    let other = ServiceKey::new("one".to_owned(), vec![0xff; 256]).unwrap();
    assert_eq!(
        token.check(&Issuer::github(), &other),
        Err(Untrusted::Forged)
    );

    let (message, signature) = text.rsplit_once('.').unwrap();
    let (header, _claims) = message.split_once('.').unwrap();
    let claims = but(of_github(), &json!({"repository_id": "75"}));
    let changed = format!("{header}.{}.{signature}", URL_SAFE_NO_PAD.encode(claims));
    assert_eq!(
        Token::read(&changed)
            .unwrap()
            .check(&Issuer::github(), &key("one")),
        Err(Untrusted::Forged)
    );
}

#[test]
fn a_header_asks_for_nothing_else() {
    let claims = of_github().to_string();
    for header in [
        r#"{"alg":"none","kid":"one"}"#,
        r#"{"alg":"HS256","kid":"one"}"#,
        r#"{"alg":"rs256","kid":"one"}"#,
        r#"{"alg":"RS256"}"#,
        r#"{"alg":"RS256","kid":"one","kid":"two"}"#,
        r#"{"alg":"RS256","kid":"one","crit":["exp"]}"#,
        "",
    ] {
        assert_eq!(
            Token::read(&signed(header, &claims)),
            Err(Malformed::Scheme),
            "{header}"
        );
    }
}

#[test]
fn a_token_has_one_spelling() {
    let text = signed(HEADER, &of_github().to_string());
    let (message, _signature) = text.rsplit_once('.').unwrap();
    for other in [
        String::new(),
        "..+".to_owned(),
        "a".to_owned(),
        "a.b".to_owned(),
        message.to_owned(),
        format!("{text}="),
        format!("{text}.a"),
        format!(" {text}"),
        // `AB` ends in bits that no byte has.
        format!("{message}.AB"),
    ] {
        assert_eq!(Token::read(&other), Err(Malformed::NoToken), "{other}");
    }
}

#[test]
fn a_token_is_no_longer_than_it_needs() {
    // Three characters of base64url hold two bytes here: 16 KiB is reached
    // exactly by the last part.
    let head = format!("{}.AA.", URL_SAFE_NO_PAD.encode(HEADER));
    let of = |long: usize| format!("{head}{}", "A".repeat(long - head.len()));
    let longest = (0..4)
        .map(|less| of(16 * 1024 - less))
        .find(|text| Token::read(text).is_ok());
    assert!(longest.is_some(), "the longest reads");
    assert_eq!(Token::read(&of(16 * 1024 + 1)), Err(Malformed::TooLong));
    assert_ne!(Token::read(&of(16 * 1024)), Err(Malformed::TooLong));
}

#[test]
fn a_token_says_each_thing_once() {
    let once = of_github().to_string();
    for (twice, why) in [
        (r#"{"aud":"another","#, Untrusted::Claims),
        (r#"{"exp":9999999999,"#, Untrusted::Claims),
        (r#"{"repository_id":"75","#, Untrusted::Job(Untold::Unclear)),
    ] {
        let claims = once.replacen('{', twice, 1);
        assert_eq!(check(&Issuer::github(), &claims), Err(why), "{twice}");
    }
}

#[test]
fn a_token_says_what_every_token_does() {
    for changes in [
        json!({"aud": null}),
        json!({"aud": ["what the job asks for", "another"]}),
        json!({"jti": ""}),
        json!({"jti": "a".repeat(129)}),
        json!({"exp": "1632493867"}),
        json!({"exp": 1.5}),
        json!({"nbf": -1}),
    ] {
        assert_eq!(github_job(&changes), Err(Untrusted::Claims), "{changes}");
    }
    assert!(
        github_job(&json!({"jti": "a".repeat(128)})).is_ok(),
        "the longest id"
    );
    assert_eq!(
        github_job(&json!({"iss": "https://gitlab.example.com"})),
        Err(Untrusted::OtherIssuer)
    );
}

#[test]
fn github_tells_whose_code_runs() {
    let on = |event: &str, reference: &str| {
        github_job(&json!({
            "event_name": event,
            "ref": reference,
            "workflow_ref": format!("octo-org/octo-repo/.github/workflows/deploy.yml@{reference}"),
        }))
        .map(|job| job.trigger().clone())
    };
    assert_eq!(on("workflow_dispatch", "refs/heads/a@b"), Ok(branch("a@b")));
    assert_eq!(
        on("release", "refs/tags/v1"),
        Ok(Trigger::Tag("v1".to_owned()))
    );
    assert_eq!(
        on("pull_request", "refs/pull/12/merge"),
        Ok(Trigger::PullRequest(Some(12)))
    );
    for (event, reference) in [
        ("push", "refs/pull/12/merge"),
        ("pull_request", "refs/tags/v1"),
        ("pull_request", "refs/pull/x/merge"),
        ("pull_request", "refs/pull/12/head"),
    ] {
        assert_eq!(
            on(event, reference),
            Err(Untrusted::Job(Untold::Unclear)),
            "{event} {reference}"
        );
    }
    for event in [
        "pull_request_target",
        "issue_comment",
        "workflow_run",
        "dynamic",
        "",
    ] {
        assert_eq!(
            on(event, "refs/heads/main"),
            Err(Untrusted::Job(Untold::Event)),
            "{event}"
        );
    }
}

#[test]
fn github_tells_all_of_a_job() {
    for changes in [
        json!({"repository_id": null}),
        json!({"repository_id": 74}),
        json!({"repository_id": "074"}),
        json!({"repository_owner_id": ""}),
        json!({"run_id": "x"}),
        json!({"actor_id": "x"}),
        json!({"repository": "octo-org/other"}),
        json!({"repository": "octo-org/octo"}),
        json!({"workflow_ref": "octo-org/octo-repo/.github/workflows/deploy.yml@refs/heads/other"}),
        json!({"workflow_ref": "octo-org/octo-repo/.github/workflows/deploy.ymlrefs/heads/main"}),
    ] {
        assert_eq!(
            github_job(&changes),
            Err(Untrusted::Job(Untold::Unclear)),
            "{changes}"
        );
    }
}

#[test]
fn gitlab_tells_whose_code_runs() {
    let from = |source: &str| gitlab_job(&json!({"pipeline_source": source}));
    for source in ["web", "schedule"] {
        assert_eq!(from(source).unwrap().trigger(), &branch("main"), "{source}");
    }
    assert_eq!(
        from("merge_request_event").unwrap().trigger(),
        &Trigger::PullRequest(None)
    );
    for source in ["trigger", "pipeline", "api", "chat", ""] {
        assert_eq!(from(source), Err(Untrusted::Job(Untold::Event)), "{source}");
    }
    assert_eq!(
        gitlab_job(&json!({"ref_path": "refs/tags/v1"}))
            .unwrap()
            .trigger(),
        &Trigger::Tag("v1".to_owned())
    );
    assert_eq!(
        gitlab_job(&json!({"ref_protected": "false"}))
            .unwrap()
            .protection(),
        Protection::Open
    );
}

#[test]
fn gitlab_tells_all_of_a_job() {
    for changes in [
        // A merge request from another project, which runs in this one.
        json!({"project_id": "21", "pipeline_source": "merge_request_event"}),
        json!({"job_project_id": "21"}),
        json!({"job_project_id": null}),
        json!({"namespace_id": "x"}),
        json!({"pipeline_id": "x"}),
        json!({"user_id": "x"}),
        json!({"ref_path": "main"}),
        json!({"ref_protected": "yes"}),
        json!({"ci_config_ref_uri": null}),
        json!({"ci_config_ref_uri": "gitlab.example.com/my-group/my-project//.gitlab-ci.yml"}),
        json!({"ci_config_ref_uri": ".gitlab-ci.yml@refs/heads/main"}),
        // Another project's file.
        json!({"ci_config_ref_uri": "gitlab.example.com/a/b//.gitlab-ci.yml@refs/heads/main"}),
        json!({"ci_config_ref_uri": "gitlab.example.com/of-my-group/my-project//.gitlab-ci.yml@refs/heads/main"}),
    ] {
        assert_eq!(
            gitlab_job(&changes),
            Err(Untrusted::Job(Untold::Unclear)),
            "{changes}"
        );
    }
}

/// A file named after another and a reference is not that other one.
#[test]
fn gitlab_tells_a_file_from_one_of_a_longer_name() {
    let job = gitlab_job(&json!({
        "ci_config_ref_uri": "gitlab.example.com/my-group/my-project//.gitlab-ci.yml@refs/x@refs/heads/main",
    }));
    assert_eq!(job.unwrap().workflow(), ".gitlab-ci.yml@refs/x");
}

fn publisher(grant: Grant) -> Publisher {
    let workflow = ".github/workflows/deploy.yml".to_owned();
    Publisher::new(Issuer::github(), 74, 65, workflow, grant).unwrap()
}

/// What of the three rights a job has with `grant`.
fn rights(grant: Grant, job: &Vouched) -> [Result<(), Refused>; 3] {
    let publisher = publisher(grant);
    [Right::PullRequest(12), Right::Candidate, Right::Live]
        .map(|right| publisher.admits(job, right))
}

fn of_tag() -> Vouched {
    on_github(&json!({
        "ref": "refs/tags/v1",
        "workflow_ref": "octo-org/octo-repo/.github/workflows/deploy.yml@refs/tags/v1",
    }))
    .unwrap()
}

fn of_pull_request() -> Vouched {
    on_github(&json!({
        "event_name": "pull_request",
        "ref": "refs/pull/12/merge",
        "workflow_ref": "octo-org/octo-repo/.github/workflows/deploy.yml@refs/pull/12/merge",
    }))
    .unwrap()
}

#[test]
fn a_publisher_has_the_rights_it_was_given() {
    let job = on_github(&json!({})).unwrap();
    let main = || Source::Branch("main".to_owned());
    let no = Err(Refused::Right);
    assert_eq!(rights(Grant::Candidates(main()), &job), [no, Ok(()), no]);
    assert_eq!(rights(Grant::Live(main()), &job), [no, Ok(()), Ok(())]);
    assert_eq!(
        rights(Grant::PullRequests, &of_pull_request()),
        [Ok(()), no, no]
    );
    let pulls = publisher(Grant::PullRequests);
    assert_eq!(pulls.admits(&of_pull_request(), Right::Closing(12)), Ok(()));
    for other in [Right::PullRequest(13), Right::Closing(13)] {
        let refused = pulls.admits(&of_pull_request(), other);
        assert_eq!(refused, Err(Refused::PullRequest));
    }
    let live = publisher(Grant::Live(main())).admits(&job, Right::Closing(12));
    assert_eq!(live, no);
}

/// GitHub gives the branch that a pull request was merged into for the ref of
/// the job that this starts, and no number.
#[test]
fn a_merged_pull_request_may_only_be_closed() {
    let of = |reference: &str| on_github(&json!({"event_name": "pull_request", "ref": reference}));
    let merged = of("refs/heads/main").unwrap();
    let trigger = Trigger::Merged("main".to_owned());
    assert_eq!(merged.job().unwrap().trigger(), &trigger);
    let pulls = publisher(Grant::PullRequests);
    assert_eq!(pulls.admits(&merged, Right::Closing(12)), Ok(()));
    let puts = pulls.admits(&merged, Right::PullRequest(12));
    assert_eq!(puts, Err(Refused::PullRequest));
    let main = Source::Branch("main".to_owned());
    for right in [Right::Live, Right::Candidate, Right::Closing(12)] {
        let refused = publisher(Grant::Live(main.clone())).admits(&merged, right);
        assert!(refused.is_err(), "{right:?}");
    }
}

#[test]
fn a_publisher_is_for_some_code() {
    let main = on_github(&json!({})).unwrap();
    let (tag, pull) = (of_tag(), of_pull_request());
    let environment = |name: &str| Grant::Live(Source::Environment(name.to_owned()));
    for (grant, [of_main, of_tag, of_pull]) in [
        (Grant::PullRequests, [false, false, true]),
        (
            Grant::Live(Source::Branch("main".to_owned())),
            [true, false, false],
        ),
        (Grant::Live(Source::Branch("other".to_owned())), [false; 3]),
        (Grant::Live(Source::Tags), [false, true, false]),
        // A pull request's job can name an environment as well.
        (environment("prod"), [true, true, false]),
        (environment("test"), [false; 3]),
    ] {
        for (job, is) in [(&main, of_main), (&tag, of_tag), (&pull, of_pull)] {
            let refused = rights(grant.clone(), job) == [Err(Refused::Source); 3];
            assert_eq!(!refused, is, "{grant:?} {:?}", job.job().unwrap().trigger());
        }
    }
}

/// GitHub's one key, if it is in reach.
struct Ring(Option<ServiceKey>);

impl Keyring for Ring {
    type Error = &'static str;

    async fn key(&self, issuer: &Issuer, id: &str) -> Result<Option<ServiceKey>, &'static str> {
        assert_eq!(issuer, &Issuer::github(), "the publisher's");
        let key = self.0.clone().ok_or("out of reach")?;
        Ok(Some(key).filter(|key| key.id() == id))
    }
}

#[test]
fn a_publisher_s_service_vouches_by_its_own_keys() {
    let publisher = publisher(Grant::Live(Source::Tags));
    let vouched = |claims: &Value, ring| {
        let token = Token::read(&signed(HEADER, &claims.to_string())).unwrap();
        let ring = Ring(ring);
        let asked = pin!(publisher.vouched(&token, &ring, None));
        // Nothing keeps the ring waiting.
        match asked.poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(vouched) => vouched,
            Poll::Pending => panic!("it waits"),
        }
    };
    let told = vouched(&of_github(), Some(key("one"))).unwrap();
    assert_eq!(told.job().unwrap().repository().id(), 74);
    for (claims, ring, why) in [
        (of_github(), None, Unvouched::Unlisted("out of reach")),
        (of_github(), Some(key("two")), Unvouched::Unnamed),
        (of_gitlab(), Some(key("one")), Untrusted::OtherIssuer.into()),
    ] {
        assert_eq!(vouched(&claims, ring), Err(why), "{why}");
    }
}

#[test]
fn a_publisher_is_one_workflow_of_one_repository() {
    let on_main = Grant::Live(Source::Branch("main".to_owned()));
    let publisher = publisher(on_main);
    let ask = |changes: &Value| publisher.admits(&on_github(changes).unwrap(), Right::Live);
    let elsewhere = on_gitlab(&json!({})).unwrap();
    assert_eq!(
        publisher.admits(&elsewhere, Right::Live),
        Err(Refused::Issuer)
    );
    for changes in [
        json!({"repository_id": "75"}),
        json!({"repository_owner_id": "66"}),
    ] {
        assert_eq!(ask(&changes), Err(Refused::Repository), "{changes}");
    }
    let other = json!({
        "workflow_ref": "octo-org/octo-repo/.github/workflows/test.yml@refs/heads/main",
    });
    assert_eq!(ask(&other), Err(Refused::Workflow));
    // A new name changes nothing.
    let renamed = json!({
        "repository": "octo-org/new",
        "workflow_ref": "octo-org/new/.github/workflows/deploy.yml@refs/heads/main",
    });
    assert_eq!(ask(&renamed), Ok(()));
}

#[test]
fn only_what_is_protected_goes_live() {
    let grant = Grant::Live(Source::Branch("main".to_owned()));
    let publisher = Publisher::new(gitlab(), 20, 72, ".gitlab-ci.yml".to_owned(), grant).unwrap();
    for (protected, live) in [("true", Ok(())), ("false", Err(Refused::Unprotected))] {
        let job = on_gitlab(&json!({"ref_protected": protected})).unwrap();
        assert_eq!(publisher.admits(&job, Right::Live), live);
        assert_eq!(publisher.admits(&job, Right::Candidate), Ok(()));
    }
}

/// Whoever keeps tokens apart by these tells one of each service, and each id,
/// from every other.
#[test]
fn a_token_has_a_fingerprint_of_its_own() {
    let of = |vouched: Result<Vouched, Untrusted>| vouched.unwrap().fingerprint();
    let one = of(on_github(&json!({"jti": "one"})));
    assert_eq!(of(on_github(&json!({"jti": "one", "aud": "more"}))), one);
    assert_ne!(of(on_github(&json!({"jti": "two"}))), one);
    assert_ne!(of(on_gitlab(&json!({"jti": "one"}))), one);
}

/// GitLab does not say which merge request a job is of.
#[test]
fn a_job_s_word_is_taken_for_its_merge_request() {
    let grant = Grant::PullRequests;
    let publisher = Publisher::new(gitlab(), 20, 72, ".gitlab-ci.yml".to_owned(), grant).unwrap();
    let job = on_gitlab(&json!({"pipeline_source": "merge_request_event"})).unwrap();
    assert_eq!(publisher.admits(&job, Right::PullRequest(5)), Ok(()));
}

#[test]
fn a_publisher_names_what_it_is_for() {
    let of = |workflow: &str, grant| {
        Publisher::new(Issuer::github(), 74, 65, workflow.to_owned(), grant)
    };
    for (workflow, grant) in [
        ("", Grant::PullRequests),
        ("a.yml", Grant::Live(Source::Branch(String::new()))),
        (
            "a.yml",
            Grant::Candidates(Source::Environment(String::new())),
        ),
    ] {
        assert!(matches!(of(workflow, grant), Err(Incomplete { .. })));
    }
    assert!(of("a.yml", Grant::Candidates(Source::Tags)).is_ok());
}

proptest! {
    /// Whatever comes is read or refused, and what is read is what was signed.
    #[test]
    fn any_text_is_read_or_refused(text in "[A-Za-z0-9_.=-]{0,200}|\\PC{0,60}") {
        if let Ok(token) = Token::read(&text) {
            assert!(token.check(&Issuer::github(), &key(token.key_id())).is_err(), "{text}");
        }
    }

    /// Whatever a service signs is told or refused.
    #[test]
    fn any_claims_are_told_or_refused(
        name in "(ref|repository|workflow_ref|event_name|iss|exp|sha|ref_path|ci_config_ref_uri|project_id)",
        text in "\\PC{0,40}",
        of_hub in any::<proptest::sample::Index>(),
    ) {
        let changes = json!({ name: text });
        let _told = match of_hub.index(2) {
            0 => github_job(&changes),
            _ => gitlab_job(&changes),
        };
    }

    /// Whatever a list of keys says is read or refused.
    #[test]
    fn any_list_of_keys_is_read_or_refused(json in proptest::collection::vec(any::<u8>(), 0..200)) {
        let _read = ServiceKey::read_list(&json);
    }
}
