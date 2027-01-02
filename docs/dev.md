# Local development

[简体中文](dev.zh-CN.md) · [Command reference](commands.md) · [Builds](build.md)

Run `netba dev` in a trusted project or workspace. Stop with Ctrl+C. A workspace starts all members by default. Use `--only web,api` to select members or `--project ./web` to develop a directory independently with its own configuration.

```sh
netba dev --check --json
netba dev --doctor
netba dev
netba dev --project ./web --script dev
netba dev --project ./api --host 127.0.0.1 --port 9000
netba dev --type rust --bin api --debounce 250
netba dev --type netbaui --reload
```

## Run a frontend and backend together

Define `projects` in the workspace root's `netba.json`. Give each member its own directory. This example assumes a `dev` script in `web/package.json` and a Go service in `api/` that listens on `HOST` and `PORT`.

```json
{
  "dev": {
    "host": "127.0.0.1",
    "port": 8080,
    "jobs": 2,
    "proxy": {
      "/api": { "target": "api", "stripPrefix": true },
      "/ws": { "target": "api", "websocket": true },
      "/": "web"
    }
  },
  "projects": [
    {
      "name": "web", "path": "web", "type": "ts",
      "dev": { "role": "frontend", "script": "dev", "port": 5173 }
    },
    {
      "name": "api", "path": "api", "type": "go",
      "dev": { "role": "backend", "port": 9000 }
    }
  ]
}
```

```sh
netba dev --check --json
netba dev --doctor
netba dev
netba dev --only web,api --port 8081
netba dev --frontend
netba dev --backend --no-gateway
netba dev --exclude web --jobs 2 --json
```

Open `http://127.0.0.1:8080/`. When the frontend calls `fetch("/api/users?q=one")`, the backend receives `/users?q=one`. Connect to the backend with `new WebSocket("ws://" + location.host + "/ws")`. The page, hot updates and API share one origin.

### Members, ports and scheduling

- Member names, paths, languages and tool configuration follow `build`. Configure members inline in the root file. The workspace does not merge member `netba.json` files. NetbaUI still reads its own `netbaui.config.json`. Declare startup dependencies with `dev.dependsOn`. Independent members start in parallel.
- Set `dev.role` to `frontend`, `backend` or `worker`. Rust, Go and `node.kind: "server"` default to backend. Other projects default to frontend. Frontend and backend ports start at 5173 and 9000 respectively, counted in declaration order within the role. Explicit ports override individual assignments. Workers have no port by default. Filtering preserves port assignments. Use either `--frontend` or `--backend`, optionally combined with `--only` and `--exclude`.
- Members use loopback IP addresses or `localhost`, defaulting to `127.0.0.1`. In a workspace `--host` and `--port` override root `dev.host` and `dev.port` for the gateway only. Netba checks for port conflicts before starting. Only expose the gateway to trusted networks. It has no authentication.
- `--jobs` or root `dev.jobs` limits concurrent native compilations to 1–64, defaulting to at most four. Running services release their compiler slots. Each member watches and restarts independently. `--debounce` overrides member and root settings for external applications. `--no-watch` applies to all selected members. Ctrl+C stops the gateway and child processes together. With `--json`, the `gateway` event reports the entry URL and member events include `project`. Services may still be starting when the gateway opens.

### Routing and hot updates

- The gateway defaults to `127.0.0.1:8080`. Without `dev.proxy`, `/` routes to the first frontend and `/api` to the first backend, preserving paths. If there are only backends, `/` routes to the first one. An explicit `proxy` map replaces these defaults. Disable the gateway with `--no-gateway`, `dev.gateway: false` or an empty map.
- Targets must name workspace members with ports. The longest matching path segment prefix wins. `/api` does not match `/apix`. Omit trailing slashes except for `/`. Enable `stripPrefix` to remove the matched prefix and keep the query string. Unmatched routes return 404, excluded members return 503 and restarting or unavailable services can return 502.
- The gateway streams HTTP/1.1 and SSE, preserves Host and sets `X-Forwarded-For`, `X-Forwarded-Host` and `X-Forwarded-Proto`. WebSocket upgrades forward subprotocols and bidirectional traffic by default. Set `websocket: false` per route to disable upgrades. The gateway allows 256 connections and waits up to 60 seconds for upstream response headers.
- Mount the frontend at `/` and let the HMR client use the browser's current host and port. For bare `vite`, `vite dev` or `vite serve` scripts, Netba passes the member host, port and `--strictPort`. Custom scripts need to use the assigned address themselves. Point any hardcoded HMR client address at the gateway. For NetbaUI use `netba dev --reload` and route preview assets and `/_netbaui/` to the same member.

## Dependencies, readiness and retries

When the frontend needs the API at startup, put `api` in the frontend's `dev.dependsOn`. This example expects the API on `127.0.0.1:9000` with `GET /ready` returning 2xx only when it can serve requests. After launching the frontend, the workspace also waits for its port to accept connections.

