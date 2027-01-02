# Netba CLI command reference

[简体中文](commands.zh-CN.md) · [Installation](../README.md)

## Project operations

Use `netba COMMAND` or `netba ui COMMAND`. `netba studio` shares `init`, `dev`, `watch`, `build`, `check`, `test`, `clean`, `doctor`, `openapi`, `upgrade`, `content` and `publish`; its `dev` opens the editor unless `--no-studio` is supplied. The UI-only commands and aliases such as `new`, `run`, `package` and `generate` are not Studio commands. Editor and project-manager sessions need a separate Studio host.

| Command | Purpose |
| --- | --- |
| `new [DIR]`, `init [DIR]` | Scaffold minimal (default), shell, admin or workshop with `--template`. |
| `netba dev [--project DIR] [--type TYPE]` | [Develop a project or workspace](dev.md). Filter with `--only`, `--exclude`, `--frontend` or `--backend`. Use `--no-gateway` to skip HTTP, WebSocket and HMR forwarding. Use `--wait` for readiness, `--ready-timeout MS` for the probe deadline and `--no-restart` to disable failure retries. Inspect with `--check` or `--doctor`. |
| `netba dev --remote HOST:/DIR [--remote-only NAMES]` | [Remote development and debugging](dev.md#remote-development-and-joint-debugging) over SSH. Supports incremental sync, `--remote-bin PATH`, `--remote-env KEYS`, `--forward LOCAL:REMOTE` and `--reverse LOCAL:REMOTE`. |
| `netba dev --env NAME [--env-file FILE]` | [Select a profile](dev.md#environments-and-docker-dependencies), override application variables and manage Docker dependencies through `dev.services`. |
| `netba dev -d [--session NAME]` | [Background sessions](dev.md). Use `dev list`, `dev status [SERVICE] --watch`, `dev logs [SERVICE] -f`, `dev start SERVICE`, `dev restart SERVICE` and `dev stop [SERVICE]`. |
| `ui dev`, `run` | Start the application preview. Add `--reload` for live refresh. |
| `watch` | Rebuild on changes without opening a listener. Stop with Ctrl+C. |
| `netba build [--target OS-ARCH,...] [--jobs N]` | [Build Rust, Go, JS, TS and NetbaUI](build.md). Use `--check --json` to preview or `--debug` for development. |
| `netba build --list-targets [--type rust]` | List platforms offline. Use `netba build --doctor --json` to inspect the selected projects' toolchains. |
| `netba build --project-target api=linux-armv7,linux-riscv64 --project-target worker=host` | Set targets per workspace member. Combine with `--only` to filter projects. |
| `netba build --incremental --json` | Order members with `dependsOn`. Use `--rebuild` to refresh or `--no-cache` to disable shared caching. |
| `netba build --remote-cache ci@cache:/srv/objects --cache-required` | [Share verified products between machines](build.md#remote-caching-and-distributed-builds). |
| `netba build --worker ci@builder:/srv/project --worker local` | Rotate tasks across provisioned checkouts. |
| `netba build --worker ci@builder:/srv/jobs --sync-source --schedule smart --worker-retries 2` | [Sync sources and dependencies](build.md#ssh-workers). Inspect workers with `--doctor --worker ci@builder:/srv/jobs`. |
| `netba build pool workers.json list --json` | Inspect a [worker pool](build.md#worker-pools-and-dynamic-scheduling). |
| `netba build --worker-pool workers.json --sync-incremental --progress --cache-max-age 14` | Balance tasks dynamically, retain source blobs on trusted workers and prune old cache entries. |
| `netba build --target linux-amd64,linux-arm64 --shard 1/2` | Partition CI builds and share snapshots for release. |
| `netba release --reuse-build` | Require verified hits. Use `release --incremental` to compile missing products. |
| `netba ui build [--manifest]` | Compile production pages and assets. Use `--analyze` for optimization details. |
| `check [--deep]` | Validate without publishing. Deep checks compare a previous production build. |
| `test` | Check the rendered pages for accessibility and deprecated markup. |
| `clean [--check]` | Preview with `--check`. Otherwise remove unchanged managed outputs. Preserve other files and the ownership ledger. Modified managed files block cleanup. |
| `compile FILE [-o FILE]`, `analyze` | Compile one page or inspect the site without publishing. |
| `generate [openapi]`, `openapi` | Discover, preview or synchronize OpenAPI and Swagger pages. See `netba openapi --help`. |
| `content [--write]` | Review or apply site content updates. |
| `upgrade [--rollback ID]` | Review changes to generated files. Use `--write --expect HASH` with a reviewed plan. |
| `publish` | Apply managed content, build and verify the application. |
| `netba release [DIR]` | [Release Rust, Go, JS, TS or NetbaUI](release.md). Use `--target`, `--project-target`, `--jobs` and `--only`. Inspect the plan with `--check`. |
| `netba release push DIR`, `netba release pull NAME VERSION DIR` | [Distribution, installation and rollback](distribution.md) via `--github OWNER/REPO` or `--registry PATH_OR_URL`. |
| `netba install --release DIR`, `netba update --release DIR` | Switch the local registration. Restore with `netba rollback NAME VERSION`. |
| `netba deploy HOST:/ROOT --release DIR` | Deploy a verified application. Restore with `netba rollback HOST:/ROOT ID`. |
| `netba deploy --hosts hosts.txt --release DIR --canary 10% --batch-size 2` | [Rolling updates, canaries and cluster recovery](rollout.md) in inventory order with automatic recovery in reverse batch order. |
| `netba deploy --hosts hosts.txt --release DIR --lb lb.json --canary 1 --traffic-steps 5,25,50 --canary-wait 30` | [HAProxy draining and weighted canaries](traffic.md) with per-step checks and automatic version and weight recovery |
| `--service api --health-url http://127.0.0.1:8080/ready` | [Restart and check readiness](distribution.md#service-restarts-health-checks-and-automatic-rollback) on SSH deploy or rollback. Failures trigger recovery. Preview with `--check --json`. |
| `package DIR`, `ui release DIR` | Create a verified release in a new directory under an existing parent. Optional `--ssr FILE`. |
| `serve`, `preview` | Read the published site. Use `--check` to verify or `--ssr FILE` for a private route configuration. |
| `deploy HOST:/ROOT --check`, `rollback HOST:/ROOT ID` | Plan a static deployment or activate an earlier release. Removing `--check` from deploy uses SSH and tar to switch a dedicated Linux release store. |
| `dist`, `embed` | Build a NetbaUI distribution from source or generate bindings under Cargo OUT_DIR. |
| `doctor` | Check the installed runtime and any explicit or local configuration. |
| `studio`, `studio dev`, `studio projects DIR` | Open the editor or a project directory. Host priority is the absolute NETBA_STUDIO_BIN override, a sibling netba-studio-host, then the studio registration. |
| `help [COMMAND]`, `version` | Also available as `--help` and `--version`. Use `netba ui --version` for the embedded UI version. |

`analyze` checks without publishing and reports per-page transfer estimates, including reachable lazy assets; `build --analyze` publishes and adds optimization decisions. `test` fails when its accessibility or obsolete-markup audit finds NB7 warnings.

## Content publication

`content`, `content --write` and `publish` check routes against handwritten and generated pages, directory indexes, extensionless aliases and dynamic parameters. All articles, including drafts, reserve `index`, `404` and `error` for the site. Company sites also reserve `news`. Journals reserve `topics` and `search`. Pagination starts at `page-2`, leaving `page-1` and `page-02` available. Existing numbered articles in the previous collection keep their URLs until pagination needs them.

`content --write` and `publish` recheck the workspace revision, article list, route sources and generated content under the write lock, including when there are no edits. They check inputs before and after installation, keeping output backups until validation succeeds. A failed operation rolls back its own changes and reports conflicts with external edits. If a check fails, review the current inputs with `netba content --json` before retrying. Generated pages and includes follow the configured `src`, `pages` and `layouts` directories. Tags are trimmed and deduplicated in first-seen order with case preserved.

Builds, publication and cleanup share a lock beside the ownership journal, named `.dist.netbaui-state.lock` for the default output directory. Keep the original lock file in place. Do not link, rename or delete it while commands are running. If the configuration changes while waiting for the lock, review it and retry the command. The OS releases the lock when the process exits. Read-only checks use an existing lock without creating one.

If the history journal cannot be created, no source changes are written. A complete rollback removes its pending record. A partial rollback keeps the record and marks it `rollbackIncomplete`. After an interruption, the next write removes pending records only when their original source root, files and directories match. If archiving fails after a successful write, the CLI reports a warning on stderr or in the JSON `warnings` array. Keep the indicated `.netbaui/history/*.pending.json` file for recovery. Recovery rejects incomplete file entries and leaves the original journal in place. Check the saved files before retrying. New records belong to the configured source directory. Switch back to that directory before restoring them. For older records without a source directory, check the current `src` before restoring.

## Releases and deployment

On Windows, Linux and macOS, `release` and `package` refuse to replace an existing destination, even if it appears during the build. Treat each release as immutable. Before returning a static file or a 304 response, `serve` verifies the selected representation against its manifest. A mismatch returns HTTP 500 with `Cache-Control: no-store` and no ETag. Restore the verified file or restart the server with a new release.

`serve` retains up to 32 MiB in memory and 128 MiB in temporary files per site. It preloads individual bodies up to 8 MiB. On demand, responses up to 16 MiB use memory and larger responses use private files. CLOCK eviction gives recently reused responses a second chance. Active readers keep their own snapshots through eviction. GET, HEAD and conditional requests check the opened file's identity and timestamps. Changed or uncertain metadata triggers full verification.

`serve` and `preview` require a published site with a manifest, such as the result of `netba build --manifest`. The default output directory is `dist`, with listener `127.0.0.1:4177`; `--out-dir`, `--host`, `--port` and `--base` select the site and listener. `--check` verifies without listening or fetching SSR data, and is required for `--json`. Keep the `--ssr` route file outside the public directory; SSR requires `.nbhtml` templates, an explicit build base and the configured origin variable.

Single-host `deploy` and `rollback` accept `--connect-timeout SECONDS` (SSH connection, default 15) and `--timeout SECONDS` (total, default 300). Use positive whole seconds. Verification, staging, tar and SSH share the total budget. If SSH times out, check the remote `current` link before retrying. The switch may already have completed.

Use non-interactive SSH, a dedicated, initially empty Linux directory, and verify the SSH host key in advance. Deployment includes only manifest-listed public static files; application APIs, SSR servers and the editor are separate. After verification, installation and rollback set public directories to `0755` and public files, including compressed variants, to `0644`. The operator controls traversal permissions on the deployment root and its parents.

## Configuration and automation

Explicit options override the selected configuration, followed by SDK defaults. Use `--config FILE` in place of netbaui.config.json. Project paths are relative to that file. Use `--ui-root DIR` only with a matching version, export table and runtime files.

Project overrides include `--src`, `--pages`, `--out-dir`, `--base`, `--host` and `--port`; build modes include `--asset-mode auto|full`, `--html-mode readable|compact|minimal`, `--css-mode full|shared|page` and `--js-mode modules|shared`. The Boolean options `manifest`, `minify`, `strict`, `manual`, `optimize`, `max-compress` and `precompress` accept `--NAME` or `--no-NAME`. Supported options depend on the command; for example `serve` accepts only site and listener overrides, and single-file `compile` accepts `-o`/`--output`. Consult `netba ui --help` and `netba serve --help`.

OpenAPI accepts UTF-8 OpenAPI 3.0/3.1 or Swagger 2.0 JSON/YAML files and HTTP(S) URLs. `--list` discovers resources without a project; a normal invocation previews a plan, `--check` reports pending changes, and `--write --expect HASH` applies a reviewed plan. `--batch FILE` selects a batch manifest; the default is `netbaui.openapi.json` beside the configuration. `--list`, `--check` and `--write` are mutually exclusive.

```sh
netba openapi api.yaml --menu --json
netba openapi api.yaml --menu --write --expect REVIEWED_HASH
netba openapi api.yaml --menu --check --json
netba upgrade --check --json
```

Place `--json`, `--help` (`-h`) and `--version` (`-v`) before or after the command, before any `--` terminator. Support for `--json` depends on the command; for example, interactive editor sessions and a running release server do not accept it. Supply `--json` only once. Arguments after `--` stay literal. Closing a pipe preserves the command status. Other stdout errors are reported on stderr and return 1.

Inspect the plan and replace REVIEWED_HASH with its planHash before writing. Review again if the inputs change. Status 0 indicates success, 1 failure and 2 pending OpenAPI or upgrade changes. Source diagnostics retain their NB codes, one-based positions and UTF-16 columns. `--json` preserves command-specific payloads. Development and watch sessions emit one JSON object per event, with an event name and applicable url, report, message or error fields. Editor sessions, Cargo directives and long-running release servers use their own text protocols. `--quiet` suppresses normal text, preserving errors and requested JSON. `--verbose` adds command and working directory details to stderr. The two switches conflict.

## Local product management

Use a trusted installed executable. Save a descriptor such as the following in product.json, adjusting the path, version and arguments to the actual program. Use an absolute executable path on Windows too.

```json
{"schema":1,"name":"db","version":"1.0","executable":"/opt/netba/db","actions":{"status":["status"],"logs":["logs"]}}
```

```sh
netba install product.json
netba list --json
netba info db
netba status db
netba logs db -- --tail 30
netba update product.json
netba uninstall db
```

Install creates a registration and update replaces an existing one. Uninstall removes only the descriptor. The registry uses the products directory under an absolute NETBA_HOME or the user's .netba directory. Names start with a lowercase letter and allow lowercase ASCII letters, digits and hyphens up to 64 bytes. Register the Studio host under studio with an empty actions object.

Registration, updates and removal take an exclusive lock on `products/.lock`. Product lookups and listing share a read lock when the file exists. The OS releases the lock when the process exits. Leave the file in place, including after the last uninstall.

Only declared start, stop, restart, status and logs actions can run. The CLI passes `--json` after the registered action and before forwarded arguments. For example, `netba logs db --json -- --tail 30 -- access` runs the configured program with `logs --json --tail 30 -- access`. Arguments after the first `--` go directly to the program without a shell. The program controls output and exit status and must implement `--json` if requested. Descriptor registration never downloads software. Use release archives for managed installations. Package signing and system service setup remain external.
