# Local development

[简体中文](dev.zh-CN.md) · [Command reference](commands.md) · [Builds](build.md)

Run `netba dev` in a trusted project. Stop with Ctrl+C. Each invocation develops one project. For separate frontend and backend directories, run `netba dev --project ./web` and `netba dev --project ./api` in separate terminals. Use your application settings or framework proxy to connect them. For workspaces with `projects`, select a standalone member directory with `--project`. That directory supplies its own configuration.

```sh
netba dev --check --json
netba dev --doctor
netba dev
netba dev --project ./web --script dev
netba dev --project ./api --host 127.0.0.1 --port 9000
netba dev --type rust --bin api --debounce 250
netba dev --type netbaui --reload
```

## Detection and startup

`--type` overrides the configured `type`. Automatic detection examines the selected directory. Resolve multiple candidates explicitly. Only start code, scripts and toolchains you trust.

| Type | Detected from | Default behavior |
| --- | --- | --- |
| Rust | `Cargo.toml` | Build for the host in Cargo debug mode using `rust.package`, `features`, `bins` and linker settings. Choose one executable with `--bin NAME`. Cargo can update its lockfile unless `rust.locked` is true |
| Go | `go.mod` | Compile and run the root main package or the single `cmd/*/main.go`. Set `go.main` for multiple entries. Uses Go tags, cgo and debug settings |
| JS | `package.json` | Run `dev`, then fall back to `start`. Choose an existing script with `--script NAME`. Without scripts use `node.entry`, the package `main` or a conventional JS entry |
| TS | `package.json` and `tsconfig.json` | Same script selection. Use the project script to transform TS or invoke a compatible runtime |
| NetbaUI | `netbaui.config.json` | Embedded incremental compiler and preview. Use `--reload` for browser refresh, `--config FILE` for UI settings and `--ui-root DIR` for runtime assets |

JS and TS select npm, pnpm, Yarn or Bun in order of `node.packageManager`, the package's `packageManager`, lockfiles and finally npm. Prepare dependencies first. Netba skips installation and requires no production build script. Direct entries support `.js`, `.mjs` and `.cjs`. Default candidates are `server.js`, `index.js`, `index.mjs` and `index.cjs` in order.

`netba ui dev` and `netba run` always open NetbaUI preview. `netba studio dev` opens the editor. `netba watch` continues to rebuild UI projects without a listener.

## Configuration and watching

Use `netba.json` with `netba.release.json` as a fallback. CLI flags override `dev` settings. Restart the command after changing launch settings, script selection or watch rules.

```json
{
  "name": "api",
  "type": "go",
  "go": {"main": "cmd/api"},
  "dev": {
    "host": "127.0.0.1",
    "port": 9000,
    "debounce": 150,
    "watch": ["templates/**/*.html"],
    "ignore": ["**/*_test.go", "generated/**"]
  }
}
```

- `dev.bin` and `dev.script` correspond to `--bin` and `--script`. `--host` and `--port` override `dev.host` and `dev.port`. External applications receive `NETBA_DEV=1` and `NETBA_PROJECT`. Explicit host and port values set `HOST`, `NETBA_HOST`, `PORT` and `NETBA_PORT` respectively. The application controls binding. Some frameworks require reading these variables in their own configuration.
- `dev.watchMode` accepts `restart`, `delegate` or `off`. Netba restarts Rust, Go and plain JS/TS scripts by default. Recognized development commands such as Vite, Next, Nuxt, nodemon and `tsx watch` manage their own updates. Set `"watchMode": "delegate"` explicitly for custom HMR wrappers. NetbaUI uses its embedded watcher.
- `--no-watch` disables Netba watching. Scripts retain their own behavior. The command ends when the external application exits. NetbaUI builds once and continues serving that preview. This conflicts with `--reload`.
- In `restart` mode native filesystem events coalesce for 150 ms by default. `--debounce MS` or `dev.debounce` accepts 1 to 60000 milliseconds. Defaults cover language sources and relevant manifests. `dev.watch` adds project-relative globs and `dev.ignore` excludes matches. Generated and dependency directories including `target`, `node_modules`, `build`, `dist`, `.git` and `.netba-cache` are skipped. Delegated scripts and UI previews use their own rules.
- Rust and Go reuse local toolchain caches. The previous service keeps running during compilation and on compile errors. Successful compilation stops the old process before starting the replacement. There can be a short interruption and no readiness check. In restart mode an exited process waits for another edit to avoid crash loops.
- Development uses the local host and skips remote workers, managed build outputs and release archives. Toolchains, scripts and UI previews can still generate their own files.

## Inspection and events

`--check` reads the plan without launching tools, watchers or servers. `--doctor` probes the selected toolchain or UI runtime without running application scripts. These options are mutually exclusive. Each emits one report with `--json`.

Live `--json` sessions emit JSON Lines on stdout. Application and compiler logs go to stderr. `started` marks session startup. `changed` reports a representative path for a batch. `building`, `built` and `error` track compilation. `running` and `restarted` include a process ID and generation. `exited` and `stopped` describe process and session termination. A running process may still be opening its port. NetbaUI preserves its `ready`, `preview`, `built` and `error` events.
