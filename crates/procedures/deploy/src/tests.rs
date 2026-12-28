//! A build put in place, in a bucket in memory.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use oleaph_coding::{Form, Packed, Since};
use oleaph_objects::{BucketName, Catalog, Listing, Memory, ObjectKey, Upload, When};
use oleaph_storage::{AppName, Debut, Digest, Edition, Editions};
use tempfile::TempDir;

use crate::{
    Bucket, Built, Contents, Deployed, Destination, Families, FileName, Taken, Unbuilt, Version,
    deploy,
};

/// A space that keeps the versions of one app, and its files in a bucket.
#[derive(Debug)]
struct Space {
    catalog: Catalog<Memory>,
    bucket: Bucket<Memory>,
    kept: Mutex<Option<Editions>>,
    /// How long after 1970 it is there.
    now: Mutex<Duration>,
    /// How many versions were recorded: each a millisecond after the other.
    recorded: AtomicU64,
    /// What was asked of it that changes something, in order.
    log: Mutex<Vec<String>>,
}

/// Why it did not do what it was asked.
#[derive(Debug)]
struct Refused(String);

impl From<Unbuilt> for Refused {
    fn from(error: Unbuilt) -> Self {
        Self(error.to_string())
    }
}

impl From<crate::Unrecorded> for Refused {
    fn from(error: crate::Unrecorded) -> Self {
        Self(error.to_string())
    }
}

impl Destination for Space {
    type Error = Refused;

    async fn lacking(&self, keys: BTreeSet<ObjectKey>) -> Result<BTreeSet<ObjectKey>, Refused> {
        assert!(!keys.is_empty(), "an app alone asks nothing of a bucket");
        Ok(self.bucket.lacking(keys).await?)
    }

    async fn before(&self, app: &AppName) -> Result<Vec<Families>, Refused> {
        Ok(self.bucket.before(app).await?)
    }

    async fn record(
        &self,
        app: &AppName,
        edition: Edition,
        contents: &Contents,
    ) -> Result<(), Refused> {
        self.log.lock().unwrap().push("the record".to_owned());
        let since = Duration::from_millis(self.recorded.fetch_add(1, Ordering::Relaxed));
        let at = SystemTime::UNIX_EPOCH.checked_add(since).unwrap();
        Ok(self.bucket.record(app, edition, contents, at).await?)
    }

    async fn file(&self, name: &FileName) -> Result<Option<Vec<u8>>, Refused> {
        Ok(self.bucket.file(name).await?)
    }

    async fn keep(&self, key: &ObjectKey, body: Vec<u8>) -> Result<(), Refused> {
        self.log.lock().unwrap().push(key.as_str().to_owned());
        Ok(self.bucket.keep(key, body).await?)
    }

    async fn place(&self, version: Version<'_>) -> Result<Editions, Refused> {
        if version.body == b"refused" {
            return Err(Refused("no app".to_owned()));
        }
        self.log.lock().unwrap().push("the app".to_owned());
        let digest = Digest::component(&version.body);
        let before = self.kept.lock().unwrap().take();
        let mut kept = before.unwrap_or_else(|| Editions::new(digest));
        kept.take(digest, version.debut);
        *self.kept.lock().unwrap() = Some(kept.clone());
        Ok(kept)
    }

    async fn tidy(&self, app: &AppName, kept: &Editions) -> Result<usize, Refused> {
        let now = SystemTime::UNIX_EPOCH.checked_add(*self.now.lock().unwrap());
        let now = now.unwrap();
        Ok(self.bucket.tidy(app, kept, now).await?)
    }
}

impl Space {
    async fn new() -> Self {
        let catalog = Catalog::new(Memory::default());
        let bucket = Bucket::open(catalog.clone(), "site".parse().unwrap()).await;
        Self {
            catalog,
            bucket: bucket.unwrap(),
            kept: Mutex::new(None),
            now: Mutex::default(),
            recorded: AtomicU64::default(),
            log: Mutex::default(),
        }
    }

