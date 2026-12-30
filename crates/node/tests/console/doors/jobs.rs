//! A GitLab of one's own, whose jobs put versions of apps with the tokens
//! that it signs for them.

use std::io::{BufRead as _, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use aws_lc_rs::signature::{KeyPair as _, RSA_PKCS1_SHA256};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rustls::crypto::aws_lc_rs::default_provider;
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use serde_json::json;

use super::apps::{
    GUEST, WEB_GUEST, answers, built, committee_with, controlled_with, edition_of, http, on_ledger,
};
use super::postgres::certified;
use super::{Console, OLEAPH, ask_for, key_of, once};

/// A GitLab, with the one key it signs its jobs' tokens with.
pub(super) struct GitLab {
    url: String,
    pair: KeyPair,
}

/// Answers the request that comes over `stream`: where the keys of the GitLab
/// at `url` are, their list, `keys`, or what it says of its project, and of the
/// hidden one to the bearer of `secret`.
fn answer(stream: impl Read + Write, url: &str, keys: &str) -> std::io::Result<()> {
    let mut stream = BufReader::new(stream);
    let mut asked = String::new();
    let _first = stream.read_line(&mut asked)?;
    let mut rest = String::from(" ");
    let mut trusted = false;
    while !rest.trim_end_matches(['\r', '\n']).is_empty() {
        rest.clear();
        let _next = stream.read_line(&mut rest)?;
        trusted |= rest.to_lowercase().trim_end() == "authorization: bearer secret";
    }
    let (status, body) = match asked.split(' ').nth(1) {
        Some("/.well-known/openid-configuration") => (
            "200 OK",
            json!({"issuer": url, "jwks_uri": format!("{url}/oauth/discovery/keys")}).to_string(),
        ),
        Some("/oauth/discovery/keys") => ("200 OK", keys.to_owned()),
        Some("/api/v4/projects/my-group%2Fmy-project") => (
            "200 OK",
            json!({"id": 20, "namespace": {"id": 72}, "default_branch": "main"}).to_string(),
        ),
        Some("/api/v4/projects/my-group%2Fhidden") if trusted => (
            "200 OK",
            json!({"id": 21, "namespace": {"id": 72}, "default_branch": "main"}).to_string(),
        ),
        _ => ("404 Not Found", String::new()),
    };
    let stream = stream.get_mut();
    let len = body.len();
    write!(
        stream,
        "HTTP/1.1 {status}\r\ncontent-length: {len}\r\nconnection: close\r\n\r\n{body}"
    )?;
    stream.flush()
}

impl GitLab {
    /// One that shows the certificate in `dir`.
    pub(super) fn run(dir: &Path) -> Self {
        let chain = CertificateDer::from_pem_file(dir.join("cert.pem")).unwrap();
        let key = PrivateKeyDer::from_pem_file(dir.join("key.pem")).unwrap();
        let config = ServerConfig::builder_with_provider(Arc::new(default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![chain], key)
            .unwrap();
        let config = Arc::new(config);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "https://localhost:{}",
            listener.local_addr().unwrap().port()
        );
        let pair = KeyPair::generate(KeySize::Rsa2048).unwrap();
        // An `RSAPublicKey` of RFC 8017 ends in the modulus, then the exponent
        // 65537 with its own tag and length.
        let der = pair.public_key().as_ref();
        let rest = der.strip_suffix(&[2, 3, 1, 0, 1]).unwrap();
        let modulus = URL_SAFE_NO_PAD.encode(rest.last_chunk::<256>().unwrap());
        let listed = json!({
            "kty": "RSA", "alg": "RS256", "use": "sig", "kid": "one", "e": "AQAB", "n": modulus,
        });
        let keys = json!({ "keys": [listed] }).to_string();
        let at = url.clone();
        let _serving = std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let tls = ServerConnection::new(Arc::clone(&config)).unwrap();
                // Whoever does not trust it hangs up.
                let _answered = answer(StreamOwned::new(tls, stream), &at, &keys);
            }
        });
        Self { url, pair }
    }

    /// What it calls itself.
    pub(super) fn url(&self) -> &str {
        &self.url
    }

    /// What it signs for a job that `source` started, on the code `code`, with
    /// the audience `audience`.
    pub(super) fn token(&self, audience: &str, (source, code): (&str, &str)) -> String {
        let claims = json!({
            "namespace_id": "72",
            "project_id": "20",
            "project_path": "my-group/my-project",
            "job_project_id": "20",
            "user_id": "1",
            "pipeline_id": "574",
            "pipeline_source": source,
            "ref_path": code,
            "ref_protected": "true",
            "sha": "714a629c0b401fdce83e847fc9589983fc6f46bc",
            "ci_config_ref_uri":
                format!("localhost/my-group/my-project//.gitlab-ci.yml@{code}"),
            "jti": format!("of {audience}"),
            "iss": self.url,
            // It holds from 2020 until 2100, whatever the node's clock says.
            "iat": 1_577_836_800,
            "nbf": 1_577_836_800,
            "exp": 4_102_444_800_u64,
            "aud": audience,
        });
        let header = json!({"typ": "JWT", "alg": "RS256", "kid": "one"});
        let [header, claims] = [header, claims].map(|it| URL_SAFE_NO_PAD.encode(it.to_string()));
        let message = format!("{header}.{claims}");
        let mut signature = vec![0; self.pair.public_modulus_len()];
        let random = SystemRandom::new();
        let signed = self.pair.sign(
            &RSA_PKCS1_SHA256,
            &random,
            message.as_bytes(),
            &mut signature,
        );
        signed.unwrap();
        format!("{message}.{}", URL_SAFE_NO_PAD.encode(signature))
    }
}

