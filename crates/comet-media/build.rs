//! Builds the decoders from the FFmpeg source in `vendor/ffmpeg`.
//!
//! Only what web pages use is switched on, and nothing under the GPL. The
//! decoders of the operating system are switched off, so that a video plays the
//! same way everywhere.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

const VERSION: &str = "ffmpeg-9.1";

const FEATURES: &[&str] = &[
    "--enable-demuxer=mov,matroska,ogg,mp3,wav,flac,aac",
    "--enable-decoder=h264,vp8,vp9",
    "--enable-decoder=aac,mp3float,opus,vorbis,flac,alac",
    "--enable-decoder=pcm_u8,pcm_s16le,pcm_s16be,pcm_s24le,pcm_s32le,pcm_f32le,pcm_alaw,pcm_mulaw",
    "--enable-parser=h264,vp8,vp9,aac,mpegaudio,opus,vorbis,flac",
    "--enable-filter=abuffer,abuffersink,aresample,aformat,atempo",
];

/// In the order in which a linker needs them.
const LIBRARIES: &[&str] = &[
    "avfilter",
    "avformat",
    "avcodec",
    "swresample",
    "swscale",
    "avutil",
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=native/shim.c");
    if env::var_os("CARGO_CFG_UNIX").is_none() {
        return;
    }
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let archive = manifest.join(format!("../../vendor/ffmpeg/{VERSION}.tar.xz"));
    println!("cargo:rerun-if-changed={}", archive.display());

    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let installed = out.join("installed");
    // The features are part of the name, so that changing them builds again.
    let stamp = out.join("built-with");
    let wanted = format!("{VERSION}\n{}", FEATURES.join("\n"));
    if fs::read_to_string(&stamp).ok().as_deref() != Some(&wanted) {
        build(&archive, &out, &installed);
        fs::write(&stamp, wanted).unwrap();
    }

    cc::Build::new()
        .file("native/shim.c")
        .include(installed.join("include"))
        .warnings(true)
        .compile("comet_media_shim");
    println!(
        "cargo:rustc-link-search=native={}",
        installed.join("lib").display()
    );
    for library in LIBRARIES {
        println!("cargo:rustc-link-lib=static={library}");
    }
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        println!("cargo:rustc-link-lib=m");
    }
}

fn build(archive: &Path, out: &Path, installed: &Path) {
    let source = out.join(VERSION);
    let _ = fs::remove_dir_all(&source);
    let _ = fs::remove_dir_all(installed);
    run(Command::new("tar")
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(out));

    let mut configure = Command::new("./configure");
    configure
        .current_dir(&source)
        .arg(format!("--prefix={}", installed.display()))
        .args([
            "--disable-everything",
            "--disable-autodetect",
            "--disable-programs",
            "--disable-doc",
            "--disable-network",
            "--disable-avdevice",
            "--disable-debug",
            "--disable-shared",
            "--enable-static",
            "--enable-pic",
        ])
        .args(FEATURES);
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    if arch == "x86_64" && Command::new("nasm").arg("-v").output().is_err() {
        println!("cargo:warning=nasm is not installed, so video will play more slowly");
        configure.arg("--disable-x86asm");
    }
    if env::var("HOST") != env::var("TARGET") {
        println!("cargo:warning=building video for another computer has not been tried");
        configure.args(["--enable-cross-compile", &format!("--arch={arch}")]);
    }
    run(&mut configure);

    let jobs = env::var("NUM_JOBS").unwrap_or_else(|_| "4".into());
    run(Command::new("make")
        .current_dir(&source)
        .arg(format!("-j{jobs}")));
    run(Command::new("make").current_dir(&source).arg("install"));
    let _ = fs::remove_dir_all(&source);
}

fn run(command: &mut Command) {
    // Cargo's own job server is of no use to this copy of make.
    command.env_remove("MAKEFLAGS").env_remove("MFLAGS");
    let output = command
        .output()
        .unwrap_or_else(|error| panic!("could not run {command:?}: {error}"));
    assert!(
        output.status.success(),
        "{command:?} failed\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