    async fn deploy(&self, build: &Build, debut: Debut) -> Result<Deployed, Refused> {
        let folder = Built::open(build.at())?;
        deploy(&folder, self, (&"shop".parse().unwrap(), debut)).await
    }

    async fn live(&self, build: &Build) -> Deployed {
        self.deploy(build, Debut::Live).await.unwrap()
    }

    /// The keys that lie in the bucket.
    async fn keys(&self) -> BTreeSet<String> {
        let site: BucketName = "site".parse().unwrap();
        let listed = self.catalog.list(&site, Listing::all()).await.unwrap();
        let keys = listed.objects().iter();
        keys.map(|(key, _)| key.as_str().to_owned()).collect()
    }

    async fn read(&self, key: &str) -> Vec<u8> {
        let (site, key) = ("site".parse().unwrap(), key.parse().unwrap());
        let entry = self.catalog.get(&site, &key).await.unwrap();
        let read = self.catalog.read((&site, &key), &entry, 0..entry.size());
        read.await.unwrap()
    }

    /// Where the bucket says which files the version of `body` has.
    fn record_of(body: &str) -> String {
        let edition = Edition::of(Digest::component(body.as_bytes()));
        format!("versions/shop/{edition}.json")
    }

    fn pass(&self, time: Duration) {
        let mut now = self.now.lock().unwrap();
        *now = now.saturating_add(time);
    }
}

/// A folder as a build leaves it.
struct Build(TempDir);

/// What the file that holds `body` is named.
fn name(body: &str, extension: &str) -> String {
    let since = Form::since(body.as_bytes()).at("");
    let hash = since.trim_start_matches('.').trim_end_matches(".dcz");
    hash.to_owned() + extension
}

impl Build {
    /// One of the app `app` and of `files`: what each is called in every
    /// version, and what it holds.
    fn of(app: &str, files: &[(&str, &str)]) -> Self {
        let build = Self(tempfile::tempdir().unwrap());
        std::fs::write(build.at().join("app.wasm"), app).unwrap();
        std::fs::create_dir_all(build.at().join("files")).unwrap();
        let mut families: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for (family, body) in files {
            let name = name(body, ".js");
            std::fs::write(build.at().join("files").join(&name), body).unwrap();
            families.entry(family).or_default().push(name);
        }
        let families = serde_json::to_string(&families).unwrap();
        build.says(&format!(
            r#"{{"format":1,"bucket":"site","families":{families}}}"#
        ));
        build
    }

    fn says(&self, manifest: &str) {
        std::fs::write(self.at().join("app.json"), manifest).unwrap();
    }

    fn at(&self) -> &Path {
        self.0.path()
    }

    fn refused(&self) -> String {
        Built::open(self.at()).unwrap_err().to_string()
    }
}

/// A script of some length, which `change` is part of.
fn script(change: &str) -> String {
    let line = |at: u32| format!("say({});\n", at.wrapping_mul(2_654_435_761));
    (0..500).map(line).collect::<String>() + change
}

//= docs/apps.md#deploy-a-site
//# only then does the app change. Files that are there already are not sent
//# again.
#[tokio::test]
async fn files_go_first_and_then_the_app() {
    let space = Space::new().await;
    let (long, short) = (script("one"), "hi");
    let build = Build::of("v1", &[("page.*.js", &long), ("tiny.*.js", short)]);
    let folder = Built::open(build.at()).unwrap();
    let bucket = folder.bucket(space.catalog.clone()).await.unwrap();
    assert!(bucket.is_some(), "the one that it names");
    let deployed = space.live(&build).await;
    assert_eq!(deployed.edition, Edition::of(Digest::component(b"v1")));
    let files = deployed.files;
    assert_eq!((files.sent, files.there, files.since), (2, 0, 0));
    let done = std::mem::take(&mut *space.log.lock().unwrap());
    let long_name = name(&long, ".js");
    let packed = format!("{long_name}.br");
    let place = |said: &str| done.iter().position(|one| one == said).unwrap();
    assert_eq!((done.len(), place("the record")), (5, 0));
    assert!(place(&long_name) < place(&packed));
    assert_eq!(place("the app"), 4);
    let whole = Packed::again(space.read(&packed).await.into(), long.len());
    assert_eq!(whole.whole().unwrap(), long.as_bytes());

    // What is there is not sent again, and what went missing is.
    let again = space.live(&build).await.files;
    assert_eq!((again.sent, again.there, again.since), (0, 2, 0));
    assert_eq!(*space.log.lock().unwrap(), ["the record", "the app"]);
    let (site, key) = ("site".parse().unwrap(), packed.parse().unwrap());
    space.catalog.delete(&site, &key).await.unwrap();
    let mended = space.live(&build).await.files;
    assert_eq!((mended.sent, mended.there), (0, 2));
    assert!(space.keys().await.contains(&packed));
}

