use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::{KeyPair as _, RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey};
use base64::engine::general_purpose::STANDARD;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{TcpListener, TcpStream};

use super::*;

/// An app whose key is `key`.
fn app(key: &KeyPair) -> Application {
    let der = AsDer::<Pkcs8V1Der<'_>>::as_der(key).unwrap();
    // The key as GitHub has it, without what PKCS #8 puts ahead.
    let der = der.as_ref().get(26..).unwrap();
    Application {
        slug: "oleaph-1f".to_owned(),
        client_id: "Iv23".to_owned(),
        pem: format!(
            "-----BEGIN RSA PRIVATE KEY-----\n{}\n-----END RSA PRIVATE KEY-----\n",
            STANDARD.encode(der)
        ),
    }
}

/// What the claims of `proof` are, which the holder of `key` signed.
fn claims(proof: &str, key: &KeyPair) -> Value {
    let (said, signature) = proof.rsplit_once('.').unwrap();
    let signature = URL_SAFE_NO_PAD.decode(signature).unwrap();
    let public = UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, key.public_key());
    public.verify(said.as_bytes(), &signature).unwrap();
    let (head, claims) = said.split_once('.').unwrap();
    let read = |part: &str| -> Value {
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(part).unwrap()).unwrap()
    };
    assert_eq!(read(head), json!({ "alg": "RS256", "typ": "JWT" }));
    read(claims)
}

/// A page of `len` repositories.
fn page(len: usize) -> Value {
    let repository = json!({
        "id": 7,
        "html_url": "https://github.com/octocat/shop",
        "private": true,
        "visibility": "private",
    });
    json!({ "total_count": len, "repositories": vec![repository; len] })
}

/// What the stand-in answers the bearer of `bearer` who has it do `line` with
/// `body`, if `app` is the one it knows.
fn answer(app: &KeyPair, line: &str, bearer: &str, body: &str) -> (u16, Value) {
    let proven = || assert_eq!(claims(bearer, app)["iss"], "Iv23");
    let metadata = json!({ "metadata": "read" });
    match line {
        "POST /app-manifests/c0de/conversions" => {
            let made = json!({
                "id": 1, "slug": "oleaph-1f", "client_id": "Iv23", "pem": "key",
                "client_secret": "kept", "webhook_secret": null,
            });
            (201, made)
        }
        "GET /app/installations?per_page=100" => {
            proven();
            (200, json!([{ "id": 4 }, { "id": 5 }]))
        }
        "POST /app/installations/4/access_tokens" => {
            proven();
            let asked: Value = serde_json::from_str(body).unwrap();
            assert_eq!(asked["permissions"], metadata);
            let is_narrow = asked["repositories"] == json!(["shop"]);
            let token = if is_narrow { "ghs_one" } else { "ghs_all" };
            (201, json!({ "token": token }))
        }
        "POST /app/installations/5/access_tokens" => (403, json!({ "message": "suspended" })),
        "GET /installation/repositories?per_page=100&page=1" if bearer == "ghs_all" => {
            (200, page(100))
        }
        "GET /installation/repositories?per_page=100&page=2" if bearer == "ghs_all" => {
            (200, page(1))
        }
        "GET /repos/octocat/shop/installation" => {
            proven();
            (200, json!({ "id": 4 }))
        }
        "GET /repos/octocat/odd/installation" => (200, json!("odd")),
        "GET /repos/octocat/barred/installation" => (403, json!({})),
        _ => (404, json!({ "message": "Not Found" })),
    }
}

/// The request that comes over `stream`: its first line without the version,
/// whose bearer asks, and its body.
async fn heard(stream: &mut BufReader<TcpStream>) -> (String, String, String) {
    let mut head = Vec::new();
    while head.last().is_none_or(|line: &String| line != "\r\n") {
        let mut line = String::new();
        let _read = stream.read_line(&mut line).await.unwrap();
        head.push(line);
    }
    let said = |name: &str| {
        let mut fields = head.iter().filter_map(|line| line.trim().split_once(": "));
        fields.find(|field| field.0 == name).map(|field| field.1)
    };
    assert_eq!(
        said("user-agent"),
        Some("oleaph"),
        "GitHub refuses who has none"
    );
    let len = said("content-length").map_or(0, |len| len.parse().unwrap());
    let mut body = vec![0; len];
    let _read = stream.read_exact(&mut body).await.unwrap();
    let bearer = said("authorization").map_or("", |said| said.strip_prefix("Bearer ").unwrap());
    let line = head[0].trim().strip_suffix(" HTTP/1.1").unwrap();
    let body = String::from_utf8(body).unwrap();
    (line.to_owned(), bearer.to_owned(), body)
}