/// What `oleaph` with `args` says in `folder`, and whether it is done, where
/// the job has `token`.
pub(super) fn within(folder: &Path, args: &[&str], token: &str) -> (bool, String) {
    let mut command = Command::new(OLEAPH);
    let command = command.args(args).current_dir(folder);
    let output = command.env("OLEAPH_TOKEN", token).output().unwrap();
    let mut shown = String::from_utf8(output.stdout).unwrap();
    shown.push_str(&String::from_utf8(output.stderr).unwrap());
    (output.status.success(), shown)
}

/// What `oleaph deploy` with `args` says in a job that has `token`, and
/// whether it is done.
fn job(args: &[&str], token: &str) -> (bool, String) {
    within(Path::new("."), &[&["deploy"], args].concat(), token)
}

#[test]
fn a_gitlab_of_ones_own_publishes_an_app_and_shows_its_merge_requests() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let its = tempfile::tempdir().unwrap();
    let _trusting = certified(its.path());
    let gitlab = GitLab::run(its.path());
    let vouching = its.path().join("cert.pem");
    let options = ["--http-publish-ca", vouching.to_str().unwrap()];
    let (mut console, web, _) = controlled_with(&options, dir.path(), afar.path());
    let mut enrol = |right: &str, lines| {
        let publisher = format!("gitlab {} 20 72 .gitlab-ci.yml {right}", gitlab.url);
        let adding = format!("publishers default add site bucket:pages {publisher}");
        let listed = console.ask(&adding, lines);
        let mut numbered = listed.lines().filter_map(|line| line.split_once(' '));
        let added = numbered.find(|(_, said)| said.ends_with(right));
        added.unwrap_or_else(|| panic!("{listed}")).0.to_owned()
    };
    let live = enrol("live branch:main", 1);
    let previews = enrol("pr", 2);

    let folder = tempfile::tempdir().unwrap();
    let script = built(folder.path(), GUEST, "// one");
    let node = format!("http://{web}");
    let from = folder.path().to_str().unwrap();
    let to = |publisher| {
        [
            "site",
            "--to",
            &node,
            "--publisher",
            publisher,
            "--from",
            from,
        ]
    };
    // A job before the one that deploys tells what the token is to be for.
    let audience = |args: &[&str]| {
        let (told, audience) = once("deploy", &[args, &["--audience"]].concat());
        assert!(told, "{audience}");
        audience
    };
    let deploys = |args: &[&str], token: &str, says: &str| {
        let (done, said) = job(args, token);
        assert!(done && said.contains(says), "{said}");
    };
    let pushed = ("push", "refs/heads/main");
    let asked = audience(&to(&live));
    let elsewhere = gitlab.token(&asked, ("push", "refs/heads/other"));
    let (done, why) = job(&to(&live), &elsewhere);
    assert!(!done && why.contains("answered 403"), "{why}");
    deploys(&to(&live), &gitlab.token(&asked, pushed), "files: 1 sent");
    let site = (web.as_str(), "/default/site");
    answers(&mut console, "keep", site, ("echo?arg=a", "a"));
    let kept = console.ask(&format!("get objects/pages/k/{script}"), 1);
    assert!(!kept.starts_with("ok: nothing"), "{kept}");

    let merging = ("merge_request_event", "refs/merge-requests/7/head");
    let shown = [to(&previews).as_slice(), &["--pr", "7"]].concat();
    let closed = [shown.as_slice(), &["--close"]].concat();
    deploys(&shown, &gitlab.token(&audience(&shown), merging), "ok: ");
    let stand_in = (web.as_str(), "/default/site-pr-7");
    answers(&mut console, "keep", stand_in, ("echo?arg=b", "b"));
    deploys(&closed, &gitlab.token(&audience(&closed), merging), "ok: ");
    let mut left = String::new();
    let gone = console.rounds_until("keep", |_| {
        left = http(&web, "GET", "/default/site-pr-7/echo?arg=b", "");
        left.starts_with("HTTP/1.1 404 ")
    });
    assert!(gone, "{left}");
    answers(&mut console, "keep", site, ("echo?arg=a", "a"));

    // What is no app is refused once the node noted its files.
    let broken = its.path().join("broken.wasm");
    std::fs::write(&broken, "none").unwrap();
    let broken = broken.to_str().unwrap();
    let _same = built(folder.path(), broken, "// one");
    let (put, refused) = job(&to(&live), &gitlab.token(&audience(&to(&live)), pushed));
    assert!(!put, "{refused}");
    let noted = format!(
        "get objects/pages/k/versions/site/{}.json",
        edition_of(broken)
    );
    let as_it_was = console.ask(&noted, 1);
    assert!(!as_it_was.starts_with("ok: nothing"), "{as_it_was}");

    // The node tells the next one what the versions kept have.
    let _next = built(folder.path(), GUEST, "// two");
    let deploy = |told| {
        let to = to(&live);
        deploys(&to, &gitlab.token(&audience(&to), pushed), told);
    };
    deploy("told by what changed since older ones: 1");
    // Both put the same body, which came to run once.
    let told = console.ask("history default site", 1);
    let origin = format!(
        "publisher {live} gitlab {} 20 my-group/my-project branch:main \
         714a629c0b401fdce83e847fc9589983fc6f46bc 574 1",
        gitlab.url
    );
    let told = told.trim();
    assert!(
        told.contains("Z live ") && told.ends_with(&origin),
        "{told}"
    );
    // It notes that the space keeps no such version as a job comes once it
    // looked at the registry again.
    let is_noted = console.rounds_until("keep", |console| {
        deploy("");
        console.ask(&noted, 1) != as_it_was
    });
    assert!(is_noted, "the space keeps no such version");
    assert!(console.quit().is_empty(), "nothing more");
}

