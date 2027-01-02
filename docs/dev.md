# Local and remote development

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

## Remote development and joint debugging

Edit locally and use `--remote [user@]host:/absolute/path` to compile, run and check selected applications on another machine. For one application, try `netba dev --remote devbox:/srv/dev --port 9000`. Only a CLI flag selects a destination. With no flag, applications run locally.

### Setup and example

Install matching Netba versions on both hosts. The remote host needs SSH with a POSIX shell, a private writable base directory that already exists, language tools and project dependencies. Verify the host key and noninteractive login with `ssh devbox` first. Use an OpenSSH host alias for custom ports or jump hosts. Make `netba` available on the noninteractive PATH or pass `--remote-bin /opt/netba/bin/netba`. Path segments accept ASCII letters, digits, dots, underscores and hyphens.

This workspace runs the frontend locally and the API remotely. Have the API listen on `HOST` and `PORT` and return 2xx at `/health`. For Node, try `"scripts":{"dev":"node --inspect=127.0.0.1:9229 index.js"}` in `api/package.json`. The application starts the debugger listener and Netba forwards it.

```json
{
  "dev": {"port": 8080},
  "projects": [
    {
      "name": "web", "path": "web",
      "dev": {"role": "frontend", "port": 5173, "dependsOn": ["api"]}
    },
    {
      "name": "api", "path": "api",
      "dev": {
        "role": "backend", "port": 9000,
        "health": {"type": "http", "path": "/health"},
        "env": {"LOG_LEVEL": "debug"},
        "remote": {
          "port": 19000,
          "include": ["templates/**/*.txt"],
          "exclude": ["fixtures/private/**"]
        }
      }
    }
  ]
}
```

```sh
netba dev --remote devbox:/srv/dev --remote-only api --check --json
netba dev --remote devbox:/srv/dev --remote-only api --doctor
netba dev --remote devbox:/srv/dev --remote-only api --remote-env LOG_LEVEL --forward 9230:9229 -d --wait
netba dev status api --json
netba dev logs api -f
netba dev restart api
netba dev stop api
netba dev start api
netba dev stop
```

Open `http://127.0.0.1:8080/` and use same-origin `/api` requests. The gateway keeps its HTTP, WebSocket and HMR routes. Local port 9000 forwards to remote port 19000. Attach the debugger to `127.0.0.1:9230`. Map local `api/` to `services.api.remote.directory` from `status --json` in your IDE. The same forwarding works with a configured Rust or Go debug server. Keep debug listeners private and forward only trusted loopback services.

### Selection, forwarding and control

- Project filters such as `--only` first select members and their dependencies. Then `--remote-only api,worker` chooses which of those members run remotely. Omit it to run all selected Rust, Go, JS and TS applications on the specified host. The gateway, embedded NetbaUI and Docker services stay local. Each remote member has a dedicated SSH connection and checkout. Dependencies wait for actual application readiness. Native builds target the remote host. The `--jobs` limit applies to local compilation.
- `dev.port` is the local application port. `dev.remote.port` defaults to that number. Add per-member tunnels with `dev.remote.forward` such as `["9230:9229"]`. With one remote application, repeat `--forward LOCAL:REMOTE` or `--reverse LOCAL:REMOTE`. For example, `--reverse 6379:16379` allows the remote application to use local Redis. If the local port belongs to a direct container dependency named `cache`, Netba supplies `NETBA_SERVICE_CACHE_HOST=127.0.0.1` and `NETBA_SERVICE_CACHE_PORT=16379` remotely. Reverse forwarding requires an explicit flag. Ensure that the server permits forwarding and keeps `GatewayPorts` disabled.
- `--check` validates selection and port conflicts offline. `--doctor` contacts SSH to check the directory and Netba protocol entry point without launching applications or uploading files. The remote worker checks TCP readiness for applications with ports by default. HTTP probes are also supported. On disconnect the local supervisor reconnects according to the restart policy and reconciles sources again. Use `--no-restart` to disable retries.
- Manage services through the local session. `pid` is the local SSH process and `remotePid` identifies the remote launch process. `sync` records the latest batch’s file count, changed files, removals and payload bytes. Service logs include application output and SSH diagnostics. Stopping closes the channel. The worker terminates its process tree on EOF. During a network partition cleanup depends on SSH detecting the disconnect. A checkout lock prevents simultaneous writers.

