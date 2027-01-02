# 本地发布

[English](release.md) · [命令手册](commands.zh-CN.md) · [制品分发、安装与回滚](distribution.zh-CN.md)

在可信项目根目录执行 `netba release`。用 `--project DIR` 选择其他项目。可按平台并行构建 Rust 和 Go，联合发布多个项目，打包 JS 和 TS 静态文件或 Node 服务，NetbaUI 生成可供 `netba serve` 读取的站点。命令不会创建 Git 标签、上传文件或切换线上版本。

```sh
netba release --check --json
netba release
netba release releases/rc1 --release-version 1.2.0-rc.1 --archive zip
netba release --project ./backend --type go --test --no-archive
```

`--check` 读取配置、项目清单和可用的 Git 元数据，列出目标、产物格式和外部命令。它不会创建目录、获取写锁、安装依赖、运行测试或构建，也不保证工具已安装或目标目录可写。实际执行时，外部工具可以运行项目代码。仅在信任项目及其依赖时执行。

## 类型与工具链

`--type` 优先于配置文件中的 `type`。未指定时只识别项目根目录，多个候选类型必须显式选择。外部项目使用 PATH 中的工具，无需 NetbaUI 运行库。

| 类型 | 识别文件 | 发布内容 |
| --- | --- | --- |
| `rust` | Cargo.toml | Cargo 的 release 二进制目标，按构建消息收集实际路径。需要支持 `--target=host-tuple` 的 Cargo。项目根目录有 Cargo.lock 时默认加 `--locked`。 |
| `go` | go.mod | 用 `go build` 构建一个 main 包。优先根目录 main.go，其次唯一的 cmd/*/main.go，否则构建根包。多个 cmd 入口用 `go.main` 选择。默认 `-trimpath -ldflags="-s -w"`。 |
| `js`、`ts` | package.json，另有 tsconfig.json 时识别为 ts | 运行构建脚本，收集静态目录的内容，默认脚本为 build，目录为 dist。TypeScript 编译由脚本负责。 |
| `netbaui` | netbaui.config.json | 内置编译和完整性校验，输出站点及 netbaui-manifest.json。支持 `--ssr FILE` 等 UI 选项。 |

`--test` 在外部项目构建前执行 Cargo 测试、`go test ./...` 或包管理器的 test 脚本。JS/TS 按 `node.packageManager`、package.json 的 `packageManager`、锁文件、npm 的顺序选择工具。支持 npm、pnpm、Yarn、Bun。锁文件冲突时显式选定工具。默认复用本地依赖。只有 `--install` 才会在测试和构建前按锁文件安装依赖。npm 使用 `ci`，现代 Yarn 使用 `install --immutable`，Yarn 1 请在 package.json 声明 `yarn@1.x`，其余使用 `install --frozen-lockfile`。

JS/TS 的构建脚本应维护独立的公开输出目录并移除旧文件。Netba 收集目录中已有的文件，不会自动清空它。请把发布目录放在构建目录和附加文件目录之外。

## 配置

优先读取项目根目录下的 `netba.release.json`，缺失时读取[共享构建配置](build.zh-CN.md) `netba.json`。两者不会合并。发布使用 release 模式，忽略 `build.profile` 和 `build.outDir`。可用 `--release-config FILE` 替换它。相对路径以项目根目录为准。UI 的 `--config FILE` 仍指向 UI 配置，显式站点输出目录相对于该配置。未知字段和不匹配的语言配置会报错。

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

`rust.package` 选择工作区包，`bins` 为空时构建所选包的全部二进制。若子包版本只写在子目录的 Cargo.toml，可用 `--project` 指向该目录或显式指定版本。发布 Netba CLI 自身的完整工具包仍使用 `node scripts/build.mjs --pack`，通用 Rust 发布仅收集二进制和显式附加文件。

Go 配置示例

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

`ldflags` 替换默认值，支持 `${name}`、`${version}`。本机构建省略 `cgo` 时尊重 Go 环境。

JS/TS 配置示例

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

## 多平台和并行构建

```sh
netba release --target linux-amd64,linux-arm64,windows-amd64 --jobs 3
netba release --all --check --json
netba release --only api,web --jobs 2
netba release --only api,worker --project-target api=linux-armv7,linux-riscv64 --project-target worker=host --jobs 3
```

单项目可在配置中设置 `"targets": ["linux-amd64", "linux-arm64"]`。未配置时构建本机目标。默认构建所有已配置目标，`--all` 额外要求每个选中的原生项目都已配置目标，避免在 CI 中意外回退到本机。`--target` 覆盖配置，不能与 `--all` 同用。多个目标用英文逗号分隔。

| 目标名 | Rust | Go |
| --- | --- | --- |
| `linux-` 加 amd64、arm64、386、armv5、armv6、armv7、riscv64、loong64、ppc64、ppc64le、s390x | GNU | 支持 |
| 上一行除 s390x 外的目标加 `-musl` | musl | 不支持 |
| `linux-` 加 mips、mipsle、mips64、mips64le | 不支持 | 支持 |
| `darwin-` 加 amd64、arm64 | Apple Darwin | 支持 |
| `windows-` 加 amd64、arm64、386 | MSVC | 支持 |
| `windows-amd64-gnu`、`windows-386-gnu` | GNU | 不支持 |
| `freebsd-` 加 amd64、arm64、386 | FreeBSD | 支持 |
| `android-` 加 arm64、armv7、amd64、386 | Android | 支持 |
| `wasm32-wasi`、`wasm32-web` | wasm32-wasip1、wasm32-unknown-unknown | wasip1/wasm、js/wasm |

用 `netba build --list-targets` 查看完整映射。别名包括 `macos`、`win`、`x86_64`、`x64`、`aarch64`、`i686`、`armv7l` 和 `riscv64gc`。`host` 表示本机。Go 的 armv5、armv6、armv7 分别设置 `GOARCH=arm` 和对应的 `GOARM=5/6/7`。Rust 本机构建使用 Cargo 的 host-tuple。请提前准备交叉编译所需的标准库、链接器、SDK 和依赖。

`--project-target` 仅覆盖指定的 Rust 或 Go 成员，优先于 `--target`，与 `--all` 互斥。用 `netba build --doctor --build-config netba.release.json` 检查指定发布配置，传入与发布相同的成员和目标选项。参见[工具链配置](build.zh-CN.md#目标与工具链检测)、[Rust 平台支持](https://doc.rust-lang.org/rustc/platform-support.html)和 [Go 架构参数](https://go.dev/doc/install/source)。

`--jobs` 覆盖 `jobs`，范围 1 到 64。默认取可用 CPU 数和 4 中的较小值，实际并发数不超过任务数。设为 1 可串行排查。并发时按任务分配 Cargo 和 Go 的并行预算。Cargo 使用 `target/netba-release/<目标>/<成员名>/` 下的独立缓存，若设置了 CARGO_TARGET_DIR 则以它代替 target。首次并行构建会填充缓存。

## 复用构建产物

```sh
netba build --release --incremental --only api --test
netba release --reuse-build --only api --release-version 2.1.0
```

示例使用同一工作区的 Release 模式和目标。若有两份配置，可在构建时加 `--build-config netba.release.json`。严格复用要求每个目标和上游都命中并通过内容校验，失败时不编译、不生成版本目录。不能同时指定 `--install` 或 `--test`。需要自动补构建时改用 `release --incremental`。

发布重新读取 `include`、生成归档、`release.json` 和校验清单。版本号只影响包名时可复用原产物，注入 Go 链接参数时需匹配构建版本。了解[增量构建与项目依赖](build.zh-CN.md#增量构建与项目依赖)。

跨机器发布时，在新检出目录运行 `netba release --reuse-build --remote-cache ci@cache:/srv/objects --cache-namespace store-v1`，并使用与构建时一致的目标。普通发布的各依赖层支持 `--worker`、`--sync-source`、`--schedule smart` 和 `--worker-retries N`。重试仅用于构建阶段。详见[远程缓存与分布式构建](build.zh-CN.md#远程缓存与分布式构建)。

例如 `netba release --worker-pool "$HOME/netba-workers.json" --sync-incremental --progress --cache-max-age 14` 会在构建阶段使用[动态节点池和缓存清理](build.zh-CN.md#节点池与动态调度)，在可信节点保留源码。复用已有产物时请保持 `--cache-namespace` 一致。

## 多项目联合发布

在仓库根目录写一份 `netba.release.json`。以下示例生成两个 Go 包、一个 Rust 包、一个静态站点包和一个本机 Node 服务包。

```json
{
  "schemaVersion": 1,
  "name": "store",
  "version": "2.1.0",
  "jobs": 3,
  "targets": ["linux-amd64", "linux-arm64"],
  "projects": [
    {"name": "api", "path": "backend", "type": "go", "go": {"main": "./cmd/api"}},
    {"name": "worker", "path": "worker", "type": "rust", "targets": ["linux-arm64-musl"]},
    {"name": "web", "path": "frontend", "type": "ts", "node": {"output": "dist"}},
    {"name": "events", "path": "events", "type": "js", "node": {"kind": "server", "entry": "server.js"}}
  ]
}
```

- `projects` 中的 `name` 唯一，`path` 为根目录下各自独立的相对目录。省略 `type` 时按成员目录识别。成员参数直接写在此列表中，不会读取各子目录的发布配置。各成员的构建脚本应独立，使用各自的输出目录。
- 根配置统一指定版本、并发数和校验文件开关。原生目标优先级为命令行、成员、根配置、本机。静态站点和 Node 服务各构建一次。`--only` 会构建列出的成员及其依赖，只发布列出的成员。同层按配置顺序输出。顶层 `--type` 仅用于单项目。
- `--install` 只应用到选中的 JS/TS 项目。`--test` 在本机按项目运行一次。每一层准备成功后才开始该层的目标构建。某个任务失败后停止分配新任务，等待正在运行的任务退出，清理暂存区。外部工具写入的依赖、缓存和工作目录不会回滚。
- 所有成员共用一个新版本目录、一份 `release.json` 和校验清单。归档放在 `<成员名>/` 下，散文件放在 `<成员名>/<目标>/` 下。单项目多目标散文件直接按目标分目录。单项目单目标保留原有布局。联合发布的 NetbaUI 站点先由内置编译器校验，再按成员配置归档或输出到 `<成员名>/web/`。发布目录只在全部任务成功后出现。

## Node 服务

```json
{
  "type": "ts",
  "node": {
    "kind": "server",
    "entry": "dist/server.js",
    "output": "dist",
    "buildScript": "build"
  },
  "include": ["views", "config.example.json"]
}
```

解包到空目录后执行 `node .`。运行环境需要兼容的 Node.js。服务使用本机平台标记，含原生扩展时还需匹配系统库和 Node ABI。跨平台发布 Node 服务时，请在对应平台构建。

`entry` 相对项目根目录，支持 js、cjs、mjs。省略时先取 package.json 的 main，再尝试输出目录的 index.js，或无输出目录时的 server.js、index.js。有 build 脚本时默认执行它并保留 dist 目录层级。纯 JS 服务可省略构建脚本，使用 `include` 补充入口之外的本地源码、模板和运行文件。运行版 package.json 更新 main，移除开发依赖及原有脚本，常规入口会生成 start 脚本。

打包器按已安装的 node_modules 解析生产依赖、传递依赖和 peerDependencies。缺少必需依赖时报错，未安装的可选依赖会跳过。联合发布可读取根目录提升的依赖。支持指向工作区内 node_modules 的包目录链接，包括 pnpm 本地虚拟存储。其他符号链接、外部工作区源码链接和无 node_modules 的 PnP 布局不支持。动态加载的额外文件需显式列出。本地构建前请确保依赖与锁文件一致。

## 产物与版本

版本依次取自 `--release-version`、配置 `version`、根项目版本、当前提交的精确 Git 标签（去掉开头的 v）、`dev-<提交前八位>`、`dev`。`auto` 启用自动取值。`--version` 显示 CLI 版本。名称和版本使用 ASCII 字母、数字、点、加号、下划线和短横线，不能以点或短横线开头，也不能以点结尾。

默认目录为 `releases/v<版本>/`，可用位置参数指定新目录。外部项目生成 `<名称>-<版本>-<目标>.tar.gz`，Windows 原生目标默认 ZIP，静态目标标记为 web。`--archive auto|tar.gz|zip|none` 覆盖配置。`--no-archive` 等同于 `--archive none`，直接输出文件。

- `release.json` 记录名称、版本、类型、提交和各产物的路径、格式、目标、字节数及 SHA-256。`--json` 在 stdout 输出同一份报告，工具日志写入 stderr。
- `checksums.sha256` 可以在发布目录执行 `sha256sum -c checksums.sha256` 校验。设置 `checksum: false` 仅省略该文件。
- `include` 接受项目内文件或目录的相对路径，不展开通配符。拒绝符号链接和冲突路径，过滤 .env、.env.*、.git、node_modules、常见私钥和凭据文件名。发布前请检查实际内容，文件名过滤无法识别所有敏感信息。
- 同一项目的外部发布通过 `.netba-release.lock` 串行执行。请保留该文件并将它和 releases/ 加入版本控制忽略列表。所有产物写入临时目录后一次性安装，拒绝覆盖已有目标。失败时清理暂存内容，外部工具的缓存及构建目录保留。

单独发布 NetbaUI 时直接生成站点，沿用原有报告和站点清单，不写通用发布元数据。使用 `netba ui release DIR` 或 `netba package DIR` 可固定使用 UI 流程，需先创建父目录。
