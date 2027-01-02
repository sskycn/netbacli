# Architecture

[简体中文](design.zh-CN.md) · [Source mapping](migration.md) · [Commands](commands.md)

The Cargo workspace uses nine packages. Related stages that exchange a mutable project graph stay in one crate. This keeps incremental invalidation, output ownership and diagnostic locations consistent across the CLI and editor.

| Package | Responsibilities | Dependencies inside the workspace |
| --- | --- | --- |
| netba-cli | netba process, options, output, signals, release server, deployment and editor launch | netba-tools, netba-compiler, netba-manager, netba-build, netba-dev, netba-release |
| netba-build | [Multi-language builds](build.md), providers, targets, parallel scheduling, file collection and managed outputs | netba-lock |
| netba-dev | [Local development](dev.md), watch policies, child process supervision and lifecycle events | netba-build |
| netba-release | Versioned publication, streaming archives, digests, bundle verification and installation | netba-build |
| netba-tools | Shared commands, project metadata, OpenAPI, templates, review, upgrades, history, publishing and runtime verification | netba-compiler, netba-lock |
| netba-compiler | HTML components, SWC transforms, project configuration, dependency graph, cache, assets, CSS, JS, SSR plans, watch and preview | optional netbaui-encoding and netba-lock |
| netbaui-encoding | Compression and wire encoding | none |
| netba-manager | Product descriptor validation and local registration | netba-lock |
| netba-lock | Shared and exclusive file locks, file identity checks, no-replace renames | none |

Development plans reuse build providers and workspace validation. Each selected member has an independent supervisor. The session shares cancellation, compiler capacity and an event sink. The runtime graph reuses build topological sorting with independent `dev.dependsOn` edges. Dependencies wake waiters through condition variables. Gateway requests read atomic readiness flags. Probes share an on-demand Tokio runtime and track failure counts and deadlines per generation. Retries reuse the last successful command and staged executable. The CLI supplies process signals and the embedded UI host. The optional gateway runs one Tokio thread with a pooled HTTP/1.1 client. It streams bodies and tunnels WebSocket upgrades using routes resolved before startup. Native compilation stages a new executable before stopping the previous process tree. Unix uses process groups and Windows uses Job Objects.

Each remote application uses a single OpenSSH connection for forwarding, incremental transfers and lifecycle events. The local supervisor owns retries and gateway readiness. A remote worker reconstructs the native launcher and runs probes on the target. The build transport supplies bounded framing, path checks, file transfer and hashing. The worker verifies batches in a staging directory and commits an index for the next connection. Channel EOF cancels remote children.

Environment resolution happens once per session. Only external applications receive the merged variables. Each selected Docker service gets its own explicit set. The planner puts applications and containers in the same dependency graph. Attached Docker CLI processes reuse supervision, retry budgets and logging. MySQL and Redis probes use the existing async runtime. Per-generation container IDs scope cleanup.

Background development runs the same engine in a detached CLI process per session. A private directory under `NETBA_HOME/dev` holds an advisory owner lock, atomic state snapshots, serialized requests and two rotating log segments. Each request carries the run ID and a unique serial. The owner accepts lifecycle operations only on the original selection. Per-service cancellation interrupts compilation, probes, dependency waits and UI previews. Stopped members sleep on a condition variable. Foreground runs bypass storage and log capture.

Builds and releases use the same planner and providers. The target registry drives listing, validation, toolchain checks and command generation. Tool probes run for `build --doctor` and on demand for smart scheduling. Preparation runs once per project in each dependency level. After that level is ready, a bounded pool draws one target per member per round. Plan indices determine staging directories and result order. Builds install files by project, target and profile. Releases archive the same file set directly. A CLI callback provides NetbaUI support without linking the UI compiler into the generic engine.

The graph module validates dependencies by topological sorting. A reverse pass selects prerequisites. The engine synchronizes levels and stages upstream files. The cache hashes sources per project, then binds each target to its arguments and upstream digests. Writes and checks use streaming SHA-256. After all tasks succeed, directory moves commit individual snapshots under the project lock. Managed outputs and releases keep separate installation transactions.

The remote module partitions plans, assigns tasks at each dependency level and transfers snapshots to operator-selected endpoints. The fleet shares one lazy capability report per build and records load and failures while jobs run. Workers re-plan one member in a checkout or temporary source tree, using verified direct dependencies supplied by the coordinator. Full transfers rewind the staged request on retry. Incremental transfers share a manifest per member and negotiate missing digests per attempt. The cache wire decoder stages both worker and store responses privately before local verification. Fingerprints use workspace-relative names and account for namespace, target and ABI constraints.

