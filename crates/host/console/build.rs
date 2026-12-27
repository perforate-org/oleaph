//! Builds the web app into the crate: a list of the files `web/build.sh`
//! left in `web/dist`, which is empty when it did not run.

use std::error::Error;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::{env, fs};

/// The most bytes of a file that is there unpacked too. Every browser takes
/// a larger one packed, and the node would only be larger for it.
const MOST_PLAIN: u64 = 64 << 10;

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=web/dist");
    println!("cargo::rustc-check-cfg=cfg(bare)");
    let dist = Path::new(&env::var("CARGO_MANIFEST_DIR")?).join("web/dist");
    let mut files = Vec::new();
    gather(&dist, &mut files)?;
    files.sort();
    if !files.iter().any(|file| kind(file).is_some()) {
        println!("cargo::rustc-cfg=bare");
    }
    let mut site = String::from("&[\n");
    for file in &files {
        if let Some(entry) = entry(&dist, file)? {
            site.push_str(&entry);
        }
    }
    site.push(']');
    let made = Path::new(&env::var("OUT_DIR")?).join("site.rs");
    fs::write(made, site)?;
    Ok(())
}

/// Adds the files under `dir` to `files`.
fn gather(dir: &Path, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            gather(&path, files)?;
        } else {
            files.push(path);
        }
    }
    Ok(())
}

/// The `File` of `file`, which lies under `dist`: none for a packed copy, or
/// for what is no part of the site.
fn entry(dist: &Path, file: &Path) -> Result<Option<String>, Box<dyn Error>> {
    let Some(kind) = kind(file) else {
        return Ok(None);
    };
    let mut copies = Vec::new();
    for (coding, end) in [("Brotli", "br"), ("Gzip", "gz")] {
        let mut packed = file.as_os_str().to_owned();
        packed.push(".");
        packed.push(end);
        let packed = PathBuf::from(packed);
        if packed.exists() {
            copies.push((coding, packed));
        }
    }
    if copies.is_empty() || fs::metadata(file)?.len() <= MOST_PLAIN {
        copies.push(("Plain", file.to_owned()));
    }
    let odd = "a path that is not in UTF-8";
    let mut listed = Vec::new();
    for (coding, copy) in copies {
        let copy = copy.to_str().ok_or(odd)?;
        listed.push(format!("(Coding::{coding}, include_bytes!({copy:?}))"));
    }
    let path = file.strip_prefix(dist)?.to_str().ok_or(odd)?;
    let path = path.replace('\\', "/");
    let listed = listed.join(", ");
    Ok(Some(format!(
        "    File::new({path:?}, {kind:?}, &[{listed}]),\n"
    )))
}

/// The media type of `file`, unless it is no part of the site.
fn kind(file: &Path) -> Option<&'static str> {
    Some(match file.extension().and_then(OsStr::to_str)? {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        "webmanifest" => "application/manifest+json",
        "wasm" => "application/wasm",
        "woff2" => "font/woff2",
        "png" => "image/png",
        "bin" => "application/octet-stream",
        _ => return None,
    })
}
