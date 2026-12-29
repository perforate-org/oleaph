//! A node that browsers reach over TLS with nothing in front of it.

use std::fs;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{SocketAddr, UdpSocket};
use std::path::Path;
use std::process::Stdio;

use rustls::RootCertStore;
use rustls::pki_types::CertificateDer;
use tempfile::TempDir;
use tokio::runtime::Runtime;

use self::authority::{Fake, Years};
use super::apps::http;
use super::postgres::{certified, encrypted};
use super::{Console, ask_for, key_of, once};

/// The authority of the tests of `oleaph-acme`.
#[expect(dead_code, reason = "a node has no certificate renewed here")]
#[cfg(test)]
#[path = "../../../../host/acme/src/tests/authority.rs"]
mod authority;
#[cfg(test)]
#[path = "../../../../host/acme/src/tests/client.rs"]
mod client;

#[test]
fn a_node_answers_over_tls_and_sends_there_whoever_comes_without() {
    let dir = tempfile::tempdir().unwrap();
    let mut trusting = certified(dir.path());
    trusting.alpn_protocols = vec![b"http/1.1".to_vec()];
    let [chain, key] = ["cert.pem", "key.pem"].map(|name| dir.path().join(name));
    let mut args = vec!["--id", "1", "--listen", "127.0.0.1:0", "--found"];
    args.extend(["--https", "127.0.0.1:0", "--http", "127.0.0.1:0"]);
    args.extend(["--https-cert", chain.to_str().unwrap()]);
    args.extend(["--https-key", key.to_str().unwrap()]);
    let console = Console::start(&args, &dir.path().join("node"));
    let calling = console.read(1);
    let (edge, plain) = calling
        .strip_prefix("calling apps over HTTP at https://")
        .and_then(|rest| rest.split_once(", and sending those there who ask http://"))
        .unwrap_or_else(|| panic!("calling: {calling:?}"));

    let mut stream = encrypted(edge, &trusting).unwrap();
    let asked = "GET /nowhere/shop/echo HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\r\n";
    stream.write_all(asked.as_bytes()).unwrap();
    let mut answer = Vec::new();
    // It may end without a word of TLS's own.
    let _read = stream.read_to_end(&mut answer);
    let answer = String::from_utf8(answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 404 "), "{answer}");

    let sent = http(plain, "GET", "/nowhere/shop/echo?arg=a", "");
    assert!(sent.starts_with("HTTP/1.1 308 "), "{sent}");
    let port = edge.rsplit(':').next().unwrap();
    let there = format!("location: https://oleaph:{port}/nowhere/shop/echo?arg=a\r\n");
    assert!(sent.contains(&there), "{sent}");
    drop(console.quit());
}

/// Nodes that have their certificates made, by an authority of a test.
struct Certifying {
    runtime: Runtime,
    dir: TempDir,
    authority: Fake,
    /// The options of such a node.
    options: Vec<String>,
}

impl Certifying {
    fn new() -> Self {
        let runtime = Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let years = Years::new((2020, 2100), (2090, 2091));
        let nowhere = "127.0.0.1:1".parse().unwrap();
        let authority = runtime.block_on(Fake::open(nowhere, years));
        let root = dir.path().join("root.pem");
        fs::write(&root, authority.root()).unwrap();
        let directory = authority.directory();
        let options = [
            ["--https", "127.0.0.1:0"],
            ["--http-apps", "https://apps.example"],
            ["--https-acme", &directory],
            ["--https-acme-root", root.to_str().unwrap()],
        ];
        let options = options.as_flattened().iter().map(ToString::to_string);
        let options = options.collect();
        Self {
            runtime,
            dir,
            authority,
            options,
        }
    }

    /// Has the nodes keep them in the space `edge`, sealed by a new key in
    /// the file `seal`.
    fn share(&mut self, seal: &Path) {
        let seal = seal.to_str().unwrap();
        assert!(once("seal", &[seal]).0, "a key is made");
        let shared = ["--https-acme-in", "edge", "--https-acme-seal", seal];
        self.options.extend(shared.map(str::to_owned));
    }

    /// A node alone that says on `errors` what goes wrong, and where it
    /// listens.
    fn started(&self, errors: Stdio) -> (Console, SocketAddr) {
        let alone = ["--id", "1", "--listen", "127.0.0.1:0", "--found"];
        self.node(&alone, &self.dir.path().join("node"), errors)
    }

    /// The same of one with its files in `dir`, told `more` options.
    fn node(&self, more: &[&str], dir: &Path, errors: Stdio) -> (Console, SocketAddr) {
        let mut options: Vec<_> = self.options.iter().map(String::as_str).collect();
        options.extend(more);
        let console = Console::telling(&options, dir, errors);
        let calling = console.read(1);
        let edge = calling.strip_prefix("calling apps over HTTP at https://");
        let edge = edge.unwrap().parse().unwrap();
        (console, edge)
    }

    /// What the space `edge` keeps for `apps.example`.
    fn kept(&self, console: &mut Console) -> String {
        let directory = self.authority.directory();
        let place = directory.trim_start_matches("https://");
        let place = place.replace([':', '/'], "-");
        console.ask(&format!("get acme/{place}/apps.example.pem in edge"), 1)
    }

    /// The certificate that the server at `edge` shows for `name` to a client
    /// that trusts `roots` alone, or anyone.
    fn shown(
        &self,
        (edge, name): (SocketAddr, &str),
        roots: Option<RootCertStore>,
    ) -> Option<CertificateDer<'static>> {
        let shown = client::shown((edge, name), &[b"h2"], roots);
        self.runtime.block_on(shown)
    }

    /// The same of a node started for that, whose names lead to it.
    fn shows(&self, name: &str, roots: Option<RootCertStore>) -> Option<CertificateDer<'static>> {
        let (console, edge) = self.started(Stdio::inherit());
        self.authority.lead_to(edge);
        let shown = self.shown((edge, name), roots);
        drop(console.quit());
        shown
    }
}

