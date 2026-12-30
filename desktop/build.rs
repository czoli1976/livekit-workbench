//! Build script:
//! - records the exact LiveKit SDK versions resolved in Cargo.lock, so the About
//!   dialog shows what was really compiled in, not what Cargo.toml allows;
//! - links with -ObjC on macOS, which WebRTC's Objective-C categories need;
//! - links GLib/GIO on Linux, which WebRTC's screen capture (the PipeWire
//!   portal) calls; webrtc-sys compiles against their headers only.

use std::path::PathBuf;

/// Cargo's home: `CARGO_HOME`, then the default under the user profile.
fn cargo_home() -> Option<PathBuf> {
    std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cargo")))
        .or_else(|| std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join(".cargo")))
}

/// A crates.io crate lives under `registry/src`. A git dependency lives under
/// `git/checkouts`, and its files are not named `{name}-{version}`.
fn dependency_text(
    name: &str,
    version: &str,
    source: &str,
    registry_file: &str,
    git_rels: &[&str],
) -> Option<String> {
    let from_git = source.starts_with("git+");
    let sha = source.split('#').nth(1).filter(|s| !s.is_empty());
    if from_git {
        // Another checkout, or the same version from crates.io, is a different
        // revision. Report nothing rather than that revision's WebRTC tag.
        return git_checkout_text(git_rels, sha);
    }
    if let Some(text) = registry_text(name, version, registry_file) {
        return Some(text);
    }
    git_checkout_text(git_rels, sha)
}

fn registry_text(name: &str, version: &str, file: &str) -> Option<String> {
    let src = cargo_home()?.join("registry").join("src");
    for index in std::fs::read_dir(src).ok()?.flatten() {
        let path = index.path().join(format!("{name}-{version}")).join(file);
        if let Ok(text) = std::fs::read_to_string(&path) {
            println!("cargo:rerun-if-changed={}", path.display());
            return Some(text);
        }
    }
    None
}

fn git_checkout_text(rels: &[&str], sha: Option<&str>) -> Option<String> {
    let checkouts = cargo_home()?.join("git").join("checkouts");
    let mut fallback: Option<(PathBuf, String)> = None;
    for repo in std::fs::read_dir(&checkouts).ok()?.flatten() {
        let Ok(commits) = std::fs::read_dir(repo.path()) else {
            continue;
        };
        for commit in commits.flatten() {
            let name = commit.file_name();
            let name = name.to_string_lossy();
            let preferred = sha.is_some_and(|s| s.starts_with(name.as_ref()));
            for rel in rels {
                let path = commit.path().join(rel);
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                if preferred || sha.is_none() {
                    println!("cargo:rerun-if-changed={}", path.display());
                    return Some(text);
                }
                if fallback.is_none() {
                    fallback = Some((path, text));
                }
            }
        }
    }
    if sha.is_some() {
        return None;
    }
    fallback.map(|(path, text)| {
        println!("cargo:rerun-if-changed={}", path.display());
        text
    })
}

fn main() {
    println!("cargo:rerun-if-changed=Cargo.lock");
    println!("cargo:rerun-if-changed=../Cargo.lock");
    println!("cargo:rerun-if-changed=build.rs");

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let lock_path = {
        let local = manifest_dir.join("Cargo.lock");
        if local.exists() {
            local
        } else {
            manifest_dir.join("../Cargo.lock")
        }
    };
    let lock = std::fs::read_to_string(&lock_path).unwrap_or_default();
    let parsed: toml::Table = lock.parse().unwrap_or_default();

    let version_of = |name: &str| -> String {
        parsed
            .get("package")
            .and_then(|p| p.as_array())
            .and_then(|pkgs| {
                pkgs.iter()
                    .find(|p| p.get("name").and_then(|n| n.as_str()) == Some(name))
            })
            .and_then(|p| p.get("version"))
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string()
    };
    let source_of = |name: &str| -> String {
        parsed
            .get("package")
            .and_then(|p| p.as_array())
            .and_then(|pkgs| {
                pkgs.iter()
                    .find(|p| p.get("name").and_then(|n| n.as_str()) == Some(name))
            })
            .and_then(|p| p.get("source"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };

    println!(
        "cargo:rustc-env=WB_LIVEKIT_VERSION={}",
        version_of("livekit")
    );
    println!(
        "cargo:rustc-env=WB_LIBWEBRTC_VERSION={}",
        version_of("libwebrtc")
    );
    println!(
        "cargo:rustc-env=WB_WEBRTC_SYS_VERSION={}",
        version_of("webrtc-sys")
    );
    println!("cargo:rustc-env=WB_EGUI_VERSION={}", version_of("egui"));

    // The prebuilt WebRTC the SDK downloads: its build tag comes from the
    // webrtc-sys-build crate, its Chromium milestone from webrtc-sys's
    // changelog (the newest "upgrade libwebrtc to mNNN" entry).
    let tag = dependency_text(
        "webrtc-sys-build",
        &version_of("webrtc-sys-build"),
        &source_of("webrtc-sys-build"),
        "src/lib.rs",
        &["webrtc-sys/build/src/lib.rs"],
    )
    .and_then(|src| {
        src.lines()
            .find(|l| l.contains("WEBRTC_TAG: &str"))
            .and_then(|l| l.split('"').nth(1).map(str::to_string))
    })
    .unwrap_or_else(|| "unknown".into());
    let milestone = dependency_text(
        "webrtc-sys",
        &version_of("webrtc-sys"),
        &source_of("webrtc-sys"),
        "CHANGELOG.md",
        &["webrtc-sys/CHANGELOG.md"],
    )
    .and_then(|log| {
        log.lines().find_map(|l| {
            let i = l.find("upgrade libwebrtc to m")? + "upgrade libwebrtc to ".len();
            let m: String = l[i..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect();
            (m.len() > 1).then_some(m)
        })
    })
    .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=WB_WEBRTC_TAG={tag}");
    println!("cargo:rustc-env=WB_WEBRTC_MILESTONE={milestone}");

    // The SDK fork's webrtc-sys compiles AV2 decode when LK_AV2_DIR is set, and
    // SVT-AV2 encoder hooks only when include/svt_av2_enc.h is present.
    println!("cargo:rustc-check-cfg=cfg(have_av2)");
    println!("cargo:rustc-check-cfg=cfg(have_av2_encode)");
    println!("cargo:rerun-if-env-changed=LK_AV2_DIR");
    let av2_dir = std::env::var_os("LK_AV2_DIR").map(PathBuf::from);
    if let Some(dir) = &av2_dir {
        println!("cargo:rustc-cfg=have_av2");
        if dir.join("include/svt_av2_enc.h").is_file() {
            println!("cargo:rustc-cfg=have_av2_encode");
        }
    }

    let target = std::env::var("TARGET").unwrap_or_default();
    println!("cargo:rustc-env=WB_TARGET={target}");

    match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => println!("cargo:rustc-link-arg=-ObjC"),
        Ok("linux") => {
            for lib in ["gio-2.0", "gobject-2.0", "glib-2.0"] {
                println!("cargo:rustc-link-lib=dylib={lib}");
            }
            if let Some(dir) = &av2_dir {
                if dir.join("lib/libsvtav2.so").is_file() {
                    println!("cargo:rustc-link-arg=-Wl,-rpath,{}/lib", dir.display());
                }
            }
        }
        _ => {}
    }
}
