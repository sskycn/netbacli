# Toolchain migration and rollback

[中文文件清单](migration.zh-CN.md) · [Commands](commands.md)

The revisions, counts and timings below describe the historical migration baseline, not a claim that the current checkout has passed those same tests. Re-run the checks against the versions being released.

## Source audit

The starting revisions are NetbaUI 9e668bb, NetbaStudio 9bd9085 and NetbaCLI 9c7f876. The former CLI linked Studio and the UI SDK. Studio pinned the same compiler. Cargo builds embedded selected UI assets and scaffold sources from that checkout. The migration removes both upstream Rust dependencies from the CLI.

| Former owner and paths | Current owner and contract |
| --- | --- |
| NetbaUI compiler/rust/src/components, compose, html, parser | netba-compiler with the original netbaui_compiler import |
| project/config, graph, restart, output, analysis, verify, audit | The project feature, with the same graph, output checks and diagnostics |
| project/assets, transform, pack, controllers, chunks, ssr and encoding | Compiler and encoding packages, with the original optimization passes |
| dev_support, dev, init, diagnostic, media, distribution and bridge | SDK callbacks, templates, diagnostics, runtime exports and versioned Node bridge |
| build.rs, SDK tests, fixtures and benchmark-production | CLI compiler directory and the UI integration runner |
| NetbaUI src, examples and compiler/src | UI framework, consumer examples and Node adapter remain in NetbaUI |
| Studio tools, runtime, report, build, templates | netba-tools, including typed commands and publishing |
| Studio designer and workspace | Shared project model, generators, review transactions, history and locks in netba-tools |
| Studio core, editor, web, projects, batch and draft mutations | Independent netba-studio-host using the editor-api feature |
| CLI process, serving and deployment | netba-cli, with a separate local netba-manager registry |

## Order of operations

1. Preserve the previous commits and an installed kit. Work on disposable copies.
2. Establish the workspace and copy the compiler with pinned inputs. Run HTML-only and full project tests.
3. Transfer the shared tools. Keep editing, user decisions and draft recovery in Studio. Test both with and without editor-api.
4. Verify compatibility aliases, JSON, exit codes, preview, packaging and file ownership. Compare archived and candidate kits on independent temporary projects.
5. Pin the verified CLI commit from Studio and validate that Git dependency from a clean source tree. Remove old sources only after compatibility checks. Publish the CLI dependency first.
6. Register other installed products only through trusted local descriptors. Product-specific download, verification and installation policies are separate work.

Run `node scripts/test-ui.mjs /path/to/netbaui` with NETBA_BIN set to the absolute candidate executable. It stages test fixtures temporarily, checks 701 golden cases and exercises the SDK, build, serve and embedding paths. In the Studio checkout run `node scripts/compare-tools.mjs /path/to/archived/netbastudio`. An archived CLI copy named netbastudio selects the legacy grammar. Keep its original ui/ next to it. This compares four templates, file digests and 43 pairs of commands with an empty PATH.

## User migration

Replace netbaui-rs or pnpm exec netbaui with netba ui, and netbastudio with netba studio. For scripts that cannot change immediately, use a hard link or copy of the installed executable under the old name beside its matching runtime. Refresh it after upgrading. Use netba studio projects DIR for the previous project manager. Plain netba dev detects the project language. Use netba ui dev to force UI preview. The old NETBASTUDIO_BIN setting is ignored. NETBA_STUDIO_BIN selects a separately installed host.

Keep netbaui.config.json, sources, ownership ledgers, .netbaui history, drafts and browser storage. Stop sessions before changing versions. To revert, use the previous complete kit and matching UI, or restore the three baseline revisions in separate checkouts. Switching kits cannot undo application edits. Preview a generator rollback with netba upgrade --rollback ID and review its hash before writing.

The historical comparison also reported 701 golden cases and 117 compiler, preview, packaging and embedding tests, plus four matching templates and 43 command pairs. macOS installation and Linux static deployment, switching, rollback, ownership and integrity were checked; the native build and packaging matrix covered Windows, Linux and macOS. See the [benchmark notes](compiler-benchmark.md) for the local measurement conditions.

Additional Linux smoke testing used the locally installed Rust 1.99.0 cross target. An x86_64 Linux host ran both binaries with an empty PATH in a temporary installation. It exercised the runtime, shell template, full and incremental builds, deep check, test, upgrade check, packaging, publishing, managed cleanup, product registration, editor and application preview. The release CI toolchain remains 1.100.0.
