//! One registry for planning, toolchain inspection, listing and output naming.
use crate::{Kind, Result};
use serde::Serialize;
use std::env;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Target {
    pub name: &'static str,
    pub rust: Option<&'static str>,
    pub go: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub go_arm: Option<&'static str>,
}

const fn target(name: &'static str, rust: &'static str, go: &'static str) -> Target {
    Target {
        name,
        rust: if rust.is_empty() { None } else { Some(rust) },
        go: if go.is_empty() { None } else { Some(go) },
        go_arm: None,
    }
}
const fn arm(
    name: &'static str,
    rust: &'static str,
    go: &'static str,
    version: &'static str,
) -> Target {
    Target {
        go_arm: Some(version),
        ..target(name, rust, go)
    }
}

pub const TARGETS: &[Target] = &[
    target("linux-amd64", "x86_64-unknown-linux-gnu", "linux/amd64"),
    target("linux-arm64", "aarch64-unknown-linux-gnu", "linux/arm64"),
    target("linux-386", "i686-unknown-linux-gnu", "linux/386"),
    arm(
        "linux-armv5",
        "armv5te-unknown-linux-gnueabi",
        "linux/arm",
        "5",
    ),
    arm(
        "linux-armv6",
        "arm-unknown-linux-gnueabihf",
        "linux/arm",
        "6",
    ),
    arm(
        "linux-armv7",
        "armv7-unknown-linux-gnueabihf",
        "linux/arm",
        "7",
    ),
    target(
        "linux-riscv64",
        "riscv64gc-unknown-linux-gnu",
        "linux/riscv64",
    ),
    target(
        "linux-loong64",
        "loongarch64-unknown-linux-gnu",
        "linux/loong64",
    ),
    target("linux-ppc64", "powerpc64-unknown-linux-gnu", "linux/ppc64"),
    target(
        "linux-ppc64le",
        "powerpc64le-unknown-linux-gnu",
        "linux/ppc64le",
    ),
    target("linux-s390x", "s390x-unknown-linux-gnu", "linux/s390x"),
    target("linux-mips", "", "linux/mips"),
    target("linux-mipsle", "", "linux/mipsle"),
    target("linux-mips64", "", "linux/mips64"),
    target("linux-mips64le", "", "linux/mips64le"),
    target("linux-amd64-musl", "x86_64-unknown-linux-musl", ""),
    target("linux-arm64-musl", "aarch64-unknown-linux-musl", ""),
    target("linux-386-musl", "i686-unknown-linux-musl", ""),
    target("linux-armv5-musl", "armv5te-unknown-linux-musleabi", ""),
    target("linux-armv6-musl", "arm-unknown-linux-musleabihf", ""),
    target("linux-armv7-musl", "armv7-unknown-linux-musleabihf", ""),
    target("linux-riscv64-musl", "riscv64gc-unknown-linux-musl", ""),
    target("linux-loong64-musl", "loongarch64-unknown-linux-musl", ""),
    target("linux-ppc64-musl", "powerpc64-unknown-linux-musl", ""),
    target("linux-ppc64le-musl", "powerpc64le-unknown-linux-musl", ""),
    target("darwin-amd64", "x86_64-apple-darwin", "darwin/amd64"),
    target("darwin-arm64", "aarch64-apple-darwin", "darwin/arm64"),
    target("windows-amd64", "x86_64-pc-windows-msvc", "windows/amd64"),
    target("windows-arm64", "aarch64-pc-windows-msvc", "windows/arm64"),
    target("windows-386", "i686-pc-windows-msvc", "windows/386"),
    target("windows-amd64-gnu", "x86_64-pc-windows-gnu", ""),
    target("windows-386-gnu", "i686-pc-windows-gnu", ""),
    target("freebsd-amd64", "x86_64-unknown-freebsd", "freebsd/amd64"),
    target("freebsd-arm64", "aarch64-unknown-freebsd", "freebsd/arm64"),
    target("freebsd-386", "i686-unknown-freebsd", "freebsd/386"),
    target("android-arm64", "aarch64-linux-android", "android/arm64"),
    arm(
        "android-armv7",
        "armv7-linux-androideabi",
        "android/arm",
        "7",
    ),
    target("android-amd64", "x86_64-linux-android", "android/amd64"),
    target("android-386", "i686-linux-android", "android/386"),
    target("wasm32-wasi", "wasm32-wasip1", "wasip1/wasm"),
    target("wasm32-web", "wasm32-unknown-unknown", "js/wasm"),
];