//= docs/apps.md#deploy-a-site
//# next to a script or a style that replaces one of the last four versions,
//# what changed since that one
#[tokio::test]
async fn the_next_version_is_told_by_what_changed() {
    let space = Space::new().await;
    let scripts: Vec<String> = (0..7).map(|at| script(&format!("v{at}"))).collect();
    for (at, body) in scripts.iter().enumerate() {
        let build = Build::of(&format!("v{at}"), &[("page.*.js", body), ("x.*.js", "x")]);
        let files = space.live(&build).await.files;
        // Since the four before it, and not one more.
        assert_eq!(files.since, at.min(4), "{at}");
        assert_eq!(files.sent, if at == 0 { 2 } else { 1 });
    }
    let key = |older: usize| Form::since(scripts[older].as_bytes()).at(&name(&scripts[6], ".js"));
    let since = space.read(&key(5)).await;
    let made = Since::whole(&since, scripts[5].as_bytes(), scripts[6].len()).unwrap();
    assert_eq!(made, scripts[6].as_bytes());
    let keys = space.keys().await;
    assert!(keys.contains(&key(2)));
    assert!(!keys.contains(&key(1)));
    // One that is all new is not worth telling so.
    let other = Build::of("other", &[("page.*.js", &"other ".repeat(500))]);
    assert_eq!(space.live(&other).await.files.since, 0);
}

#[tokio::test]
async fn what_changed_is_told_of_the_file_alone_that_a_name_says() {
    let space = Space::new().await;
    let (old, new) = (script("old"), script("new"));
    let _first = space.live(&Build::of("v1", &[("page.*.js", &old)])).await;
    let at = ("site".parse().unwrap(), name(&old, ".js").parse().unwrap());
    let other = Upload::of(script("bad").into_bytes());
    let put = space
        .catalog
        .put((&at.0, &at.1), other, When::Always, SystemTime::UNIX_EPOCH);
    let _entry = put.await.unwrap();
    let files = space
        .live(&Build::of("v2", &[("page.*.js", &new)]))
        .await
        .files;
    assert_eq!(files.since, 0);
    // Nor of one that is gone.
    space.catalog.delete(&at.0, &at.1).await.unwrap();
    let next = Build::of("v3", &[("page.*.js", &script("next"))]);
    assert_eq!(space.live(&next).await.files.since, 1);
}

