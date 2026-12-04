use std::env;
use std::process::Command;

fn main() {
    build_ver();
    platform_cfg();
}

fn build_ver() {
    let cargo_ver = env::var("CARGO_PKG_VERSION").unwrap();
    let commit = commit_ver().unwrap_or_else(|| "unknown commit".to_string());
    let version = format!("{} ({})", cargo_ver, commit);

    println!("cargo:rustc-env=NEOLINK_VERSION={}", version);
    println!(
        "cargo:rustc-env=NEOLINK_PROFILE={}",
        env::var("PROFILE").unwrap()
    );
}

/// Short hash of the commit being built: from NEOLINK_COMMIT (set by the
/// Docker build), GITHUB_SHA (GitHub Actions) or git itself.
fn commit_ver() -> Option<String> {
    env_commit("NEOLINK_COMMIT")
        .or_else(|| env_commit("GITHUB_SHA"))
        .or_else(git_cmd_ver)
        .map(|sha| sha.chars().take(7).collect())
}

fn env_commit(name: &str) -> Option<String> {
    println!("cargo:rerun-if-env-changed={}", name);
    env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn git_cmd_ver() -> Option<String> {
    let output = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    println!("cargo:rerun-if-changed=.git/HEAD");
    String::from_utf8(output.stdout)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

#[cfg(target_os = "windows")]
fn platform_cfg() {
    let gstreamer_dir = env::var_os("GSTREAMER_1_0_ROOT_X86_64")
        .and_then(|x| x.into_string().ok())
        .unwrap_or_else(|| {
            env::var_os("GSTREAMER_1_0_ROOT_MSVC_X86_64")
                .and_then(|x| x.into_string().ok())
                .unwrap_or_else(|| r#"C:\gstreamer\1.0\x86_64\"#.to_string())
        });

    println!(r"cargo:rustc-link-search=native={}\lib", gstreamer_dir);
}

#[cfg(target_os = "macos")]
fn platform_cfg() {
    let gstreamer_dir = env::var_os("GSTREAMER_1_0_ROOT_MACOSX")
        .and_then(|x| x.into_string().ok())
        .unwrap_or_else(|| r"/Library/Frameworks/GStreamer.framework/Versions/1.0".to_string());
    let openssl_dir = env::var_os("OPENSSL_1_1_ROOT_MACOSX")
        .and_then(|x| x.into_string().ok())
        .unwrap_or_else(|| r"/usr/local/opt/openssl@1.1".to_string());

    println!(
        r"cargo:rustc-link-search=native={}/lib;{}/lib",
        gstreamer_dir, openssl_dir
    );
    println!(
        r"cargo:rustc-link-arg=-Wl,-rpath,{}/lib;{}/lib/",
        gstreamer_dir, openssl_dir
    );
}

#[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
fn platform_cfg() {}