pub fn host_os() -> &'static str {
    match env::consts::OS {
        "macos" => "darwin",
        os => os,
    }
}
pub fn host_arch() -> &'static str {
    match env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "x86" => "386",
        "loongarch64" => "loong64",
        "powerpc64" if cfg!(target_endian = "little") => "ppc64le",
        "powerpc64" => "ppc64",
        "mips" if cfg!(target_endian = "little") => "mipsle",
        "mips64" if cfg!(target_endian = "little") => "mips64le",
        arch => arch,
    }
}
pub fn host() -> String {
    format!("{}-{}", host_os(), host_arch())
}

pub(crate) fn lookup(name: &str) -> Option<&'static Target> {
    TARGETS.iter().find(|t| t.name == name)
}

pub fn rust_triple(name: &str) -> Result<&'static str> {
    match lookup(name).and_then(|t| t.rust) {
        Some(triple) => Ok(triple),
        None if name == host() => Ok("host-tuple"),
        _ => Err(format!("Unsupported Rust target: {name}").into()),
    }
}

pub fn go_target(name: &str) -> Result<(&str, &str, Option<&'static str>)> {
    if let Some(spec) = lookup(name)
        && let Some((os, arch)) = spec.go.and_then(|pair| pair.split_once('/'))
    {
        return Ok((os, arch, spec.go_arm));
    }
    if name == host() {
        return Ok((host_os(), host_arch(), None));
    }
    Err(format!("Unsupported Go target: {name}").into())
}

pub fn validate(kind: Kind, target: &str, server: bool) -> Result<()> {
    match kind {
        Kind::Rust => {
            rust_triple(target)?;
        }
        Kind::Go => {
            go_target(target)?;
        }
        _ if server && target != host() => {
            return Err("Node services require host dependencies".into());
        }
        _ if !server && target != "web" => {
            return Err("Static sites only support target web".into());
        }
        _ => {}
    }
    Ok(())
}

pub fn linker_key(triple: &str) -> String {
    format!(
        "CARGO_TARGET_{}_LINKER",
        triple.replace('-', "_").to_ascii_uppercase()
    )
}

pub fn suffix(target: &str) -> &'static str {
    if target.starts_with("windows-") {
        ".exe"
    } else if target.starts_with("wasm32-") {
        ".wasm"
    } else {
        ""
    }
}

pub(crate) fn normalize(name: &str) -> String {
    match name {
        "host" => return host(),
        "wasm32-wasip1" | "wasip1-wasm" => return "wasm32-wasi".into(),
        "js-wasm" | "wasm32-unknown-unknown" => return "wasm32-web".into(),
        _ => {}
    }
    let Some((os, rest)) = name.split_once('-') else {
        return name.into();
    };
    let os = match os {
        "macos" => "darwin",
        "win" => "windows",
        v => v,
    };
    let (arch, abi) = rest
        .split_once('-')
        .map_or((rest, ""), |(a, _)| (a, &rest[a.len()..]));
    let arch = match arch {
        "x86_64" | "x64" => "amd64",
        "aarch64" => "arm64",
        "i386" | "i686" | "x86" => "386",
        "armhf" | "armv7l" => "armv7",
        "armv6l" => "armv6",
        "riscv64gc" => "riscv64",
        "loongarch64" => "loong64",
        "powerpc64le" => "ppc64le",
        "powerpc64" => "ppc64",
        v => v,
    };
    format!("{os}-{arch}{abi}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn registry_has_unique_canonical_mappings() {
        let mut names = BTreeSet::new();
        let mut triples = BTreeSet::new();
        let mut platforms = BTreeSet::new();
        for spec in TARGETS {
            assert!(names.insert(spec.name));
            assert_eq!(normalize(spec.name), spec.name);
            assert!(spec.go.is_some() || spec.rust.is_some());
            if let Some(triple) = spec.rust {
                assert!(triples.insert(triple));
                assert_eq!(rust_triple(spec.name).unwrap(), triple);
            }
            if let Some(pair) = spec.go {
                let (os, arch, arm) = go_target(spec.name).unwrap();
                assert_eq!(format!("{os}/{arch}"), pair);
                assert_eq!(arch == "arm", arm.is_some());
                assert!(platforms.insert((os, arch, arm)));
            }
        }
    }
}
