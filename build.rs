use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let swift_src = "swift/capture_audio.swift";
    let output_bin = out_dir.join("capture_audio");

    println!("cargo:rerun-if-changed={}", swift_src);

    let status = Command::new("swiftc")
        .args([
            "-O",
            "-o",
            output_bin.to_str().unwrap(),
            swift_src,
            "-framework",
            "ScreenCaptureKit",
            "-framework",
            "CoreMedia",
            "-framework",
            "Speech",
            "-framework",
            "AVFoundation",
        ])
        .status()
        .expect("Failed to run swiftc. Make sure Xcode command line tools are installed.");

    if !status.success() {
        panic!("Swift compilation failed");
    }

    // Copy the binary next to the final Rust binary location
    // We'll resolve it at runtime from the same directory as the executable
    println!("cargo:rustc-env=CAPTURE_AUDIO_PATH={}", output_bin.display());
}