### Sync scope and limits

- One-way sync includes common Rust, Go, JS, TS and frontend sources, assets and package manifests inside the selected member. Add templates or extra JSON using `dev.remote.include`. Filter with `dev.remote.exclude` and `dev.ignore`. Use member-relative globs. Shared libraries outside that directory are not synchronized. Selection is independent of Git and can include uncommitted files.
- The sender skips symlinks, hidden paths, common keys, dotenv files, configured environment files, `netba.json`, `netba.release.json`, dependency trees and build outputs. The worker receives the language settings needed to launch. Applications inherit the remote environment plus Netba controls, the selected environment name and configured values explicitly listed with `--remote-env KEY1,KEY2`. Values travel inside the SSH stream. Source and tool output can still contain secrets. Review the scope and use a trusted host.
- Initial connections and reconnects compare content digests. Subsequent local filesystem events trigger batched transfers of changed files. Renames count as removal and addition. The worker verifies bytes before replacing individual files and only deletes previously managed files. Restart mode rebuilds or restarts after the batch. Delegated frameworks handle HMR remotely. With `--no-watch` sync occurs only on connection. Limits per member are 100,000 files and 2 GiB of content, with 32 MiB per metadata frame.
- Checkouts persist under `.netba-dev/<id>/src` in the remote base. The local member path, name and environment determine the ID. Preview the directory using `--check --json`. Preinstall dependencies there as needed. Netba does not run package installation. Sources and tool caches survive shutdown. Remote edits never flow back to the local machine.

## Environments and Docker dependencies

This standalone API waits for MySQL and Redis. Add `DB_PASSWORD=your-app-password` to both `.env.local` and `.env.test` at the project root. Put `MYSQL_ROOT_PASSWORD=your-separate-admin-password` in `.mysql.env`. Use private development values and add all three files to the project’s `.gitignore`. Connect as user `demo` to database `demo`. In `netba.json` use the following settings.

```json
{
  "name": "api",
  "dev": {
    "defaultEnvironment": "local",
    "envFile": ".env.local",
    "env": {"LOG_LEVEL": "debug"},
    "port": 9000,
    "services": {
      "db": {
        "type": "mysql",
        "envFile": ".mysql.env",
        "env": {
          "MYSQL_DATABASE": "demo",
          "MYSQL_USER": "demo",
          "MYSQL_PASSWORD": "${DB_PASSWORD}"
        }
      },
      "cache": {"type": "redis"}
    },
    "environments": {
      "local": {},
      "test": {
        "port": 9100,
        "envFile": ".env.test",
        "env": {"LOG_LEVEL": "warn"},
        "services": {
          "db": {"port": 13306, "persist": false},
          "cache": {"port": 16379, "persist": false}
        }
      }
    }
  }
}
```

```sh
netba dev --env test --check --json
netba dev --env test --doctor
netba dev --env test -d --wait
netba dev status db
netba dev logs cache -f
netba dev restart cache
netba dev stop
```

### Selecting settings and variables

- `--env NAME` takes precedence over root `dev.defaultEnvironment`. With neither set, Netba uses the base configuration. Declare the selected name in root `dev.environments`. Its settings merge recursively into `dev`. Objects merge by key, arrays and scalar values replace previous values, and `null` removes a key. Workspace members can override their own ports, dependencies or variables in a matching member `dev.environments` entry. Launch flags take precedence.
- External applications inherit process variables, then apply root `envFile`, root `env`, member `envFile`, member `env` and `--env-file FILE` in that order. Netba finally sets its control variables, selected `NETBA_ENV`, configured listening address and port, and direct container endpoints. Applications get independent environments. These overrides do not apply to compilers, embedded UI or the gateway. Service restarts reuse the snapshot. Relaunch the session to switch environments or reload files.
- Resolve root, service and CLI files inside the project root, and member files inside the member directory. Use UTF-8 files up to 1 MiB with one `KEY=value` per line. Optional `export ` prefixes and matching single or double quotes are supported. Blank lines and full-line `#` comments are ignored. The last definition wins. Values are literal, with no scripting, escapes or multiline expansion.
- Use a string map for `env`. Only JSON values expand `${KEY}` references. Lookups check the CLI file, current settings’ file, previously resolved root variables and the parent process, in order. Sibling keys in the same map are unavailable. Missing references fail planning. Keys use ASCII letters, digits and underscores and cannot start with a digit. Netba control variables, cache token and dependency directory are reserved.
- Containers receive only their own `envFile` and `env` entries. Reference shared values explicitly. Keep service credentials in separate files. The plan lists names under `envKeys`. Netba sends values via a temporary Docker environment file and removes it after receiving the container ID. Docker administrators can inspect container variables. Application and image output goes directly to logs. Keep secrets out of arguments and output.