/// A stand-in for GitHub that knows the app of `key`.
async fn stand_in(key: KeyPair) -> GitHub {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(tokio::spawn(async move {
        loop {
            let mut stream = BufReader::new(listener.accept().await.unwrap().0);
            let (line, bearer, body) = heard(&mut stream).await;
            let (status, told) = answer(&key, &line, &bearer, &body);
            let told = told.to_string();
            let head = format!(
                "HTTP/1.1 {status} So\r\nconnection: close\r\ncontent-length: {}\r\n\r\n",
                told.len()
            );
            stream.write_all((head + &told).as_bytes()).await.unwrap();
        }
    }));
    GitHub {
        api: format!("http://{addr}"),
        authorities: Authorities::default(),
    }
}

/// The app that the stand-in knows, and the stand-in.
async fn both() -> (Application, GitHub) {
    let key = KeyPair::generate(KeySize::Rsa2048).unwrap();
    (app(&key), stand_in(key).await)
}

//= docs/browser.md#connect-github
//# The app may only read a repository's metadata
#[test]
fn an_app_is_asked_for_that_only_reads_what_repositories_are() {
    let back = "https://db.example:7600/github";
    let form = Form::new("oleaph-1f", None, (back, "s7ate"));
    let action = "https://github.com/settings/apps/new?state=s7ate";
    assert_eq!(form.action, action);
    let manifest: Value = serde_json::from_str(&form.manifest).unwrap();
    assert_eq!(manifest["name"], "oleaph-1f");
    assert_eq!(manifest["redirect_url"], back);
    assert_eq!(manifest["public"], false);
    let only = json!({ "metadata": "read" });
    assert_eq!(manifest["default_permissions"], only);

    let owner = "octo-org".parse().unwrap();
    let theirs = Form::new("oleaph-1f", Some(&owner), (back, "s7ate"));
    let there = "https://github.com/organizations/octo-org/settings/apps/new?state=s7ate";
    assert_eq!(theirs.action, there);
    for bad in ["", "octo/org", "octo org", "octo?org"] {
        assert_eq!(bad.parse::<Organization>(), Err(NoOrganization), "{bad}");
    }
}

#[test]
fn an_app_proves_itself_for_a_few_minutes() {
    let key = KeyPair::generate(KeySize::Rsa2048).unwrap();
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
    let said = claims(&app(&key).proof(now).unwrap(), &key);
    assert_eq!(said, json!({ "iss": "Iv23", "iat": 940, "exp": 1_540 }));
    for pem in [
        "",
        "-----BEGIN RSA PRIVATE KEY-----\nAAAA\n-----END RSA PRIVATE KEY-----\n",
    ] {
        let odd = Application {
            pem: pem.to_owned(),
            ..app(&key)
        };
        assert!(matches!(odd.proof(now), Err(Refused::Key)));
    }
}

#[tokio::test]
async fn a_new_app_is_told_once_and_without_what_it_does_not_need() {
    let (_, github) = both().await;
    let made = github.made("c0de").await.unwrap();
    assert_eq!(made.slug(), "oleaph-1f");
    let picking = "https://github.com/apps/oleaph-1f/installations/new";
    assert_eq!(made.picking(), picking);
    let kept = serde_json::to_string(&made).unwrap();
    assert!(!kept.contains("kept"), "{kept}");
    assert_eq!(serde_json::from_str::<Application>(&kept).unwrap(), made);
    let shown = format!("{made:?}");
    assert!(
        shown.contains("oleaph-1f") && !shown.contains("pem"),
        "{shown}"
    );
    let spent = github.made("spent").await;
    assert!(matches!(spent, Err(Refused::Unknown)));
    // What is no code is not even asked about.
    let nowhere = GitHub {
        api: "http://127.0.0.1:1".to_owned(),
        ..github
    };
    for bad in ["", "../user", "c0de?x"] {
        let refused = nowhere.made(bad).await;
        assert!(matches!(refused, Err(Refused::Unknown)), "{bad}");
    }
}

#[tokio::test]
async fn an_app_tells_of_all_the_repositories_it_was_given() {
    let (app, github) = both().await;
    let picked = github.picked(&app).await.unwrap();
    assert_eq!(picked.len(), 101);
    let shop = Picked {
        url: "https://github.com/octocat/shop".to_owned(),
        visibility: Visibility::Private,
    };
    assert!(picked.iter().all(|one| *one == shop));
    let told = json!({ "url": "https://github.com/octocat/shop", "visibility": "private" });
    assert_eq!(serde_json::to_value(shop).unwrap(), told);
}

#[tokio::test]
async fn a_token_is_for_one_repository() {
    let (app, github) = both().await;
    let token = async |of: &str| github.token(&app, &of.parse().unwrap()).await;
    let shop = token("https://github.com/octocat/shop").await.unwrap();
    assert_eq!(shop.as_deref(), Some("ghs_one"));
    let other = token("https://github.com/octocat/other").await.unwrap();
    assert_eq!(other, None, "it was not given");
    let elsewhere = token("https://gitlab.com/octocat/shop").await.unwrap();
    assert_eq!(elsewhere, None);
    let odd = token("https://github.com/octocat/odd").await;
    assert!(matches!(odd, Err(Refused::Illegible)));
    let barred = token("https://github.com/octocat/barred").await;
    assert!(matches!(barred, Err(Refused::Status(403))));
}
