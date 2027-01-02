# Netba CLI

[简体中文](README.zh-CN.md) · [Commands](docs/commands.md) · [Architecture](docs/design.md) · [Migration and rollback](docs/migration.md) · [Benchmarks](docs/compiler-benchmark.md) · [Optimization plan](docs/optimization.md)

Use `netba` to create, preview, build, check and publish NetbaUI applications. The same executable manages local product registrations. The Rust workspace builds independently from the UI and Studio repositories.

## Install and run

Choose the archive for your OS and CPU. Verify its adjacent SHA-256 checksum, extract to a new directory and add that directory to PATH. Keep `netba` (`netba.exe` on Windows), `manifest.json` and `ui/` together. No checkout, Node.js, Rust installation or online service is required for local UI development. Network imports and remote deployments require connectivity.

```sh
netba doctor
netba new demo --template shell
cd demo
netba dev --reload
```

Open the printed preview URL. Stop with Ctrl+C before building for production. Existing applications can start with the last command in their project directory.

```sh
netba build --manifest
netba check --deep
netba test --json
netba serve --check
netba package release-v1
```

Serve the public static output with any ordinary web server. Keep private SSR settings and build metadata outside the public directory. API clients still need their application backend.

For visual editing, install the matching [Netba Studio](https://github.com/sskycn/netbastudio) host beside the executable or set `NETBA_STUDIO_BIN` to its absolute path. Run `netba studio` in a trusted project. Editor and application previews have separate origins.

## Local development

Run `netba dev` in a trusted Rust, Go, JS, TS or NetbaUI project or workspace. With `projects`, start the frontend and API together behind one HTTP, WebSocket and HMR gateway at `http://127.0.0.1:8080/`. Declare service dependencies with `dev.dependsOn` and use `netba dev --wait` for readiness, TCP or HTTP checks and automatic retries. Use `netba dev --check --json` to inspect the plan and `netba dev --doctor` to check tools. Run `netba dev -d --wait` to start in the background, then use `netba dev status`, `netba dev logs -f` and `netba dev stop`. Use `netba dev --env local` to select a profile and `dev.services` to start MySQL, Redis or custom Docker dependencies. Run `netba dev --remote devbox:/srv/dev --remote-only api` to pair a local frontend with a remote API over SSH. See [workspaces, remote debugging, environments and service controls](docs/dev.md).

## Multi-language builds

Run `netba build` in a Rust, Go, JS, TS or NetbaUI project. Native builds default to release mode for the host. Use `--debug` for development. See [build configuration, targets and workspaces](docs/build.md) and [remote caching, incremental source sync, worker pools, live progress and CI shards](docs/build.md#remote-caching-and-distributed-builds).

```sh
netba build --list-targets --type go
netba build --doctor
netba build --check --json
netba build --release --incremental --json
netba release --reuse-build
netba build --test
# In a Rust or Go project with a cross toolchain
netba build --target linux-amd64,linux-arm64 --jobs 2
```

## Local releases

Run these commands in a trusted Rust, Go, JavaScript, TypeScript or NetbaUI project. Install the corresponding toolchain for external projects. See [multi-project releases, cross builds and Node services](docs/release.md) · [Distribution, installation and rollback](docs/distribution.md).

```sh
netba release --check
netba release
# Rust or Go with cross-compilation tools
netba release releases/cross --target linux-amd64,linux-arm64 --jobs 2
```

To restart a Linux service and automatically restore the previous release if readiness fails, add `--service api --health-url http://127.0.0.1:8080/ready` to [SSH deployment](docs/distribution.md#service-restarts-health-checks-and-automatic-rollback). Preview with `--check --json`.

Preview [Rolling updates, canaries and cluster recovery](docs/rollout.md) with `netba deploy --hosts hosts.txt --release ./release --canary 10% --batch-size 2 --check --json`.

Enable [HAProxy draining and weighted canaries](docs/traffic.md) with `--lb lb.json --canary 1 --traffic-steps 5,25,50 --canary-wait 30`.

## Build and verify

Use Rust 1.100.0, Node.js 22 or 24 with the built-in `node:sqlite` enabled, and tar. The initial build fetches dependencies from the Cargo lockfile. Release integration tests also use Git and npm or pnpm. Install Go 1.22+ to exercise the Go executable test. From this repository run

```sh
cargo fmt --all --check
cargo clippy --locked --release --workspace --all-features --all-targets -- -D warnings
cargo test --locked --release --workspace --all-features
node scripts/build.mjs --pack
node scripts/check-package.mjs
node scripts/build.mjs --headless --pack
node scripts/check-package.mjs --headless
node --test tests/*.test.mjs
```

The build stages a new kit, tests it with an empty PATH and replaces the generated `kit/` on success. Archives and checksums go to `artifacts/`. A raw Cargo binary needs a matching runtime via `--ui-root`. Set `NETBA_STUDIO_BIN` during packaging to bundle an independently built editor. Use `node scripts/check-package.mjs --studio` to require the bundled editor. The legacy `--headless` option always builds a standalone `kit-headless/`.

With `--pack`, the build verifies the staged archive and its SHA-256 file before replacing the kit and archive pair. If interrupted, rerun the build or package check with the same variant. Packaging and verification take an exclusive file lock in `.kit-locks/`. Leave those files in place. Recovery checks the directory listing and file digests before rolling back. If the installed tree changed or the journal predates these checks, keep the installation and `.kit-*.pending/previous/` backups for manual review.

On macOS, repeated package checks keep one tested executable per kit directory in `.kit-locks/*.checked/`. Each run extracts the archive and verifies its full contents. Reuse requires the same archive digest, matching executable bytes and permissions, and a private single-link file. The runtime and test project are fresh on every run. The first check of a new archive still pays the system launch cost.

See the [command reference](docs/commands.md) for product registration, compatibility and automation. Register existing programs or install verified release archives. Uninstall removes only the registration.
