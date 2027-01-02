# Local releases

[简体中文](release.zh-CN.md) · [Command reference](commands.md)

Run `netba release` in a trusted project or select one with `--project DIR`. Each invocation builds one project for the host or emits static web files. No Git tags, uploads or remote activations are performed.

```sh
netba release --check --json
netba release
netba release releases/rc1 --release-version 1.2.0-rc.1 --archive zip
netba release --project ./backend --type go --test --no-archive
```

`--check` reads configuration, manifests and available Git metadata. It shows the target, format and planned external commands without creating directories, locking, installing dependencies or running builds or tests. It does not verify tool availability or destination permissions. Actual builds can run project and dependency code.

## Project selection

`--type` overrides the configured `type`. Automatic detection examines only the selected root. Resolve ambiguous matches explicitly. External projects use tools on PATH and need no UI runtime.

| Type | Marker | Output |
| --- | --- | --- |
| `rust` | Cargo.toml | Release binaries reported by Cargo. Use Cargo with `--target=host-tuple` support. A Cargo.lock in the selected root enables `--locked` by default. |
| `go` | go.mod | One main package. Prefer root main.go, then a single cmd/*/main.go, otherwise build the root. Select one of multiple commands with `go.main`. Defaults to `-trimpath -ldflags="-s -w"`. |
| `js`, `ts` | package.json, plus tsconfig.json for TS | Run the build script and collect the contents of dist by default. The script handles TypeScript compilation. |
| `netbaui` | netbaui.config.json | Verified site and netbaui-manifest.json. UI options such as `--ssr FILE` still apply. |

`--test` runs Cargo tests, `go test ./...` or the package manager's test script before the build. Node projects select npm, pnpm, Yarn or Bun using `node.packageManager`, then package.json's `packageManager`, then lockfiles, defaulting to npm. Resolve conflicting lockfiles explicitly. Dependencies are reused unless `--install` requests a locked install before tests and builds. npm uses `ci`, modern Yarn uses `install --immutable`, and other managers use `install --frozen-lockfile`. Declare Yarn 1 with `yarn@1.x` in package.json.

Use a dedicated public output tree for JS/TS. The script must remove stale files. Netba collects existing files there and does not infer server runtime dependencies. Keep the release directory separate from build outputs and included paths.

## Configuration

The optional `netba.release.json` lives at the project root. Replace it with `--release-config FILE`. Paths are relative to the selected root. UI `--config FILE` still selects a UI configuration and resolves explicit site output relative to it. Unknown fields and incompatible provider settings fail.

```json
{
  "schemaVersion": 1,
  "type": "rust",
  "name": "gateway",
  "version": "auto",
  "rust": {
    "package": "gateway",
    "bins": ["gateway"],
    "features": ["production"],
    "locked": true
  },
  "include": ["README.md", "config.example.json"],
  "archive": "auto",
  "checksum": true
}
```

Select a workspace package with `rust.package`. Empty `bins` builds all selected binary targets. If the version is declared only in a member manifest, pass its directory to `--project` or specify the version explicitly. Keep using `node scripts/build.mjs --pack` for the complete Netba CLI kit. The generic Rust provider collects binaries and explicit includes.

### Go

```json
{
  "type": "go",
  "go": {
    "main": "./cmd/gateway",
    "cgo": false,
    "trimpath": true,
    "ldflags": ["-s", "-w", "-X", "main.version=${version}"]
  }
}
```

`ldflags` replaces the defaults and supports `${name}` and `${version}`. Omit `cgo` to retain the Go environment.

### JavaScript and TypeScript

```json
{
  "type": "ts",
  "node": {
    "kind": "static",
    "packageManager": "pnpm",
    "buildScript": "build",
    "output": "dist"
  }
}
```

## Versions and files

Version priority is `--release-version`, configured `version`, root package version, exact Git tag without its leading v, `dev-<first eight commit characters>`, then `dev`. Use `auto` for discovery. `--version` prints the CLI version. Names and versions accept ASCII letters, digits, dots, plus, underscore and hyphen. Avoid a leading dot or hyphen and a trailing dot.

The default directory is `releases/v<VERSION>/`. A positional directory overrides it. External projects produce `<name>-<version>-<target>.tar.gz`, with ZIP as the default for Windows binaries. Static assets use target web. Override the format with `--archive auto|tar.gz|zip|none`. Use `--no-archive` for loose files. Omit `targets` or list just the current target. Cross builds and multi-project configurations are not supported yet.

- `release.json` contains name, version, type, commit and each artifact's file, target, size and SHA-256. `--json` prints the same report to stdout. External tool logs go to stderr.
- Run `sha256sum -c checksums.sha256` from the release directory. Setting `checksum` to false omits only this file.
- `include` accepts relative project files and directories without globs. Links and conflicting paths are rejected. Common private key and credential names, .env, .env.*, .git and node_modules are filtered. Review files before distribution because filename filters cannot identify all sensitive data.
- External releases serialize on `.netba-release.lock`. Keep this file and ignore it and releases/ in version control. Staged outputs are installed together without replacing existing destinations. Failed releases clean up staging and retain external tool caches and build directories.

NetbaUI retains its site layout, manifest and report. `netba ui release DIR` and `netba package DIR` always use the UI workflow and require an existing parent.