//= docs/https.md#certificates-from-an-authority
//# Nobody can have one made for a name that the node does not serve.
#[test]
fn a_node_has_certificates_made_for_the_names_it_serves() {
    let mut nodes = Certifying::new();
    let roots = nodes.authority.roots();
    let made = nodes.shows("apps.example", Some(roots.clone()));
    assert!(made.is_some());
    assert_eq!(nodes.shows("elsewhere.example", None), None);

    // One that the operator brings is shown for whatever none is made for.
    drop(certified(nodes.dir.path()));
    for (option, file) in [("--https-cert", "cert.pem"), ("--https-key", "key.pem")] {
        let file = nodes.dir.path().join(file).to_str().unwrap().to_owned();
        nodes.options.extend([option.to_owned(), file]);
    }
    let brought = nodes.shows("elsewhere.example", None);
    assert!(brought.is_some() && brought != made);
    let kept = nodes.shows("apps.example", Some(roots));
    assert_eq!(kept, made, "it is not made again");
    let ordered = nodes.authority.ordered();
    assert_eq!(ordered, [("apps.example".to_owned(), false)]);
}

#[test]
fn a_node_says_why_a_name_has_no_certificate() {
    let nodes = Certifying::new();
    let (mut console, edge) = nodes.started(Stdio::piped());
    let errors = BufReader::new(console.node.stderr.take().unwrap());
    // The authority finds nobody at the name.
    assert_eq!(nodes.shown((edge, "apps.example"), None), None);
    drop(console.quit());
    let told = errors.lines().map(Result::unwrap);
    let told =
        told.filter(|line| line.starts_with("no new certificate for apps.example for now: "));
    assert_eq!(told.count(), 1);
}

