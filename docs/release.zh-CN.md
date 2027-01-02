# 本地发布

[English](release.md) · [命令手册](commands.zh-CN.md)

在可信项目根目录执行 `netba release`。用 `--project DIR` 选择其他项目。每次发布一个项目，Rust 和 Go 构建本机目标，JS 和 TS 生成静态文件，NetbaUI 生成可供 `netba serve` 读取的站点。命令不会创建 Git 标签、上传文件或切换线上版本。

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

JS/TS 的构建脚本应维护独立的公开输出目录并移除旧文件。Netba 会收集该目录中已有的文件，不会自动清空它或推断 Node 服务的运行依赖。请把发布目录放在构建目录和附加文件目录之外。

## 配置

默认读取项目根目录下可选的 `netba.release.json`。可用 `--release-config FILE` 替换它。相对路径以项目根目录为准。UI 的 `--config FILE` 仍指向 UI 配置，显式站点输出目录相对于该配置。未知字段和不匹配的语言配置会报错。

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

`ldflags` 替换默认值，支持 `${name}`、`${version}`。省略 `cgo` 时尊重 Go 环境。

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

## 产物与版本

版本依次取自 `--release-version`、配置 `version`、根项目版本、当前提交的精确 Git 标签（去掉开头的 v）、`dev-<提交前八位>`、`dev`。`auto` 启用自动取值。`--version` 显示 CLI 版本。名称和版本使用 ASCII 字母、数字、点、加号、下划线和短横线，不能以点或短横线开头，也不能以点结尾。

默认目录为 `releases/v<版本>/`，可用位置参数指定新目录。外部项目生成 `<名称>-<版本>-<目标>.tar.gz`，Windows 原生目标默认 ZIP，静态目标标记为 web。`--archive auto|tar.gz|zip|none` 覆盖配置。`--no-archive` 等同于 `--archive none`，直接输出文件。`targets` 可省略或仅列出当前目标，暂不支持交叉编译和多项目配置。

- `release.json` 记录名称、版本、类型、提交和各产物的路径、目标、字节数及 SHA-256。`--json` 在 stdout 输出同一份报告，工具日志写入 stderr。
- `checksums.sha256` 可以在发布目录执行 `sha256sum -c checksums.sha256` 校验。设置 `checksum: false` 仅省略该文件。
- `include` 接受项目内文件或目录的相对路径，不展开通配符。拒绝符号链接和冲突路径，过滤 .env、.env.*、.git、node_modules、常见私钥和凭据文件名。发布前请检查实际内容，文件名过滤无法识别所有敏感信息。
- 同一项目的外部发布通过 `.netba-release.lock` 串行执行。请保留该文件并将它和 releases/ 加入版本控制忽略列表。所有产物写入临时目录后一次性安装，拒绝覆盖已有目标。失败时清理暂存内容，外部工具的缓存及构建目录保留。

NetbaUI 始终直接生成站点，沿用原有报告和站点清单，不写通用发布元数据。使用 `netba ui release DIR` 或 `netba package DIR` 可固定使用 UI 流程，需先创建父目录。
