//! Builds what runs on a GPU, and what stands in for one in the tests.

use std::{
    env,
    error::Error,
    path::{Path, PathBuf},
    process::Command,
};

/// Where it lies.
const SOURCES: &str = "src/engine/gpu";

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed={SOURCES}");
    // Whether there is a GPU, or what stands in for one.
    println!("cargo::rustc-check-cfg=cfg(gpu)");
    let mac = env::var_os("CARGO_CFG_TARGET_OS").is_some_and(|os| os == "macos");
    if mac || cfg!(any(feature = "emulated", feature = "nvidia")) {
        println!("cargo::rustc-cfg=gpu");
    }
    #[cfg(feature = "emulated")]
    emulated();
    if cfg!(feature = "nvidia") {
        nvidia()?;
    }
    Ok(())
}

/// Builds what stands in for a GPU.
#[cfg(feature = "emulated")]
fn emulated() {
    cc::Build::new()
        .cpp(true)
        .file(Path::new(SOURCES).join("emulated.cpp"))
        .opt_level(3)
        .warnings(false)
        .flag_if_supported("-Wno-attributes")
        .flag_if_supported("-Wno-unknown-attributes")
        .compile("canon_emulated");
}

/// Builds `nvidia.cu` with CUDA's compiler, and links CUDA in: a machine that
/// runs it needs no more than the driver of its GPU.
fn nvidia() -> Result<(), Box<dyn Error>> {
    for name in ["NVCC", "CUDA_LIB"] {
        println!("cargo::rerun-if-env-changed={name}");
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or("cargo gives a place")?);
    let compiler = env::var_os("NVCC").unwrap_or_else(|| "nvcc".into());
    let done = Command::new(&compiler)
        // No operation is joined to another but where it is written so.
        .args(["-O3", "-std=c++17", "--fmad=false", "-ftz=false"])
        .args(["-prec-div=true", "-prec-sqrt=true"])
        // Ready for the GPUs from 2020 to 2023, and what later ones translate.
        .arg("-gencode=arch=compute_80,code=[sm_80,sm_86,sm_89,sm_90,compute_80]")
        // Metal's attributes mean nothing here.
        .args([
            "-Xcudafe",
            "--diag_suppress=1097",
            "-Xcompiler",
            "-Wno-attributes",
        ])
        .args(["-lib", "-o"])
        .arg(out.join("libcanon_nvidia.a"))
        .arg(Path::new(SOURCES).join("nvidia.cu"))
        .status()
        .map_err(|error| format!("{} does not run: {error}", compiler.display()))?;
    if !done.success() {
        return Err("nvidia.cu was not built".into());
    }
    println!("cargo::rustc-link-search=native={}", out.display());
    if let Some(libraries) = env::var_os("CUDA_LIB") {
        println!("cargo::rustc-link-search=native={}", libraries.display());
    }
    for library in [
        "static=canon_nvidia",
        "static=cudart_static",
        "stdc++",
        "dl",
        "rt",
        "pthread",
    ] {
        println!("cargo::rustc-link-lib={library}");
    }
    Ok(())
}