```json
{
  "dev": {
    "wait": true,
    "readyTimeoutMs": 30000,
    "restart": {
      "maxRetries": 3, "delayMs": 250,
      "maxDelayMs": 5000, "resetAfterMs": 30000
    }
  },
  "projects": [
    { "name": "web", "path": "web", "dev": { "dependsOn": ["api"] } },
    {
      "name": "api", "path": "api",
      "dev": {
        "role": "backend", "port": 9000,
        "health": {
          "type": "http", "path": "/ready",
          "timeoutMs": 1000, "intervalMs": 1000, "failures": 3
        }
      }
    }
  ]
}
```

```sh
netba dev --only web --check --json
netba dev --wait --ready-timeout 20000 --json
netba dev --no-restart
```

### Startup order

- `dev.dependsOn` takes an array of member names. `--only`, `--frontend` and `--backend` include direct and transitive dependencies. Excluding required members, unknown names, duplicate dependencies and cycles fail before launch. The outer member field `dependsOn` controls build order only.
- Each member starts once all its direct dependencies are ready. Independent branches run concurrently. Waiting does not consume `--jobs` slots. `--check --json` lists projects in declaration order with their zero-based `level`. Neither `--check` nor `--doctor` sends health probes.
- External services required by another member get a TCP check by default if they have a port. Set `dev.health` explicitly on any external service. Without a probe, process startup counts as ready. In a workspace, NetbaUI signals readiness after its first successful preview build. It uses its own watcher and does not accept member health or restart settings.
- `--wait` or workspace root `dev.wait: true` adds TCP checks to every external service with a port unless it has an explicit probe. Workers without ports are ready at process startup. The foreground session emits `workspaceReady` once when all members are ready together. For one application use `netba dev --wait --port 9000` and wait for `ready`.
- With `--json`, `waiting` reports pending dependencies, `running` and `restarted` report spawned processes and `ready` signals availability. The gateway returns 503 for new requests to a member that is waiting, retrying or not yet ready. A dependency failure leaves running consumers alone. They recheck dependencies before their next launch.

### Probes and retries

- `dev.health.type` accepts `tcp` (default) and `http`. Probes connect directly to the member's loopback address and port, bypassing the gateway. HTTP sends GET to `path` (default `/`), accepts only 2xx and never follows redirects. Paths must start with a single `/`. For standalone checks specify a port.
- `--ready-timeout MS` overrides member and root `dev.readyTimeoutMs` (1–3600000, default 30000). The deadline starts with each new process and covers probes only. Dependency waits and compilation are separate. Each probe is limited by both `timeoutMs` (1–60000, default 1000) and the remaining startup time. During startup the interval between attempts is capped at 100 ms.
- Once ready, checks run every `intervalMs` (50–60000, default 1000). After `failures` consecutive failures (1–100, default 3), Netba stops the process tree. Success clears the failure count. A readiness timeout, sustained unhealthy status or nonzero exit triggers a retry. A clean exit also triggers a retry for a required dependency, a probed service or a member running under workspace `--wait`.
- External workspace services use `dev.restart` by default. Member policy objects replace the root policy. Omitted fields take the defaults shown above. Single projects opt in with `dev.restart`, `dev.health` or `--wait`. `maxRetries` counts additional launches (0–100). Delays double from `delayMs` up to `maxDelayMs` (1–60000 ms). The budget resets after `resetAfterMs` of ready uptime (1000–3600000) or a successful source update.
- `unhealthy`, `retrying` and `failed` report probe failure, retry number and delay, and exhaustion. Exhaustion stops the session with a nonzero exit code. `--no-restart` sets retries to zero and keeps file watching. `--no-watch` leaves failure recovery enabled. Rust and Go reuse the staged executable on retries. Missing tools and spawn errors fail immediately. In watch mode compiler errors wait for another edit.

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
- `--no-watch` disables Netba watching. Scripts retain their own behavior. Standalone applications without a retry policy exit with the child. NetbaUI builds once and continues serving that preview. This conflicts with `--reload`.
- In `restart` mode native filesystem events coalesce for 150 ms by default. `--debounce MS` or `dev.debounce` accepts 1 to 60000 milliseconds. Defaults cover language sources and relevant manifests. `dev.watch` adds project-relative globs and `dev.ignore` excludes matches. Generated and dependency directories including `target`, `node_modules`, `build`, `dist`, `.git` and `.netba-cache` are skipped. Delegated scripts and UI previews use their own rules.
- Rust and Go reuse local toolchain caches. The previous service keeps running during compilation and on compile errors. Successful compilation stops the old process before starting the replacement. Switching can briefly interrupt service. Standalone applications without a retry policy wait for another edit in restart mode.
- Development uses the local host and skips remote workers, managed build outputs and release archives. Toolchains, scripts and UI previews can still generate their own files.

## Inspection and events

`--check` reads the plan without launching tools, watchers or servers. `--doctor` probes the selected toolchain or UI runtime without running application scripts. These options are mutually exclusive. Each emits one report with `--json`.

Live `--json` sessions emit JSON Lines on stdout. Application and compiler logs go to stderr. `started` marks session startup. `changed` reports a representative path for a batch. `building`, `built` and `error` track compilation. `running` and `restarted` include a process ID and generation. `exited` and `stopped` describe process and session termination. A running process may still be opening its port. NetbaUI preserves its `ready`, `preview`, `built` and `error` events.
