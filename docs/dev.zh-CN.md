# 本地开发

[English](dev.md) · [命令手册](commands.zh-CN.md) · [构建](build.zh-CN.md)

在可信项目根目录运行 `netba dev`，按 Ctrl+C 停止。一次开发一个项目。前后端分目录时，分别在两个终端执行 `netba dev --project ./web` 和 `netba dev --project ./api`。本阶段由应用配置 API 地址或使用框架自带代理。遇到带 `projects` 的工作区，请用 `--project` 指向独立成员目录，成员读取自己目录的配置。

```sh
netba dev --check --json
netba dev --doctor
netba dev
netba dev --project ./web --script dev
netba dev --project ./api --host 127.0.0.1 --port 9000
netba dev --type rust --bin api --debounce 250
netba dev --type netbaui --reload
```

## 项目识别与启动

`--type` 优先于项目配置的 `type`。未指定时，按当前项目目录中的清单自动识别。有多个候选时须明确选择。只在信任源码、构建脚本和工具链时启动开发。

| 类型 | 识别文件 | 默认行为 |
| --- | --- | --- |
| Rust | `Cargo.toml` | Cargo 本机 Debug 构建。沿用 `rust.package`、`features`、`bins` 和链接器。多入口用 `--bin NAME` 选择。允许 Cargo 更新锁文件，`rust.locked: true` 可强制锁定 |
| Go | `go.mod` | 编译并运行根 main 包或唯一的 `cmd/*/main.go`，多个入口设置 `go.main`。复用 `go.tags`、`cgo` 和调试选项 |
| JS | `package.json` | 优先运行 `dev`，其次 `start`。也可用 `--script NAME` 指定已有脚本。无脚本时运行 `node.entry`、`package.json` 的 `main` 或常见 JS 入口 |
| TS | `package.json` 和 `tsconfig.json` | 使用相同脚本选择。由项目脚本负责 TS 转译或调用兼容的运行时 |
| NetbaUI | `netbaui.config.json` | 使用内置增量编译器和预览服务。`--reload` 开启浏览器刷新，`--config FILE` 指定 UI 配置，`--ui-root DIR` 指定运行库 |

JS/TS 按 `node.packageManager`、`package.json` 的 `packageManager`、锁文件、npm 的顺序选择 npm、pnpm、Yarn 或 Bun。先按项目要求准备依赖，Netba 不执行安装步骤，也不要求有生产构建脚本。直接运行时支持 `.js`、`.mjs`、`.cjs`，未声明入口时依次查找 `server.js`、`index.js`、`index.mjs`、`index.cjs`。

`netba ui dev` 和 `netba run` 始终打开 NetbaUI 预览。`netba studio dev` 打开编辑器。`netba watch` 继续只监听 UI 构建。

## 配置与监听

复用 `netba.json`，缺失时兼容 `netba.release.json`。命令行设置优先于 `dev`。修改启动参数、脚本选择或监听规则后重新执行命令。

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

- `dev.bin` 对应 `--bin`，`dev.script` 对应 `--script`。`--host` 和 `--port` 覆盖 `dev.host` 和 `dev.port`。外部进程收到 `NETBA_DEV=1`、`NETBA_PROJECT`，指定地址或端口时另设 `HOST`、`NETBA_HOST`、`PORT`、`NETBA_PORT`。实际监听地址由应用决定，部分框架需要在自己的配置中读取这些值。
- `dev.watchMode` 可选 `restart`、`delegate`、`off`。Rust、Go、普通 JS/TS 脚本默认由 Netba 监听并重启。识别到 Vite、Next、Nuxt、nodemon、`tsx watch` 等命令时自动委托。自带 HMR 的包装脚本可显式设置 `"watchMode": "delegate"`。NetbaUI 使用内置监听。
- `--no-watch` 关闭 Netba 的监听，保留脚本自身行为。外部程序结束时命令一同结束。NetbaUI 只构建一次并持续提供预览，不能同时指定 `--reload`。
- `restart` 模式用原生文件事件，默认合并 150 毫秒内的变更。`--debounce MS` 或 `dev.debounce` 接受 1 至 60000 毫秒。默认监听 Rust、Go 或前端源文件及相关清单。`dev.watch` 增加项目相对 glob，`dev.ignore` 排除匹配项。默认跳过 `target`、`node_modules`、`build`、`dist`、`.git`、`.netba-cache` 等输出和依赖目录。框架委托和 UI 预览沿用各自规则。
- Rust 和 Go 复用工具链本地缓存。编译期间旧服务继续运行。编译失败会等待下次修改，成功后停止旧进程并启动新程序。切换期间可能短暂不可用，启动后没有健康检查。普通脚本和应用在监听模式下退出后等待下一次修改，避免无限重启。
- 开发只使用本机。不会启用远程节点、写入 `build/` 的受管制品或发布归档。工具链、脚本和 UI 仍可能生成各自的文件。

## 检查和事件

`--check` 只解析计划，不启动工具、监听或服务。`--doctor` 检查选中的工具链或 UI 运行库，不运行开发脚本。它们互斥，配合 `--json` 输出单份报告。

长运行的 `--json` 在 stdout 输出 JSON Lines，外部程序和编译器日志写入 stderr。`started` 表示会话启动，`changed` 记录一批改动的代表路径，`building`、`built`、`error` 表示编译进度，`running`、`restarted` 带有进程 ID 和代次，`exited` 和 `stopped` 表示进程和会话结束。进程启动不保证端口就绪。NetbaUI 保留 `ready`、`preview`、`built` 和 `error` 等原有事件。