//= docs/apps.md#link-a-repository
//# No file is written over, and a publisher that is there already is not added
//# again.
#[test]
fn a_linked_repository_deploys_with_no_more_said() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let its = tempfile::tempdir().unwrap();
    let _trusting = certified(its.path());
    let gitlab = GitLab::run(its.path());
    let vouching = its.path().join("cert.pem");
    let vouching = vouching.to_str().unwrap();
    let options = ["--http-publish-ca", vouching];
    let (mut console, web, peer) = controlled_with(&options, dir.path(), afar.path());
    let controls = format!("controllers default {}", key_of(afar.path()));
    drop(ask_for(&mut console, &controls, 1, "ok: "));

    let project = tempfile::tempdir().unwrap();
    let _script = built(&project.path().join("dist/oleaph"), GUEST, "// one");
    let here = |args: &[&str], token: &str| within(project.path(), args, token);
    let node = format!("http://{web}");
    let page = format!("{}/my-group/my-project", gitlab.url);
    let joins = ["--dir", afar.path().to_str().unwrap(), "--peer", &peer];
    let named = ["link", "site", "--to", &node, "--ca", vouching];
    let link = |more: &[&str], says: &str| {
        let (done, said) = here(&[named.as_slice(), &joins, more].concat(), "");
        assert!(said.contains(says), "{said}");
        done
    };
    assert!(!link(&[], "--repository"));
    let nowhere = format!("{}/my-group/other", gitlab.url);
    assert!(!link(&["--repository", &nowhere], "no such repository"));
    let whole = ["--repository", &page, "--bucket", "pages"];
    assert!(link(&whole, "wrote .gitlab-ci.yml"));
    assert!(!link(&whole, "[deploy.site]"));

    let merging = ("merge_request_event", "refs/merge-requests/7/head");
    for (rest, whose) in [
        ([].as_slice(), ("push", "refs/heads/main")),
        (&["--pr", "7"], merging),
    ] {
        let deploy = [["deploy", "site"].as_slice(), rest].concat();
        let (told, audience) = here(&[deploy.as_slice(), &["--audience"]].concat(), "");
        assert!(told, "{audience}");
        let (put, said) = here(&deploy, &gitlab.token(audience.trim(), whose));
        assert!(put && said.contains("ok: "), "{said}");
    }

    // Linked anew, its jobs are the publishers that they were.
    let settings = project.path().join("oleaph.toml");
    let before = std::fs::read(&settings).unwrap();
    std::fs::remove_file(&settings).unwrap();
    assert!(!link(&whole, ".gitlab/oleaph-site.yml: "));
    std::fs::remove_file(project.path().join(".gitlab/oleaph-site.yml")).unwrap();
    assert!(link(&whole, "add this to .gitlab-ci.yml:"));
    assert_eq!(std::fs::read(&settings).unwrap(), before);
    let listed = console.ask("publishers default", 2);
    assert_eq!(listed.lines().count(), 2, "{listed}");
    assert!(console.quit().is_empty(), "nothing more");
}

