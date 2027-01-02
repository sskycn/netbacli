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

`--doctor` 使用与构建相同的成员和目标选择规则，按项目探测一次工具链，单次调用限时 8 秒。它与 `--check`、`--list-targets` 互斥。它会调用本机工具读取版本与目标信息，不执行项目安装、测试和构建步骤，不自动安装工具链。本机构建与轮询调度跳过这些探测。可用[构建节点检测](#ssh-构建节点)检查多个节点。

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
- 仅在可信工作区复用本地缓存。摘要校验用于检测损坏，不能验证来源。缓存按内容保留历史快照，空闲时可删除整个 `.netba-cache/` 回收空间。独立 NetbaUI 使用原有页面缓存，工作区中的 NetbaUI 可使用共享缓存，编译器或内置运行库变更会使对应快照失效。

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

下面的 Rust 工作区包含 `api` 及其上游 `tools`。两台构建机已经安装相同版本的 Netba 和相应工具链。`/srv/netba/jobs` 是各机预先创建的可写目录，可以为空。

```sh
# 探测能力，不传源码或产物
netba build --only api --doctor --json \
  --worker ci@amd64:/srv/netba/jobs --worker ci@arm64:/srv/netba/jobs

# 自动同步源码，按能力选节点，远程失败最多额外尝试两次
netba build --only api --schedule smart --sync-source --worker-retries 2 \
  --worker ci@amd64:/srv/netba/jobs --worker ci@arm64:/srv/netba/jobs --jobs 2 --json

# 严格复用，发布包只含 api
netba release --only api --reuse-build --release-version 2.1.0
```

SSH 使用非交互模式和严格主机密钥检查。提前配置密钥及 known_hosts，可用 SSH 别名指定端口。远端绝对路径的各段只允许字母、数字、点、短横线和下划线。非交互式 SSH 需要能找到 `netba` 及构建工具，也可在调度机设置 `NETBA_WORKER_BIN=/opt/netba/bin/netba`。调度机和节点请同时升级，节点协议已更新。

#### 源码同步

- 默认使用远端已有检出，多个任务共用检出时按项目锁串行执行。加 `--sync-source` 后，远端路径用作临时目录的父目录。每个未命中缓存的远程任务通过 SSH 传入文件，在独立目录重新生成计划、核对构建前后指纹、返回产物并清理临时目录。不会覆盖已有检出。强制中断后可能需要清理遗留的 `.netba-build-*` 目录。
- 同步使用构建输入的扫描规则，包括当前成员、工作区公共清单、配置、锁文件和显式 `inputs`。请将共享源码、额外资源以及 Cargo 工作区所需的其他成员加入 `inputs`。配置文件参数须为项目内相对路径。准备好 `Cargo.lock`、`go.sum` 等锁文件，编译期间生成或修改锁文件会导致节点指纹不匹配。
- 只向可信节点同步。扫描可能包含未跟踪文件，`.gitignore` 不控制传输范围。排除 Git 元数据、构建缓存、受管输出和 `node_modules`。普通输入遇到链接、特殊文件、`.env`、`.npmrc`、私钥等受限路径会拒绝传输。路径检查无法识别文件内容中的秘密。调度机不转发自身环境，需独立配置节点环境和凭据。
- `--test` 和构建准备步骤仍在调度机执行。同步 JS/TS 时，`--install` 还会在节点的临时目录执行锁定安装。已有检出模式需要自行准备节点依赖。Node 服务要求匹配主机目标和生产依赖。单个任务请求含源码和全部依赖最多 2 GiB，每组文件最多 10 万个。仅用 `--sync-source` 时，每个目标发送一次完整输入，同一任务重试复用暂存请求。

#### 节点选择与失败处理

| 选项 | 行为 |
| --- | --- |
| `--worker HOST:/path` | 可重复指定。加 `--worker local` 让本机参与，`--jobs` 控制构建并发 |
| `--doctor --worker ...` | 返回各节点的 `host`、`cpus`、工具版本、目标状态和错误。所有任务各自至少有一个可用节点时整体成功 |
| `--schedule round-robin` | 默认按计划顺序轮询所有任务，包括下游。跳过能力探测 |
| `--schedule smart` | 首次缓存未命中时按节点探测一次，跳过不可用节点和不支持的目标。优先选择未尝试、失败少、检查通过、原生匹配的节点，再比较在途任务与 CPU 数的比值、已分配次数和声明顺序 |
| `--schedule dynamic` | 按节点并发上限、权重、近期耗时和实时负载调度。使用节点池时默认开启 |
| `--worker-retries N` | 允许 0 至 5 次额外尝试，默认 1。探测通信失败与远程任务失败分别计数。优先换节点，再次使用同一节点时指数退避。0 关闭自动重试 |
| `--worker-fallback` | 没有可用节点或远程尝试耗尽时在本机执行一次，需具备本地工具链 |

探测在节点基目录运行，不安装依赖，也不保证 SDK、链接器、NetbaUI 配套运行库和环境变量完全匹配。每次探测 SSH 限时 2 分钟，远程构建限时 30 分钟。编译失败、指纹不匹配、传输或校验错误均可能触发重试。构建脚本可能多次运行，应避免不可重复的外部操作。自动重试不重复执行本机构建、发布或部署。

`dependsOn` 继续按层编排。同一上游的全部目标成功后，调度机从已验证快照中取出下游直接声明的依赖，随任务发送到目标节点。节点重新验证文件集和摘要，按 `NETBA_DEPS_DIR/<成员>/<目标>` 提供给脚本。上游来自本地缓存、远程缓存或其他节点时行为一致。节点之间无需 SSH 互访。依赖损坏时中止该次尝试，失败的任务不会提交新产物。

`build --check --json` 离线展示 `distribution` 和轮询计划中的 `tasks[].worker`。智能和动态模式在执行时选择节点。构建结果的 `artifacts[].source` 为 `local`、`worker`、`cache` 或 `remote`，后两项标记 `cached: true`。`worker` 字段记录最终成功的远端，`attempts` 包括本地回退，缓存命中为 0。

### 节点池与动态调度

为可信节点准备可写目录和相同版本的 Netba。把节点池文件放在项目外，避免将节点地址传入源码目录。下面用两个 Linux 节点构建原生项目，并按相同目标和命名空间复用产物。

```sh
pool="$HOME/netba-workers.json"
netba build pool "$pool" add linux1 ci@build1:/srv/netba/jobs 2 3
netba build pool "$pool" add linux2 ci@build2:/srv/netba/jobs 2
netba build pool "$pool" list --json
netba build --worker-pool "$pool" --target linux-amd64 --doctor --json

netba build --worker-pool "$pool" --target linux-amd64 --jobs 4 \
  --sync-incremental --cache-namespace api-v1 --progress \
  --progress-file "$HOME/netba-$$.jsonl" --json \
  --cache-max-age 14 --cache-max-size 4096 --cache-max-entries 500
netba release --reuse-build --target linux-amd64 --cache-namespace api-v1
```

`add NAME ADDRESS [SLOTS [WEIGHT]]` 首次使用时创建 JSON 文件。地址可以是 `local` 或 SSH 目的地。名称和地址各自唯一。并发上限为 1–64，权重为 1–100，均默认 1。管理命令无需进入项目目录。

```sh
netba build pool "$pool" disable linux2
netba build pool "$pool" set linux2 4 2
netba build pool "$pool" enable linux2
netba build pool "$pool" remove linux2
```

- `--worker-pool FILE` 自动使用动态调度，不能与 `--worker` 或其他调度模式混用。命令启动时读取一次，跳过禁用节点。修改以原子方式写入，下次调用生效。`--check` 只读计划，`--doctor` 可查看节点能力。
- 调度器先按能力、重试记录和目标匹配筛选，再结合在途数、可用容量、权重和近期平均耗时分配任务。同等条件下权重高的节点承担更多工作。Linux 节点在探测及成功构建时返回一分钟平均负载乘以 1000 的 `loadMilli`，调度时按 CPU 数折算。其他平台缺少该指标时仍可调度。
- 全部合适节点满载时等待空位。`--jobs` 限制本次总体并发，`slots` 限制本次调度到单个节点的并发。独立运行的调度机之间不共享配额。临时使用 `--worker ... --schedule dynamic` 时按探测的 CPU 数分配槽位。

### 增量源码同步

`--sync-incremental` 包含 `--sync-source` 的隔离构建行为，并在**可信节点的磁盘上保留源码内容**。节点按 SHA-256 校验已有文件，调度机只发送缺失或损坏的文件内容，每个摘要只发送一次。每次尝试都会向所选节点查询，按完整清单重建临时目录，因此删除、改名和执行权限变化都能生效。依赖快照仍完整传输。每份清单最多 32 MiB，展开后源码最多 2 GiB。

缓存位于节点工作目录的 `.netba-cache/sources-v1/<命名空间>/`，默认命名空间为 `default`。命名空间不提供访问控制。请隔离不同信任域的账号和目录。只允许临时存放源码时使用 `--sync-source`。用 `--rebuild` 跳过产物命中，即可单独观察增量传输。

### 构建进度与缓存清理

`build` 和 `release` 均可用 `--progress` 或 `--progress=json` 在标准错误输出构建事件，`--json` 的最终结果仍写入标准输出。CI 可单独指定 `--progress-file FILE`，在项目外新建逐行写入的 JSON Lines 文件，避免混入工具链诊断。文件不能已存在，重复执行示例时请换用新路径。

- 每条记录含 `event`、`elapsedMs`、`completed` 和 `total`。`attempt`、`retry`、`fallback`、`completed` 和 `taskFailed` 跟踪任务，每 5 秒的 `heartbeat` 列出 `active` 任务。`finished` 或 `failed` 表示构建阶段结果。
- 增量 `sync` 的 `files` 是源码文件数，`sentFiles` 和 `sentBytes` 是本次请求中去重后的文件数和正文大小，不含清单、依赖和 SSH 开销。`pruned` 报告本地清理的条目数和字节数。
- `--cache-max-age DAYS`、`--cache-max-size MIB`、`--cache-max-entries N` 接受正整数，可组合，会启用增量构建，不能与 `--no-cache` 同用。本地默认不清理。启用后在构建任务成功时清理旧快照，优先淘汰最久未使用的条目，保护本次构建的所有目标和依赖。
- 增量源码缓存每次准备源码时按命名空间清理，默认保留 7 天、上限 2 GiB。指定任一限制后仅使用显式限制。条目数在节点上按文件摘要计算，在本地按快照计算。当前任务和正在传输的请求受保护，实际占用可暂时超过限制。清理不涉及共享制品仓库、工具链缓存或发布目录。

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