//= docs/https.md#nodes-that-share-certificates
//# One node has a certificate made, and all of them show it.
//= docs/https.md#nodes-that-share-certificates
//# Whoever reads the space learns the names, but not the keys.
#[test]
fn nodes_that_a_name_leads_to_share_its_certificate() {
    let mut nodes = Certifying::new();
    let at = |name: &str| nodes.dir.path().join(name);
    let (first, second, seal) = (at("first"), at("second"), at("seal"));
    nodes.share(&seal);
    // Held until both are known, so that they are not the same.
    let sockets = [(); 2].map(|()| UdpSocket::bind("127.0.0.1:0").unwrap());
    let listens = sockets.map(|socket| socket.local_addr().unwrap().to_string());
    let peer = |id: usize, dir: &Path| format!("{id}={},{}", listens[id - 1], key_of(dir));
    let (one, two) = (peer(1, &first), peer(2, &second));
    let start = |id: &str, listen: &str, other: &str, more: &[&str], dir: &Path| {
        let told = ["--id", id, "--listen", listen, "--peer", other];
        nodes.node(&[&told, more].concat(), dir, Stdio::inherit())
    };
    let (mut founder, edge) = start("1", &listens[0], &two, &["--found"], &first);
    let (joined, beside) = start("2", &listens[1], &one, &[], &second);
    drop(ask_for(&mut founder, "space edge cft", 1, "ok"));

    // A client comes to one, and the authority to the other.
    nodes.authority.lead_to(beside);
    let roots = Some(nodes.authority.roots());
    let shown = nodes.shown((edge, "apps.example"), roots.clone());
    assert!(shown.is_some());
    assert_eq!(nodes.shown((beside, "apps.example"), roots), shown);
    let ordered = nodes.authority.ordered();
    assert_eq!(ordered, [("apps.example".to_owned(), false)]);
    assert!(!first.join("certificates").exists());
    // Whoever reads the space finds no key there.
    let kept = nodes.kept(&mut founder);
    assert!(kept.starts_with("OLSE") && !kept.contains("PRIVATE KEY"));
    // One alone is no majority, without which nothing that it began ends.
    for mut console in [joined, founder] {
        console.node.kill().unwrap();
        let _status = console.node.wait().unwrap();
    }
}

//= docs/https.md#nodes-that-share-certificates
//# The nodes seal what is there by the first key as they read it
#[test]
fn what_nodes_share_is_sealed_by_a_new_key_as_a_node_starts() {
    let mut nodes = Certifying::new();
    let seal = nodes.dir.path().join("seal");
    nodes.share(&seal);
    let (mut console, edge) = nodes.started(Stdio::inherit());
    drop(ask_for(&mut console, "space edge cft", 1, "ok"));
    nodes.authority.lead_to(edge);
    let roots = Some(nodes.authority.roots());
    let made = nodes.shown((edge, "apps.example"), roots.clone());
    assert!(made.is_some());
    let before = nodes.kept(&mut console);
    drop(console.quit());

    // The new key goes to the front, and the old one once nothing needs it.
    let old = fs::read_to_string(&seal).unwrap();
    assert!(once("seal", &[seal.to_str().unwrap()]).0);
    let both = fs::read_to_string(&seal).unwrap();
    let new = both.strip_prefix(&old).unwrap();
    fs::write(&seal, format!("{new}{old}")).unwrap();
    let (mut again, _) = nodes.started(Stdio::inherit());
    let sealed = again.rounds_until("keep index", |again| {
        let kept = nodes.kept(again);
        kept.starts_with("OLSE") && kept != before
    });
    assert!(sealed, "nobody has to come for it");
    let once_more = nodes.kept(&mut again);
    assert_eq!(nodes.kept(&mut again), once_more);
    drop(again.quit());
    fs::write(&seal, new).unwrap();
    assert_eq!(nodes.shows("apps.example", roots), made);
    assert_eq!(nodes.authority.ordered().len(), 1);
}