#[test]
fn a_committee_puts_what_a_job_of_a_gitlab_brings() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let its = tempfile::tempdir().unwrap();
    let _trusting = certified(its.path());
    let gitlab = GitLab::run(its.path());
    let vouching = its.path().join("cert.pem");
    let options = ["--http-publish-ca", vouching.to_str().unwrap()];
    let clients = (afar.path(), afar.path());
    let (mut console, web, charter) = committee_with(&options, dir.path(), clients);
    drop(ask_for(&mut console, "put a plain", 1, "ok at"));
    let publisher = [
        "publishers",
        "add",
        "site",
        "bucket:pages",
        "gitlab",
        &gitlab.url,
        "20",
        "72",
        ".gitlab-ci.yml",
    ];
    let apps = |rest: &[&str]| on_ledger(("apps", afar.path(), &charter), rest);
    let adds = |right: &[&str]| apps(&[publisher.as_slice(), right].concat());
    let (releases, forged) = adds(&["live", "branch:main"]);
    assert!(!releases && forged.contains("quantum computer"), "{forged}");
    let (added, listed) = adds(&["candidate", "branch:main"]);
    assert!(added, "{listed}");
    let number = listed.trim().split(' ').next().unwrap();

    // Only an app that has a live version has candidates.
    let changes = |rest: &[&str]| {
        let (done, said) = apps(rest);
        assert!(done, "{said}");
    };
    changes(&["install", "site", WEB_GUEST]);

    let folder = tempfile::tempdir().unwrap();
    let _script = built(folder.path(), GUEST, "// one");
    let node = format!("http://{web}");
    let from = folder.path().to_str().unwrap();
    let named = ["site", "--space", "ledger", "--to", &node];
    let whose = ["--publisher", number, "--preview", "--from", from];
    let named = [named.as_slice(), &whose].concat();
    let (told, asked) = once("deploy", &[named.as_slice(), &["--audience"]].concat());
    assert!(told, "{asked}");
    let elsewhere = gitlab.token(&asked, ("push", "refs/heads/other"));
    let (put, why) = job(&named, &elsewhere);
    assert!(!put && why.contains("answered 403"), "{why}");
    let token = gitlab.token(&asked, ("push", "refs/heads/main"));
    // The committee looks at the keys of the service in its own time.
    let mut said = String::new();
    let done = console.rounds_within("send", 300, |_| {
        let (came, answer) = job(&named, &token);
        said = answer;
        came || !said.contains("too few members saw the service's key lately")
    });
    assert!(done && said.contains("ok: "), "{said}");
    let edition = edition_of(GUEST).to_string();
    changes(&["switch", "site", &edition]);
    let site = (web.as_str(), "/ledger/site");
    answers(&mut console, "send", site, ("echo?arg=a", "a"));
    assert!(console.quit().is_empty(), "nothing more");
}

