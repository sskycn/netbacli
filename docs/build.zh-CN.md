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

# 执行测试后并行构建
netba build --test --all --json
```

- 单项目将 `type`、`rust`、`go` 或 `node` 等字段直接放在根对象。工作区在 `projects` 中内联配置成员，成员名和目录必须唯一。成员配置不会继续读取子目录中的构建描述文件。各项目需独立维护自己的构建目录。
- 原生目标选择顺序为 `--target`、成员 `targets`、根 `build.targets`、本机。`--all` 与 `--target` 互斥。根级 `jobs` 和 `targets` 可作为 `build.jobs` 和 `build.targets` 的旧写法，同一字段不能重复设置。`release` 共享目标与并发配置，始终采用 release 模式及其自身的输出规则。
- 支持 Linux、macOS 和 Windows 的 amd64、arm64。Rust 还支持 `linux-amd64-musl`、`linux-arm64-musl` 和 `windows-amd64-gnu`。`host` 表示当前平台。`macos`、`win`、`x86_64`、`x64` 和 `aarch64` 会规范化为对应的 `darwin`、`windows`、`amd64` 和 `arm64`。Rust 交叉编译需事先准备目标标准库、链接器及 SDK。Go 跨平台默认关闭 CGO，显式开启时需要交叉 C 编译器。参见[目标矩阵](release.zh-CN.md#多平台和并行构建)。
- `--jobs` 可设 1 至 64，默认取可用 CPU 数与 4 的较小值，实际并发不超过任务数。`--test` 按项目在本机执行一次，所有准备步骤成功后才启动目标构建。并发时分配 Cargo 和 Go 的并行预算。复用原生缓存，报告保持计划顺序。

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

任务失败会停止调度并等待在途任务。提交出错时尝试撤回已完成的移动。强制中断无法保证跨目录原子性。外部工具写入的工作文件、依赖和缓存不会回滚。建议忽略 `build/` 和 `.netba-release.lock`。`netba clean` 仍用于 UI 产物。