The pool is a snapshot of operator settings. The scheduler reserves slots under a mutex and sleeps on a condition variable until capacity returns. Worker replies carry optional load samples. The source store pins hits between SSH requests. Both stores share eviction rules under their respective locks. Only monitored builds start a heartbeat thread.

[Distribution, installation and rollback](distribution.md) uses CLI adapters for directories, HTTP and GitHub. netba-release verifies manifests, archives and extracted files. netba-manager compares the previous registration under its write lock before switching versions. UI sites and applications share SSH transport and atomic activation with separate stores. Only the operator supplies service and probe settings. A single remote directory lock covers activation, optional systemd restart and HTTP readiness. One recovery attempt reuses verification and activation in the same SSH session.

[Rolling updates, canaries and cluster recovery](rollout.md) share one prepared archive. Each SSH process opens an independent file handle. Batches run concurrently within a fixed limit and join before promotion. Under the directory lock each host records the operation identifier and predecessor, then checks ownership on recheck and recovery to reject stale requests.

[HAProxy draining and weighted canaries](traffic.md) use a separate traffic module. The scheduler owns batches, observation windows and recovery order. The traffic module snapshots weights, calculates group shares and verifies live state. The HAProxy adapter uses standard library sockets for Runtime API commands.

[Local releases](release.md) expand projects and targets into ordered tasks. Workers share a bounded queue and stage each task separately. The coordinator locks canonical project roots in sorted order and commits one verified output directory. The service packager follows installed production dependencies and keeps conflicting versions nested. Rust, Go and Node modules define tool arguments and artifact sources. Execution stages files privately and hashes archives as they are written. The CLI adapts NetbaUI to its existing compiler checks. All providers share the final no-replace installation step.

UI publication acquires locks in order, starting with the workspace writer, then the draft index when needed, then the output directory. Product registration uses a separate lock. A one-shot build can verify a cache hit under a shared lock. On a miss it releases that lock before taking the exclusive lock and rechecking configuration, pages and the journal. `build_verified` keeps the reserved output locked through verification. `build_guarded` keeps the reservation until its project is dropped, so a caller can finish a source transaction. A retained project releases its reservation after each `build` attempt, including failures.

## Hosts and results

The compiler preserves the Rust library name `netbaui_compiler`. Default features support HTML compilation alone. The project feature adds the site SDK. [SDK tests](../compiler/rust/tests/sdk.rs) and [tool tests](../crates/netba-tools/tests/tools.rs) are executable consumer examples. Set ProjectOptions.cwd and ui_root explicitly for embedding. execute accepts a typed Command. `ToolReport` separates `data`, `output`, `diagnostics` and `status` (`Success`, `Failure` or `Pending`). `execute` returns `Result<ToolReport, String>`; construction errors reach the host separately, while completed operations can return a failure or pending status. `execute_for_output` can skip structured build data for text-only hosts. The host owns streams and exit codes.

Development owns a project, an optional preview and a request channel. The host receives Ready, Preview, Built, Warning and Request events in the build loop. Send Message::Stop through sender() to stop. Synchronous commands return when the current operation finishes. Transactions retain validation, conflict checks and rollback. No shared library installs signal handlers or exits the process.

Studio pins netba-tools with editor-api. It owns its HTTP host, interactive editing, drafts and browser assets. The launcher validates the runtime and passes an EditorSession JSON argument with `--netba-session-v1`. Unix replaces the process. On Windows a private pipe tells the host to shut down if the launcher terminates. The product registry never resolves executables from a project's configuration.

## Inputs and releases

NetbaUI owns its sources. To refresh a CLI release run `node scripts/snapshot-ui.mjs /path/to/netbaui` against a reviewed commit. The script reads tracked files at HEAD, records the revision in compiler/runtime.json, exports the assets and regenerates crates/netba-tools/runtime.json. Review both changes and repeat the integration suite. Normal builds use the snapshot and validate version, package exports and CSS/JS hashes. They require no sibling directory, editor checkout or Git dependency.

The public output is ordinary HTML, CSS, ES modules and assets. Keep private routes, project state and editor journals outside it. Static sites do not need a Netba process. SSR and API features require their corresponding servers.
