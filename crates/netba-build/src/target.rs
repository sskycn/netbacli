//! Portable target names at the CLI boundary. Only the providers see triples.
use crate::{Kind, Result};
use std::env;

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
        arch => arch,
    }
}
pub fn host() -> String {
    format!("{}-{}", host_os(), host_arch())
}

pub fn rust_triple(target: &str) -> Result<&'static str> {
    Ok(match target {
        "linux-amd64" => "x86_64-unknown-linux-gnu",
        "linux-arm64" => "aarch64-unknown-linux-gnu",
        "linux-amd64-musl" => "x86_64-unknown-linux-musl",
        "linux-arm64-musl" => "aarch64-unknown-linux-musl",
        "darwin-amd64" => "x86_64-apple-darwin",
        "darwin-arm64" => "aarch64-apple-darwin",
        "windows-amd64" => "x86_64-pc-windows-msvc",
        "windows-arm64" => "aarch64-pc-windows-msvc",
        "windows-amd64-gnu" => "x86_64-pc-windows-gnu",
        _ if target == host() => "host-tuple",
        _ => return Err(format!("Unsupported Rust target: {target}").into()),
    })
}

pub fn validate(kind: Kind, target: &str, server: bool) -> Result<()> {
    match kind {
        Kind::Rust => {
            rust_triple(target)?;
        }
        Kind::Go
            if matches!(
                target,
                "linux-amd64"
                    | "linux-arm64"
                    | "darwin-amd64"
                    | "darwin-arm64"
                    | "windows-amd64"
                    | "windows-arm64"
            ) || target == host() => {}
        Kind::Go => return Err(format!("Unsupported Go target: {target}").into()),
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

pub fn suffix(target: &str) -> &'static str {
    if target.starts_with("windows-") {
        ".exe"
    } else {
        ""
    }
}

pub(crate) fn normalize(name: &str) -> String {
    if name == "host" {
        return host();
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
        v => v,
    };
    format!("{os}-{arch}{abi}")
}
