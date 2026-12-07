fn main() {
    #[cfg(target_os = "macos")]
    compile_macos_sck_audio();

    tauri_build::build();
}

#[cfg(target_os = "macos")]
fn compile_macos_sck_audio() {
    use std::env;
    use std::path::PathBuf;
    use std::process::Command;

    println!("cargo:rerun-if-changed=src/sck_audio.swift");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_else(|_| "aarch64".to_string());
    let swift_arch = if target_arch == "aarch64" { "arm64" } else { "x86_64" };
    let swift_target = format!("{}-apple-macosx13.0", swift_arch);

    let out_lib = out_dir.join("libasumigal_sck.a");
    let status = Command::new("swiftc")
        .args([
            "-parse-as-library",
            "-O",
            "-target",
            &swift_target,
            "-emit-library",
            "-static",
            "-module-name",
            "asumigal_sck",
            "src/sck_audio.swift",
            "-o",
        ])
        .arg(&out_lib)
        .status()
        .expect("Failed to invoke swiftc for src/sck_audio.swift");

    if !status.success() {
        panic!("swiftc failed to compile src/sck_audio.swift");
    }

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=asumigal_sck");
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");

    if let Ok(info_out) = Command::new("swiftc")
        .args(["-target", &swift_target, "-print-target-info"])
        .output()
    {
        if info_out.status.success() {
            if let Ok(json) = serde_json::from_slice::<serde_json::Value>(&info_out.stdout) {
                if let Some(paths) = json
                    .pointer("/paths/runtimeLibraryPaths")
                    .and_then(|v| v.as_array())
                {
                    for p in paths {
                        if let Some(s) = p.as_str() {
                            println!("cargo:rustc-link-search=native={}", s);
                        }
                    }
                }
            }
        }
    }

    for fw in [
        "ScreenCaptureKit",
        "CoreMedia",
        "AVFoundation",
        "AudioToolbox",
        "CoreGraphics",
        "Foundation",
    ] {
        println!("cargo:rustc-link-lib=framework={}", fw);
    }
}