//= docs/apps.md#show-a-pull-request
//# Pull requests are shown as in a `cft` space.
#[test]
fn a_committee_shows_the_merge_requests_of_a_linked_repository() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let its = tempfile::tempdir().unwrap();
    let _trusting = certified(its.path());
    let gitlab = GitLab::run(its.path());
    let vouching = its.path().join("cert.pem");
    let vouching = vouching.to_str().unwrap();
    let options = ["--http-publish-ca", vouching];
    let clients = (afar.path(), afar.path());
    let (mut console, web, charter) = committee_with(&options, dir.path(), clients);
    drop(ask_for(&mut console, "put a plain", 1, "ok at"));

    let project = tempfile::tempdir().unwrap();
    let _script = built(&project.path().join("dist/oleaph"), GUEST, "// one");
    let here = |args: &[&str], token: &str| within(project.path(), args, token);
    let node = format!("http://{web}");
    let page = format!("{}/my-group/my-project", gitlab.url);
    let to = ["link", "site", "--to", &node, "--repository", &page];
    let me = afar.path().to_str().unwrap();
    let there = ["--dir", me, "--charter", &charter, "--space", "ledger"];
    let more = ["--ca", vouching, "--bucket", "pages"];
    let (linked, wrote) = here(&[to.as_slice(), &there, &more].concat(), "");
    assert!(linked && wrote.contains("kept to try"), "{wrote}");
    let (_, listed) = on_ledger(("apps", afar.path(), &charter), &["publishers"]);
    for right in ["pr", "candidate branch:main"] {
        let is_there = listed.lines().any(|line| line.ends_with(right));
        assert!(is_there, "{listed}");
    }

    let merging = ("merge_request_event", "refs/merge-requests/7/head");
    let puts = |desk: &mut Console, rest: &[&str]| {
        let deploy = [["deploy", "site", "--pr", "7"].as_slice(), rest].concat();
        let (told, audience) = here(&[deploy.as_slice(), &["--audience"]].concat(), "");
        assert!(told, "{audience}");
        let token = gitlab.token(audience.trim(), merging);
        // The committee looks at the keys of the service in its own time.
        let mut said = String::new();
        let done = desk.rounds_within("send", 300, |_| {
            let (came, answer) = here(&deploy, &token);
            said = answer;
            came || !said.contains("too few members saw the service's key lately")
        });
        assert!(done && said.contains("ok: "), "{said}");
    };
    puts(&mut console, &[]);
    let stand_in = (web.as_str(), "/ledger/site-pr-7");
    answers(&mut console, "send", stand_in, ("echo?arg=b", "b"));
    puts(&mut console, &["--close"]);
    let mut left = String::new();
    let gone = console.rounds_within("send", 100, |_| {
        left = http(&web, "GET", "/ledger/site-pr-7/echo?arg=b", "");
        left.starts_with("HTTP/1.1 404 ")
    });
    assert!(gone, "{left}");
    // To close it again changes nothing.
    puts(&mut console, &["--close"]);
    assert!(console.quit().is_empty(), "nothing more");
}