//= docs/apps.md#deploy-a-site
//# The files of a version stay while the space keeps it, and for a day more.
//# Then the next deploy removes them.
#[tokio::test]
async fn the_files_of_a_version_stay_while_it_is_kept_and_a_day_more() {
    const DAY: Duration = Duration::from_secs(24 * 60 * 60);
    let space = Space::new().await;
    let (site, other): (BucketName, ObjectKey) =
        ("site".parse().unwrap(), "not-ours".parse().unwrap());
    let put = Upload::of(Vec::new());
    let now = SystemTime::UNIX_EPOCH;
    let put = space.catalog.put((&site, &other), put, When::Always, now);
    let _entry = put.await.unwrap();
    let build = |at: usize| {
        let own = format!("own {at}");
        Build::of(&format!("v{at}"), &[("a", &own), ("b", "shared")])
    };
    let own = |at: usize| name(&format!("own {at}"), ".js");
    for at in 0..5 {
        assert_eq!(space.live(&build(at)).await.removed, 0);
    }
    // The first is not kept from now on.
    assert!(space.keys().await.contains(&own(0)));
    space.pass(DAY.saturating_sub(Duration::from_millis(1)));
    assert_eq!(space.live(&build(4)).await.removed, 0);
    space.pass(Duration::from_millis(1));
    assert_eq!(space.live(&build(4)).await.removed, 1);
    let mut left: BTreeSet<String> = (1..5).map(own).collect();
    left.extend([name("shared", ".js"), "not-ours".into()]);
    left.extend((1..5).map(|at| Space::record_of(&format!("v{at}"))));
    assert_eq!(space.keys().await, left);
    // One that was put there again stays, however long ago it was replaced.
    let _fifth = space.live(&build(5)).await;
    space.pass(DAY);
    assert_eq!(space.live(&build(1)).await.removed, 0);
    assert!(space.keys().await.contains(&own(1)));
}

#[tokio::test]
async fn another_apps_files_are_its_own() {
    let space = Space::new().await;
    let build = Build::of("v1", &[("page.*.js", &script("1"))]);
    let _first = space.live(&build).await;
    let other: AppName = "other".parse().unwrap();
    assert_eq!(space.before(&other).await.unwrap(), Vec::new());
    assert_eq!(
        space.before(&"shop".parse().unwrap()).await.unwrap().len(),
        1
    );
    let kept = Editions::new(Digest::component(b"other"));
    for _ in 0..2 {
        assert_eq!(space.tidy(&other, &kept).await.unwrap(), 0);
        space.pass(Duration::from_secs(1 << 20));
    }
    assert_eq!(space.keys().await.len(), 3);
}

#[tokio::test]
async fn an_app_installed_no_more_leaves_no_files_after_a_day() {
    let space = Space::new().await;
    let bucket = &space.bucket;
    assert_eq!(bucket.apps().await.unwrap(), BTreeSet::new());
    let build = Build::of("v1", &[("a", "1"), ("b", "2")]);
    let _first = space.live(&build).await;
    let shop: AppName = "shop".parse().unwrap();
    assert_eq!(bucket.apps().await.unwrap(), BTreeSet::from([shop.clone()]));
    let day = 24 * 60 * 60;
    for (after, removed) in [(0, 0), (day - 1, 0), (day, 2)] {
        let now = SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(after));
        let left = bucket.leave(&shop, now.unwrap()).await.unwrap();
        assert_eq!(left, removed, "after {after} s");
    }
    assert_eq!(bucket.apps().await.unwrap(), BTreeSet::new());
}

#[tokio::test]
async fn an_app_that_is_refused_leaves_its_files_known() {
    let space = Space::new().await;
    let _first = space.live(&Build::of("v1", &[("a", "1")])).await;
    let refused = Build::of("refused", &[("a", "2")]);
    let error = space.deploy(&refused, Debut::Live).await.unwrap_err();
    assert_eq!(error.0, "no app");
    let last = Build::of("v2", &[("a", "3")]);
    assert_eq!(space.deploy(&last, Debut::Trial).await.unwrap().removed, 0);
    space.pass(Duration::from_secs(24 * 60 * 60));
    assert_eq!(space.deploy(&last, Debut::Trial).await.unwrap().removed, 1);
    assert!(!space.keys().await.contains(&name("2", ".js")));
}

#[tokio::test]
async fn what_something_else_wrote_of_the_versions_is_told() {
    let space = Space::new().await;
    // What names no version is none.
    for other in ["versions/shop/a.json", "versions/shop/0123456789ab"] {
        let key = other.parse().unwrap();
        space.bucket.keep(&key, b"{}".to_vec()).await.unwrap();
    }
    let _first = space.live(&Build::of("v0", &[("a", "0")])).await;
    let at = "versions/shop/0123456789ab.json";
    let key = at.parse().unwrap();
    space.bucket.keep(&key, b"{}".to_vec()).await.unwrap();
    let build = Build::of("v1", &[("a", "1")]);
    let error = space.deploy(&build, Debut::Live).await.unwrap_err();
    assert!(
        error.0.contains(&format!("{at} is not what")),
        "{}",
        error.0
    );
}