### Running containers

| Type | Default image | Container port | Readiness check | Default persistent directory |
| --- | --- | --- | --- | --- |
| `mysql` | `mysql:8.4` | 3306 | MySQL v10 greeting | `/var/lib/mysql` |
| `redis` | `redis:7-alpine` | 6379 | PING returns PONG | `/data` |
| `docker` | Set `image` | Set `containerPort` | TCP | Enabled with `dataDir` |

- Only selected containers need the Docker CLI and a running local engine. Check that your Docker context points to this machine. The first launch may pull images. `--check` works offline and `--doctor` queries the Docker server version once. Published ports bind to `127.0.0.1`. The host `port` defaults to `containerPort`. Containers have no HTTP gateway routes. The Redis preset uses no password and assumes a trusted workstation. MySQL requires a nonempty `MYSQL_ROOT_PASSWORD`. Its greeting does not verify credentials.
- Each entry in `dev.services` accepts `type`, `image`, a `command` argument array, `port`, `containerPort`, `envFile`, `env`, `dataDir`, `persist`, `dependsOn`, `health`, `restart` and `readyTimeoutMs`. For example, add `"webtest":{"type":"docker","image":"nginx:alpine","containerPort":80,"port":8181,"health":{"type":"http"}}`. Netba passes arguments directly to the image entrypoint. Container readiness defaults to 120 seconds including pulls. The usual `--ready-timeout` and `--no-restart` options apply.
- All services start by default. A standalone application waits for all containers unless it lists a nonempty `dev.dependsOn`. In a workspace, define containers in root `dev.services` and add `"dev":{"dependsOn":["db","cache"]}` to each consuming member. Use `--only api` to include its dependencies or `--only db,cache` for just the databases. Direct consumers receive `NETBA_SERVICE_DB_HOST`, `NETBA_SERVICE_DB_PORT` and corresponding cache variables. Service names become uppercase with dots and hyphens replaced by underscores.
- Status shows the local Docker CLI PID. Netba stops containers by the full ID from the current launch. Docker removes them on exit. Named volumes are scoped by project path, environment and service name, and survive stops and restarts. MySQL initialization settings only apply to an empty data directory. Use `persist:false` for scratch instances that discard data on each restart. Parallel environments need distinct `--session` names, environments and ports. After a forced owner exit, compare `docker ps -a --filter label=io.netba.dev=true` with the planned names. Netba never adopts a conflicting container or removes named volumes.

## Background sessions and service controls

`netba dev` runs in the foreground by default. Start a managed workspace in one terminal and inspect or control it from another. The examples assume members named `web` and `api`. Ctrl+C ends a status or log viewer while background services continue running.

```sh
netba dev -d --wait
netba dev list
netba dev status
netba dev status api --watch
netba dev logs --tail 100
netba dev logs api -f
netba dev stop api
netba dev start api
netba dev restart web
netba dev stop
```

### Launch and discovery

