# 多语言构建

[English](build.md) · [命令手册](commands.zh-CN.md) · [发布与跨平台工具链](release.zh-CN.md)

在可信项目根目录执行 `netba build`。单项目无需额外配置。普通构建可以重复执行，原生项目默认构建本机 Release。需要版本化归档、校验文件或部署制品时使用 `netba release`，两条命令共用项目识别、目标映射、工具链和任务调度。

```sh
netba build --check --json
netba build
netba build --project ./api --debug --test
netba build --type rust --release --out-dir ./output
netba build --target linux-amd64,linux-arm64,windows-amd64 --jobs 3
```

`--check` 读取配置、项目清单和可用的 Git 元数据。它不获取写锁、不创建目录、不安装依赖、不执行测试和构建，也不保证工具链可用。`--check --json` 的 `tasks` 会列出目标、输出目录、工具参数和环境变量覆盖值。计划中的 `<stage>/binary` 代表执行时分配的临时文件。

## 目标与工具链检测

```sh
netba build --list-targets
netba build --list-targets --type rust --json
netba build --project ./api --target linux-armv7,linux-riscv64 --doctor --json
```

`--list-targets` 无需项目或编译器，列出支持的[目标矩阵](release.zh-CN.md#多平台和并行构建)、Rust 三元组和 Go 平台。列表中的 `web` 用于静态站点，`wasm32-web` 和 `wasm32-wasi` 生成独立的 `.wasm` 文件，加载器和运行时需自行准备。Android 目标生成命令行程序，不包含 APK。

`--doctor` 使用与构建相同的成员和目标选择规则，按项目探测一次工具链，单次调用限时 8 秒。它与 `--check`、`--list-targets` 互斥。它会调用本机工具读取版本与目标信息，不执行项目安装、测试和构建步骤，不自动安装工具链。普通构建不额外执行这些探测。

- Rust 检查 Cargo、rustc、目标标准库和显式指定的链接器。缺少标准库时按提示运行 `rustup target add <三元组>`。交叉目标缺少显式链接器时可能提示核实 Cargo 配置及 SDK。
- Go 根据本地 `go tool dist list -json` 检查系统、架构及 CGO 支持。跨平台默认关闭 CGO，Android 的 386、amd64 和 armv7 需要启用 CGO 并配置 NDK 编译器。交叉编译启用 CGO 时请设置 `go.compilers` 或 `CC`。
- JS/TS 按计划检查 Node 和包管理器。仅用 Bun 构建的静态站点只检查 Bun。NetbaUI 验证配置和匹配的运行库。
- `--json` 返回 `host`、`success` 和按计划排序的 `projects`，各项目含 `tools`、`targets` 和 `errors`。目标状态为 `ok`、`warning` 或 `error`。警告不阻断 CI，出错时保留报告并以非零状态退出。编译器和链接器路径检查无法验证 SDK、ABI 或项目依赖，仍需实际构建。

可在工作区的对应成员中配置下列字段，单项目则只使用匹配语言的字段。值使用 PATH 中的程序名或绝对路径，不含参数。

```json
{
  "projects": [
    {"name": "worker", "path": "worker", "rust": {"linkers": {"linux-arm64": "aarch64-linux-gnu-gcc"}}},
    {"name": "api", "path": "api", "go": {"compilers": {"linux-armv7": "arm-linux-gnueabihf-gcc"}}}
  ]
}
```

`rust.linkers` 设置对应的 `CARGO_TARGET_<TRIPLE>_LINKER`。`go.compilers` 仅对匹配的目标设置 `CC` 和 `CGO_ENABLED=1`，与 `go.cgo: false` 互斥。用 `--check --json` 查看实际覆盖值。

## 识别与构建模式

`--type rust|go|js|ts|netbaui` 优先于配置中的 `type`。省略类型时只识别所选目录。多个候选类型需要显式指定。构建可执行项目中的代码，请先确认来源可信。

| 类型 | 识别 | 构建行为 |
| --- | --- | --- |
| Rust | `Cargo.toml` | Cargo 构建二进制并从消息中收集真实路径。支持 `rust.package`、`bins`、`features`、`locked`。有 Cargo.lock 时默认使用 `--locked` |
| Go | `go.mod` | 构建根 main 包或唯一的 `cmd/*/main.go`。多个入口用 `go.main` 选择。可设 `tags`、`cgo`、`trimpath` 和 `ldflags` |
| JS、TS | `package.json`，有 `tsconfig.json` 时识别为 TS | 用 npm、pnpm、Yarn 或 Bun 运行项目脚本。TS 转译由脚本负责。默认收集 `dist` 下的静态资源，使用 `node.output` 可改目录 |
| NetbaUI | `netbaui.config.json` | 使用内置编译器。单独构建沿用 UI 输出和报告，默认 `dist/`。`netba ui build` 始终走 UI 流程 |

`--debug` 和 `--release` 分别等价于 `--profile debug` 和 `--profile release`，只能指定一个。默认 `release`。

- Rust 的 debug 使用 Cargo 开发模式。Go 的 debug 加 `-gcflags=all=-N -l`，默认保留调试信息。release 默认使用 `-trimpath` 和 `-ldflags="-s -w"`。显式的 Go 配置覆盖默认值。
- JS/TS 的 debug 优先使用已有的 `build:debug` 脚本，否则沿用 `build`。显式 `node.buildScript` 优先。包管理器选择顺序为 `node.packageManager`、package.json 的 `packageManager`、锁文件、npm。默认复用本地依赖。`--install` 仅针对 JS/TS，要求匹配的锁文件。
- `node.kind: "server"` 使用本机目标，保留入口、生产依赖和 `include` 文件。在结果目录运行 `node .`。仅静态站点使用 `web` 目标。详见 [Node 服务配置](release.zh-CN.md#node-服务)。
- NetbaUI 的 debug 默认关闭压缩、优化和预压缩。独立站点支持 `--manifest`、`--analyze`、`--config FILE` 等现有选项。工作区站点生成可供 `netba serve --check` 校验的清单。

## 配置与工作区

`build` 优先读取 `netba.json`，缺失时兼容 `netba.release.json`。`release` 优先读取 `netba.release.json`，缺失时使用 `netba.json`。每次仅读取一份文件。可用 `--build-config FILE` 或 `--release-config FILE` 分别指定。相对路径以 `--project DIR` 选择的根目录为准。独立 UI 的 `--config` 仍选择 UI 配置，相对站点输出按该文件所在目录解析。

以下示例为 5 个项目生成 6 份产物。请按本机工具链和项目目录调整。

```json
{
  "schemaVersion": 1,
  "name": "store",
  "build": {
    "profile": "release",
    "jobs": 4,
    "targets": ["linux-amd64", "linux-arm64"]
  },
  "projects": [
    {"name": "api", "path": "api", "type": "go"},
    {"name": "worker", "path": "worker", "type": "rust", "targets": ["host"]},
    {"name": "web", "path": "web", "type": "ts", "node": {"output": "dist", "packageManager": "pnpm"}},
    {"name": "server", "path": "server", "type": "js", "node": {"kind": "server", "entry": "index.js", "packageManager": "pnpm"}},
    {"name": "admin", "path": "admin", "type": "netbaui"}
  ]
}
```

```sh
# 查看所有目标，要求每个选中的原生项目都有目标配置
netba build --all --check --json

# 只构建两个成员，原生目标覆盖为 Linux ARM64，静态站点只构建一次
netba build --only api,web --target linux-arm64 --jobs 2

# API 编译三个目标，worker 编译本机，web 构建一次
netba build --only api,worker,web --project-target api=linux-armv7,linux-riscv64,wasm32-wasi \
  --project-target worker=host --jobs 3

# 执行测试后并行构建
netba build --test --all --json
```

- 单项目将 `type`、`rust`、`go` 或 `node` 等字段直接放在根对象。工作区在 `projects` 中内联配置成员，成员名和目录必须唯一。成员配置不会继续读取子目录中的构建描述文件。各项目需独立维护自己的构建目录。
- 原生目标选择顺序为 `--project-target`、`--target`、成员 `targets`、根 `build.targets`、本机。`--all` 与两种覆盖参数互斥。根级 `jobs` 和 `targets` 可作为 `build.jobs` 和 `build.targets` 的旧写法，同一字段不能重复设置。`release` 共享目标与并发配置，始终采用 release 模式及其自身的输出规则。
- `--project-target NAME=目标列表` 可重复指定不同的已选 Rust 或 Go 成员。每个成员只写一次。别名归一化后禁止重复目标。例子包括 `host`（本机）、`win-i686`（`windows-386`）、`linux-armhf`（`linux-armv7`）和 `linux-loongarch64`（`linux-loong64`）。
- `--jobs` 可设 1 至 64，默认取可用 CPU 数与 4 的较小值，实际并发不超过任务数。`--test` 按项目在本机执行一次，每一层的准备步骤成功后才启动该层的目标构建。并行构建时按成员轮流取一个目标，Cargo 和 Go 平分可用 CPU 预算，每个任务至少一个线程。复用原生缓存，报告保持计划顺序。

## 增量构建与项目依赖

共享缓存默认关闭。下面的 `netba.json` 启用缓存，先构建前端，再构建使用前端产物的 Node 服务。示例假定两个项目都有构建和测试脚本，且根目录存在共享主题目录。

```json
{
  "build": {"incremental": true, "jobs": 4},
  "projects": [
    {"name": "server", "path": "server", "dependsOn": ["web"],
     "node": {"kind": "server", "entry": "dist/index.js"}},
    {"name": "web", "path": "web", "inputs": ["shared/theme"], "cacheEnv": ["PUBLIC_API_URL"]}
  ]
}
```

```sh
netba build --only server --check --json
netba build --only server --incremental --test --json
netba release --only server --reuse-build --release-version 1.2.3
```

在服务的构建脚本中用 `process.env.NETBA_DEPS_DIR` 定位上游产物。例如将前端文件复制到服务的 `dist/public`，使它们随服务发布。

```js
const fs = require("node:fs")
const path = require("node:path")
fs.cpSync(path.join(process.env.NETBA_DEPS_DIR, "web", "web"), "dist/public", {recursive: true})
```

- `dependsOn` 只用于工作区成员。按依赖关系分层，同层按配置顺序列出，并发数受 `--jobs` 限制。同一成员的全部目标完成后，下游层才能开始。重复、未知和循环依赖会在计划阶段报错。
- `--only` 自动补齐直接和间接依赖。构建结果包含所有参与成员，发布包只包含明确选择的成员。省略 `--only` 会发布全部成员。`--check --json` 展示 `level`、`dependsOn` 和 `selected`，不读写缓存或判断命中。
- 有依赖的成员在安装、测试和构建命令中可读取 `NETBA_DEPS_DIR/<成员名>/<目标>`。静态站点目标是 `web`。只读取声明的依赖，不要改写文件或持久化临时路径。上游命中缓存时仍提供同样的目录结构。额外的 `include` 文件在打包时单独收集。

| 参数 | 行为 |
| --- | --- |
| `--incremental` | 读取并校验本地缓存，缺失或损坏时重新构建。等价于配置 `build.incremental: true` |
| `--rebuild` | 跳过缓存读取，重新调用构建工具并刷新缓存。Cargo 和 Go 仍管理各自的内部缓存 |
| `--no-cache` | 本次不读写 Netba 共享缓存，可覆盖配置 |
| `release --reuse-build` | 所有目标和依赖都必须命中已校验的 Release 缓存。缺失或损坏则退出，不补构建，不能与 `--install` 或 `--test` 同用 |

四种参数互斥。增量模式下仍执行显式要求的安装和测试。查看 `build.json` 的 `artifacts[].cached` 判断命中。命中时保留内容一致的受管产物，缺失或被改写时从独立快照恢复。发布始终重新收集附加文件、生成归档和校验清单。Go 的 `${version}` 链接参数随版本变化会触发重建。两条命令请使用相同的项目配置、构建模式和目标。

### 缓存边界

- 缓存位于项目根目录的 `.netba-cache/v1/`，按 SHA-256 内容摘要索引。输入包括项目文件、常用工作区清单、目标、模式、实际构建参数、常用编译环境变量和上游摘要。调整命令行并发数不会使缓存失效。发布复用已验证的快照，不直接信任 `build/` 下的可编辑文件。
- 扫描排除 Git 元数据、Netba 缓存和暂存文件、指定的输出目录、已识别的构建和发布目录、默认 `releases/`、Rust 的 `target/`、Node 脚本输出及 `node_modules/`。Node 服务另行校验实际生产依赖树。静态站点依靠锁文件跟踪依赖。普通输入遇到符号链接和特殊文件会报错。
- 单项目在根配置、工作区在成员中设置 `inputs`（相对工作区根目录的额外文件或目录）和 `cacheEnv`（影响结果的环境变量名）。使用固定工具链和锁文件。外部编译器、SDK、网络数据及仓库外依赖的变化无法全部自动识别。升级工具链时用 `--rebuild`，或把版本写入声明的输入。构建脚本应只向独立输出目录写入生成文件。
- 仅在可信工作区复用本地缓存。摘要校验用于检测损坏，不能验证来源。缓存按内容保留历史快照，空闲时可删除整个 `.netba-cache/` 回收空间。独立 NetbaUI 使用原有页面缓存，工作区中的 NetbaUI 可使用共享缓存。

## 远程缓存与分布式构建

在流水线或终端指定远程地址。项目配置文件不能指定缓存服务器或 SSH 节点。下面的构建机和发布机使用相同的源码、锁文件、构建参数和工具链命名空间，检出目录可以不同。

```sh
# 在两台机器上设置。也可以用 --remote-cache 和 --cache-namespace 覆盖
export NETBA_REMOTE_CACHE=ci@cache:/srv/netba/objects
export NETBA_CACHE_NAMESPACE=store-rust-1.100-gnu

# 构建机
netba build --target linux-amd64 --cache-required --json

# 干净的发布机
netba release --target linux-amd64 --reuse-build --release-version 2.1.0
```

### 缓存读写

| `--remote-cache` 的值 | 服务端约定 |
| --- | --- |
| `/mnt/shared/netba` | 项目外的绝对路径，适用于共享挂载或 CI 传递的对象目录 |
| `ci@cache:/srv/netba/objects` | SSH 访问 POSIX 文件系统，使用 `mktemp` 和同目录重命名，缓存机无需安装 Netba |
| `https://cache.example.org/build` | 对 `<地址>/<64 位十六进制键>` 使用 GET 和 PUT。读取返回 200 或 404，上传为二进制流，成功返回 2xx。服务端需原子替换单个对象 |

- 远程缓存或构建节点会自动启用增量模式。依次查找本地、远程，未命中才执行构建。远程命中会在本地保存已校验快照。全部构建任务成功后并发上传新产物。本地命中不会再次上传，需要填充空仓库时用干净检出或 `--rebuild`。`--no-cache` 忽略环境默认值，与显式远程缓存和节点互斥。
- `--cache-read-only` 禁止远程写入。默认在缓存传输或校验失败时警告并继续，`--cache-required` 则中止。404 仍可触发构建。`release --reuse-build` 只读远程，任何必需产物缺失或无法验证都会失败，不调度节点。多对象写入不构成事务，失败前上传的完整对象可以保留。
- 可通过 CI 密钥注入 `NETBA_CACHE_TOKEN` 作为 HTTPS Bearer 令牌。禁止在 URL 中包含凭据、查询参数或片段，不跟随重定向。仅回环测试允许无令牌 HTTP。对象最大 2 GiB、10 万个文件，单次网络缓存操作限时 5 分钟。按文件校验路径、大小、权限、文件集和 SHA-256，再交给构建或发布流程。
- 仅使用可信节点和可信写入方。摘要只能检测损坏。请在服务端隔离不受信任的分支与生产缓存，限制访问和保留周期。命名空间参与摘要计算，不提供访问控制。固定 Netba、编译器和 SDK 版本，升级时更换命名空间。未显式命名的项目可能使用目录名，建议配置稳定的 `name`。新键不复用旧版包含绝对路径的缓存。
- Unix 和 Windows 使用不同的权限模型，缓存分开。Node 服务需匹配主机目标和生产依赖。跨主机复用纯 Go 产物建议设置 `"go":{"cgo":false}`。依赖本机 ABI、原生扩展或绝对路径时应使用独立命名空间。独立 NetbaUI 仍使用页面缓存，共享缓存需将站点配置为工作区成员。

### SSH 构建节点

```sh
# 按计划顺序分配两个目标。先加 --check 查看分配，不联网
netba build --target linux-amd64,linux-arm64 --jobs 2 \
  --worker ci@amd64:/srv/store --worker ci@arm64:/srv/store --json
```

在各节点预先检出同一份可信源码和配置，准备锁文件、依赖、工具链及相同版本的 `netba`。命令需在非交互式 SSH 中可用，或设置 `NETBA_WORKER_BIN=/opt/netba/bin/netba`。SSH 使用批处理和严格主机密钥检查。提前配置密钥和 known_hosts，可用 SSH 别名指定端口。远端绝对路径的各段只允许字母、数字、点、短横线和下划线。

- 可重复指定 `--worker`，用 `--worker local` 让本机参与轮询。按独立任务的计划顺序分配，缓存命中不发请求。`--jobs` 限制并发，同一检出目录会串行加锁。需要并行时请使用独立目录。`--install` 和 `--test` 在调度机运行。带 `dependsOn` 的任务留在调度机消费上游产物。
- 通过 SSH 标准输入提交任务描述，节点重新生成计划并在编译前后核对指纹。不会同步源码或复制调度机的环境。配置文件参数需为项目内相对路径。超时（30 分钟）、指纹不符、构建或传输失败默认终止，`--worker-fallback` 允许在本机重试。`--doctor` 只检查本机，请在节点上单独检查。
- `build --check --json` 中的 `distribution` 和 `tasks[].worker` 展示策略及节点分配。`artifacts[].source` 为 `local`（本机构建）、`worker`（节点构建）、`cache`（本地命中）或 `remote`（远程命中）。仅两种命中标记 `cached: true`。

### CI/CD 分片与汇总

```sh
# 两个作业分别在独立检出目录运行，共用上面的缓存和命名空间
netba build --target linux-amd64,linux-arm64 --shard 1/2 --cache-required --json
netba build --target linux-amd64,linux-arm64 --shard 2/2 --cache-required --json

# 等所有作业成功后，在新检出目录一次性发布
netba release --target linux-amd64,linux-arm64 --reuse-build --json
```

`--shard I/N` 仅用于构建。按已选任务的计划顺序循环分配，编号从 1 开始，分片数不能超过已选任务数。每片保留所需上游的所有目标，可能重复构建公共依赖。各片需使用相同目标列表、版本与显式配置，避免使用解析随主机变化的 `host`。输出报告请保存在项目目录外。需要将每次发布绑定到具体流水线时使用独立对象目录或在命名空间中加入提交号。

[本仓库的 GitHub Actions](../.github/workflows/ci.yml) 在两个 Linux 架构上运行[分片脚本](../tests/cache-ci.sh)，只传递对象目录。汇总作业下载合并对象，清空编译工具搜索路径，严格复用并检查两份可执行文件和校验清单。该流程无需常驻服务。

## 产物与失败处理

除独立 NetbaUI 外，输出根目录按 `--out-dir`、`build.outDir`、`build/` 的顺序选择。请将它与脚本产物目录分开。如果前端脚本自身输出到 `build/`，可使用 `netba build --out-dir products`。

```text
build/
  build.json
  api/linux-amd64/release/api
  api/linux-arm64/release/api
  web/web/release/index.html
  admin/web/release/netbaui-manifest.json
```

`build.json` 与成功时的 `--json` 一致。`artifacts` 只列本次选中的结果，`path` 相对输出根目录，指向可执行文件或站点、服务目录，`size` 为文件字节数或目录内文件总字节数。工具日志写到 stderr。失败时退出码非零，使用 `--json` 可读取 `error`。

项目锁 `.netba-release.lock` 在构建与发布间共用。新产物先写到同一文件系统的临时目录，所有任务成功后逐项替换，最后提交清单。只更新选中的项目、目标和模式。保留其他配置的结果。目标目录下的 `.release.netba.json` 或 `.debug.netba.json` 记录受管文件，勿编辑或删除。遇到非受管目录、额外文件或符号链接时拒绝替换。已登记的同名文件会在重建时覆盖，请不要直接编辑生成物。

任务失败会停止调度并等待在途任务。提交出错时尝试撤回已完成的移动。强制中断无法保证跨目录原子性。外部工具写入的工作文件、依赖和缓存不会回滚。建议忽略 `.netba-cache/`、`build/` 和 `.netba-release.lock`。`netba clean` 仍用于 UI 产物。