#[tokio::test]
async fn an_app_without_files_needs_no_bucket() {
    let space = Space::new().await;
    let build = Build(tempfile::tempdir().unwrap());
    std::fs::write(build.at().join("app.wasm"), "v1").unwrap();
    build.says(r#"{"format":1}"#);
    let bucket = Built::open(build.at()).unwrap();
    let bucket = bucket.bucket(space.catalog.clone()).await.unwrap();
    assert!(bucket.is_none(), "{bucket:?}");
    assert_eq!(space.live(&build).await.files.there, 0);
}

//= docs/apps.md#deploy-a-site
//# Every file is checked against its name before anything is sent, and links
//# are not followed.
#[test]
fn a_folder_that_no_build_left_is_refused() {
    let left = || Build::of("v1", &[("a", "1")]);
    let one = name("1", ".js");
    let good = left();
    let _good = Built::open(good.at()).unwrap();
    for (manifest, why) in [
        ("[", "app.json"),
        (r#"{"format":2,"bucket":"site"}"#, "it is of format 2"),
        (r#"{"format":1,"bucket":"Site"}"#, "not a bucket's name"),
        (r#"{"format":1}"#, "it names no bucket"),
        (
            r#"{"format":1,"bucket":"site","families":{"a":["b"]}}"#,
            "not a file's name",
        ),
    ] {
        good.says(manifest);
        let said = good.refused();
        assert!(said.contains(why), "{said}");
    }
    let lost = format!(
        r#"{{"format":1,"bucket":"site","families":{{"a":["{}"]}}}}"#,
        name("2", "")
    );
    good.says(&lost);
    assert!(good.refused().contains("which is not there"));
    let file = |build: &Build, name: &str| build.at().join("files").join(name);
    let other = left();
    std::fs::write(file(&other, &one), "2").unwrap();
    assert!(other.refused().contains("does not hold what its name says"));
    let stray = left();
    std::fs::write(file(&stray, "stray.js"), "").unwrap();
    assert!(stray.refused().contains("stray.js: not a file's name"));
    let bare = left();
    std::fs::remove_dir_all(bare.at().join("files")).unwrap();
    std::fs::write(bare.at().join("files"), "").unwrap();
    assert!(bare.refused().contains("not a directory"));
}

//= docs/apps.md#deploy-a-site
//# Every file is checked against its name before anything is sent, and links
//# are not followed.
#[cfg(unix)]
#[test]
fn no_link_is_followed() {
    use std::os::unix::fs::symlink;

    let build = Build::of("v1", &[("a", "1")]);
    let elsewhere = tempfile::tempdir().unwrap();
    let file = build.at().join("files").join(name("1", ".js"));
    let moved = elsewhere.path().join("moved");
    std::fs::rename(&file, &moved).unwrap();
    symlink(&moved, &file).unwrap();
    assert!(build.refused().contains("not a file"));
    std::fs::remove_file(&file).unwrap();
    std::fs::rename(&moved, &file).unwrap();
    std::fs::rename(build.at().join("files"), &moved).unwrap();
    symlink(&moved, build.at().join("files")).unwrap();
    assert!(build.refused().contains("not a directory"));
}

#[test]
fn a_file_is_named_by_its_content_and_a_plain_extension() {
    let hash = "0a".repeat(32);
    for name in ["", ".js", ".w0ff2", &format!(".{}", "a".repeat(16))] {
        assert!((hash.clone() + name).parse::<FileName>().is_ok(), "{name}");
    }
    for name in [
        ".",
        ".JS",
        ".a.b",
        "js",
        "/a",
        ".a/b",
        ".br",
        ".dcz",
        &format!(".{}", "a".repeat(17)),
    ] {
        assert!((hash.clone() + name).parse::<FileName>().is_err(), "{name}");
    }
    for name in [
        "0A".repeat(32),
        "0g".repeat(32),
        "0a".repeat(31),
        "é".repeat(32),
        String::new(),
    ] {
        assert!(name.parse::<FileName>().is_err(), "{name}");
    }
}

#[tokio::test]
async fn a_bucket_takes_what_its_key_says_and_nothing_else() {
    let space = Space::new().await;
    let (old, new) = ("let a = 1;\n".repeat(50), "let a = 2;\n".repeat(50));
    let (older, newer) = (name(&old, ".js"), name(&new, ".js"));
    let brotli = Packed::of(new.as_bytes()).unwrap().coded().to_vec();
    let changed = Since::of(old.as_bytes(), new.as_bytes()).unwrap();
    let changed = changed.into_coded();
    let (br, dcz) = (
        format!("{newer}.br"),
        format!("{newer}.{}.dcz", older.trim_end_matches(".js")),
    );
    let take = async |key: &str, body: &[u8]| {
        let key = key.parse().unwrap();
        space.bucket.take(&key, body.to_vec()).await.unwrap()
    };
    // Whether a form is of a file, the file has to say.
    assert_eq!(take(&br, &brotli).await, Taken::Early);
    assert_eq!(take(&newer, old.as_bytes()).await, Taken::Other);
    assert_eq!(take(&newer, new.as_bytes()).await, Taken::Kept);
    assert_eq!(take(&dcz, &changed).await, Taken::Early);
    assert_eq!(take(&older, old.as_bytes()).await, Taken::Kept);
    for (key, body) in [
        (&br, old.as_bytes()),
        (&br, &changed),
        (&br, &Packed::of(old.as_bytes()).unwrap().coded()),
        (&dcz, &brotli),
        (
            &dcz,
            &Since::of(new.as_bytes(), old.as_bytes())
                .unwrap()
                .into_coded(),
        ),
        (
            &dcz,
            &Since::of(old.as_bytes(), old.as_bytes())
                .unwrap()
                .into_coded(),
        ),
        (&"versions.json".to_owned(), b"[]"),
        (&format!("{newer}.gz"), new.as_bytes()),
        (&format!("{newer}.{newer}.dcz"), &changed),
    ] {
        assert_eq!(take(key, body).await, Taken::Other, "{key}");
    }
    assert_eq!(space.keys().await, [older, newer].into());
    assert_eq!(take(&br, &brotli).await, Taken::Kept);
    assert_eq!(take(&dcz, &changed).await, Taken::Kept);
    assert_eq!(space.read(&br).await, brotli);
    assert_eq!(space.read(&dcz).await, changed);
}

#[tokio::test]
async fn a_bucket_tells_which_forms_of_some_files_it_has() {
    let space = Space::new().await;
    let (long, short) = (script("one"), "hi");
    let build = Build::of("v1", &[("page.*.js", &long), ("tiny.*.js", short)]);
    let _deployed = space.live(&build).await;
    let long = name(&long, ".js");
    let there = async |names: &[&str]| {
        let names = names.iter().map(|name| name.parse().unwrap()).collect();
        let keys = space.bucket.there(&names).await.unwrap();
        keys.iter().map(ToString::to_string).collect::<Vec<_>>()
    };
    assert_eq!(there(&[&long]).await, [long.clone(), format!("{long}.br")]);
    assert!(there(&[&name("another", ".js")]).await.is_empty());
}

#[test]
fn a_build_tells_what_it_is_and_whose_bucket_it_suits() {
    let with = Build::of("v1", &[("page.*.js", "hi")]);
    let with = Built::open(with.at()).unwrap();
    assert_eq!(with.digest().unwrap(), Digest::component(b"v1"));
    let listed: Contents = serde_json::from_slice(&with.list().unwrap()).unwrap();
    assert_eq!(listed.names().len(), 1);
    assert!(listed.names().contains(&name("hi", ".js").parse().unwrap()));
    let (site, other) = ("site".parse().unwrap(), "other".parse().unwrap());
    let without = Build::of("v1", &[]);
    let without = Built::open(without.at()).unwrap();
    for (built, given, suits) in [
        (&with, Some(&site), true),
        (&with, Some(&other), false),
        (&with, None, false),
        (&without, Some(&other), true),
        (&without, None, true),
    ] {
        assert_eq!(built.suits(given).is_ok(), suits, "{given:?}");
    }
}

//= docs/apps.md#deploy-a-site
//# Several deploys may go to one bucket at once.
#[tokio::test]
async fn deploys_at_once_leave_each_other_their_files() {
    const DAY: Duration = Duration::from_secs(24 * 60 * 60);
    let space = Space::new().await;
    let _first = space
        .live(&Build::of("v0", &[("a", "0"), ("b", "back")]))
        .await;
    for at in 1..=4 {
        let body = format!("v{at}");
        let _next = space.live(&Build::of(&body, &[("a", &body)])).await;
    }
    space.pass(DAY);
    // One that is on its way takes up a file that only the first had.
    let app: AppName = "shop".parse().unwrap();
    let coming = Build::of("v5", &[("a", "new"), ("b", "back")]);
    let names = [name("new", ".js"), name("back", ".js")];
    let names = names.map(|name| name.parse().unwrap()).into();
    let contents = Contents::new(names, Families::new()).unwrap();
    let edition = Edition::of(Digest::component(b"v5"));
    space.record(&app, edition, &contents).await.unwrap();
    // Another that ends meanwhile knows nothing of it.
    let other = space.live(&Build::of("v6", &[("a", "other")])).await;
    assert_eq!(other.removed, 1);
    let keys = space.keys().await;
    assert!(keys.contains(&name("back", ".js")) && !keys.contains(&name("0", ".js")));
    assert!(keys.contains(&Space::record_of("v5")) && !keys.contains(&Space::record_of("v0")));
    let files = space.live(&coming).await.files;
    assert_eq!((files.sent, files.there), (1, 1));
}

#[tokio::test]
async fn a_file_goes_in_all_its_forms_and_none_that_is_like_it() {
    const DAY: Duration = Duration::from_secs(24 * 60 * 60);
    let space = Space::new().await;
    let long = script("old");
    let (bare, script) = (name(&long, ""), name(&long, ".js"));
    let build = |body: &str, names: &[&String]| {
        let build = Build::of(body, &[]);
        for name in names {
            std::fs::write(build.at().join("files").join(name), &long).unwrap();
        }
        build
    };
    // The same content, under names of which one starts with the other.
    let _old = space.live(&build("v0", &[&bare])).await;
    let _new = space.live(&build("v1", &[&script])).await;
    let mut forms = vec![script.clone(), format!("{script}.br")];
    let there = |keys: BTreeSet<String>| -> Vec<String> {
        let files = keys.into_iter().filter(|key| key.starts_with(&bare));
        files.collect()
    };
    let old = [bare.clone(), format!("{bare}.br")];
    assert_eq!(there(space.keys().await).len(), 4);
    *space.kept.lock().unwrap() = None;
    let _replaced = space.live(&build("v1", &[&script])).await;
    space.pass(DAY);
    assert_eq!(
        space.live(&build("v1", &[&script])).await.removed,
        old.len()
    );
    forms.sort();
    assert_eq!(there(space.keys().await), forms);
}

#[test]
fn contents_hold_together() {
    let (one, other) = (name("1", ".js"), name("2", ".js"));
    let said = format!(r#"{{"names":["{one}"],"families":{{"a":["{one}"]}}}}"#);
    let contents: Contents = serde_json::from_str(&said).unwrap();
    assert_eq!(contents.names().len(), 1);
    assert_eq!(serde_json::to_string(&contents).unwrap(), said);
    let stray = said.replace(&format!(r#"["{one}"]}}"#), &format!(r#"["{other}"]}}"#));
    let error = serde_json::from_str::<Contents>(&stray).unwrap_err();
    assert!(error.to_string().contains(&format!("it names {other}")));
}