- `netba dev -d`, `netba dev --background` and `netba dev start` without a service name are equivalent. Combine them with launch options such as `--project`, `--only`, `--jobs` and `--reload`. Run `--check` and `--doctor` separately in the foreground.
- The canonical project root identifies the default session. In another directory use `netba dev status --project ./path/to/project`. Alternatively, name a session with `netba dev -d --session demo`, then run `netba dev status --session demo` or `netba dev stop --session demo` from anywhere. Names allow up to 64 bytes of lowercase ASCII letters, digits, dots, underscores, plus signs and hyphens. Do not start with a dot or hyphen or end with a dot. Concurrent sessions need distinct listening ports.
- `list` shows active sessions. `list --all` includes stopped sessions. Each name retains the latest run's state and logs. A second launch of the same session fails. Management commands use session records, so a broken manifest does not prevent shutdown.
- By default the launcher returns after the owner starts and port preflight completes. Services may still be compiling. `--wait` or workspace `dev.wait: true` waits for all members to be ready together. Compilation errors or retry exhaustion during this wait stop the new session and return an error. After 120 seconds the launcher reports pending startup and how to inspect it. Background startup can continue. Specify a port for standalone external services with `--wait`.

### Status, logs and actions

| Command | Behavior |
| --- | --- |
| `dev status [SERVICE] [--watch]` | Show session, gateway, type, state, PID, port, restart count and last error. `--watch` emits changed snapshots. Use `status` to find a standalone service's name |
| `dev logs [SERVICE] [--tail N] [-f]` | Read the last 100 records by default, merging lifecycle events, compiler and application output. Follow with `--follow` or `-f`. Use `--tail 0 -f` for new records only |
| `dev stop SERVICE` | Stop the process tree, compilation, probes and watches. Its gateway routes return 503. Running consumers stay up. Editing files cannot revive a manually stopped service |
| `dev start SERVICE` | Start a stopped member and restore missing dependencies. Leave active members running |
| `dev restart SERVICE` | Stop and relaunch the named service. Start and restart acknowledge the request. Check readiness with `status --watch` |
| `dev stop` | Stop the whole session and wait for the owner to release the gateway, children and session lock |

Only services selected at launch can be controlled. Stop and relaunch the session to change membership, launch settings or routes. A background service that exhausts retries enters `failed` while other services and controls remain available. Fix the problem and use `restart` to recover. The owner stays available even when every member has stopped, until `dev stop`.

Management supports `--json`. `list` emits an array. The `services` object in `status` is keyed by name and includes `ready`, `probe`, `dependsOn`, `since` and `lastError`. `status --watch` and `logs` emit JSON Lines. Each log record has `run`, `seq`, `time`, `service`, `stream` and `message`. Times are Unix milliseconds. Both viewers exit when the current run ends.

### Storage and limits

Each background session has one owner process. Control requests use local files with no management port. State and logs live under `NETBA_HOME/dev`, defaulting to `$HOME/.netba/dev`. On Unix the session directories must be private (0700). Logs retain two segments of up to 2 MiB each, splitting long output at about 16 KiB. Background logs are line-oriented. Applications may need to flush buffered output for immediate display. Heavy output can overwrite older records. Protect this directory as application logs may contain sensitive information. Use `dev stop` for normal shutdown. Force-killing the owner can leave children behind. The CLI never signals stale PIDs.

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
- `unhealthy`, `retrying` and `failed` report probe failure, retry number and delay, and exhaustion. In the foreground, exhaustion stops the session with a nonzero exit code. An established background session keeps the other members running. `--no-restart` sets retries to zero and keeps file watching. `--no-watch` leaves failure recovery enabled. Rust and Go reuse the staged executable on retries. Missing tools and spawn errors fail immediately. In watch mode compiler errors wait for another edit.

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
- Development runs locally unless you select SSH. It skips the build worker pool, managed build outputs and release archives. Toolchains, scripts and UI previews can still generate their own files.

## Inspection and events

`--check` reads the plan without launching tools, watchers or servers. `--doctor` probes the selected toolchain or UI runtime without running application scripts. These options are mutually exclusive. Each emits one report with `--json`.

Live `--json` sessions emit JSON Lines on stdout. Application and compiler logs go to stderr. `started` marks session startup. `changed` reports a representative path for a batch. `building`, `built` and `error` track compilation. `running` and `restarted` include a process ID and generation. `exited` and `stopped` describe process and session termination. A running process may still be opening its port. NetbaUI preserves its `ready`, `preview`, `built` and `error` events.
