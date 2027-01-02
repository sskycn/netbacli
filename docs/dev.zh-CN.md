# 本地开发

[English](dev.md) · [命令手册](commands.zh-CN.md) · [构建](build.zh-CN.md)

在可信的项目或工作区根目录运行 `netba dev`，按 Ctrl+C 停止。工作区默认联合启动所有成员。用 `--only web,api` 选择成员，或用 `--project ./web` 单独开发该目录，读取它自己的配置。

```sh
netba dev --check --json
netba dev --doctor
netba dev
netba dev --project ./web --script dev
netba dev --project ./api --host 127.0.0.1 --port 9000
netba dev --type rust --bin api --debounce 250
netba dev --type netbaui --reload
```

## 前后端联合开发

在工作区根目录的 `netba.json` 配置 `projects`，每个成员使用独立目录。以下示例假设 `web/package.json` 有 `dev` 脚本，`api/` 是 Go 服务，监听 `HOST` 和 `PORT` 指定的地址。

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

在浏览器打开 `http://127.0.0.1:8080/`。前端调用 `fetch("/api/users?q=one")`，后端收到 `/users?q=one`。用 `new WebSocket("ws://" + location.host + "/ws")` 连接后端，前端页面、热更新和 API 共用同一入口。

### 成员、端口与调度

- 工作区复用 `build` 的成员名、目录、语言及工具配置，按根文件内联定义，不合并成员目录里的 `netba.json`。NetbaUI 仍读取自己的 `netbaui.config.json`。`dev` 独立并行启动所选成员，不按构建的 `dependsOn` 排序。尚不等待服务健康检查。
- `dev.role` 支持 `frontend`、`backend`、`worker`。默认 Rust、Go 和 `node.kind: "server"` 为后端，其他为前端。前后端端口分别从 5173、9000 按同角色的声明顺序编号，显式端口覆盖对应编号。worker 默认无端口。指定角色或名称只筛选启动项，保持其余编号不变。`--frontend` 与 `--backend` 互斥，可结合 `--only` 和 `--exclude`。
- 成员地址只允许回环 IP 或 `localhost`，默认 `127.0.0.1`。工作区 `--host`、`--port` 覆盖根 `dev.host`、`dev.port`，仅修改网关。启动前检查端口冲突。仅在可信网络中显式开放网关，开发服务没有登录保护。
- `--jobs` 或根 `dev.jobs` 控制同时执行的原生编译数（1–64，默认不超过 4）。运行中的服务不占编译名额。各成员独立监听，单个成员改动只重启该成员。`--debounce` 覆盖成员及根设置，`--no-watch` 作用于全部所选成员。Ctrl+C 统一关闭网关和子进程。`--json` 的 `gateway` 事件给出访问地址，成员事件带 `project`。监听成功不代表应用已就绪。

### 网关与热更新

- 默认网关为 `127.0.0.1:8080`。未配置 `dev.proxy` 时，`/` 转发到首个前端，`/api` 转发到首个后端，路径保持原样。只有后端时 `/` 转发到首个后端。声明 `proxy` 会替换默认规则。通过 `--no-gateway`、`dev.gateway: false` 或空路由表关闭网关。
- 只允许有端口的工作区成员作为目标。按路径段最长前缀匹配，`/api` 不匹配 `/apix`。除根路径外前缀不带结尾斜杠。`stripPrefix` 默认关闭，打开后只移除前缀，保留查询字符串。未匹配返回 404，目标被筛掉返回 503，服务尚未监听或重启时可能返回 502。
- 网关流式转发 HTTP/1.1 和 SSE，保留 Host，设置 `X-Forwarded-For`、`X-Forwarded-Host`、`X-Forwarded-Proto`。WebSocket 升级默认开启，单条规则可用 `websocket: false` 禁用。透传子协议及双向数据，连接上限 256，等待上游响应头最多 60 秒。
- 前端建议挂载在 `/`，框架 HMR 客户端使用浏览器当前入口和端口。对于裸 `vite`、`vite dev` 或 `vite serve` 脚本，工作区自动传递成员地址、端口和 `--strictPort`。自定义脚本需自行使用分配的地址。若框架写死 HMR 地址，请调到网关地址。NetbaUI 工作区用 `netba dev --reload`，确保预览资源及 `/_netbaui/` 路由到同一成员。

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
- `--no-watch` 关闭 Netba 的监听，保留脚本自身行为。单项目模式下，外部程序结束时命令一同结束。NetbaUI 只构建一次并持续提供预览，不能同时指定 `--reload`。
- `restart` 模式用原生文件事件，默认合并 150 毫秒内的变更。`--debounce MS` 或 `dev.debounce` 接受 1 至 60000 毫秒。默认监听 Rust、Go 或前端源文件及相关清单。`dev.watch` 增加项目相对 glob，`dev.ignore` 排除匹配项。默认跳过 `target`、`node_modules`、`build`、`dist`、`.git`、`.netba-cache` 等输出和依赖目录。框架委托和 UI 预览沿用各自规则。
- Rust 和 Go 复用工具链本地缓存。编译期间旧服务继续运行。编译失败会等待下次修改，成功后停止旧进程并启动新程序。切换期间可能短暂不可用，启动后没有健康检查。普通脚本和应用在监听模式下退出后等待下一次修改，避免无限重启。
- 开发只使用本机。不会启用远程节点、写入 `build/` 的受管制品或发布归档。工具链、脚本和 UI 仍可能生成各自的文件。

## 检查和事件

`--check` 只解析计划，不启动工具、监听或服务。`--doctor` 检查选中的工具链或 UI 运行库，不运行开发脚本。它们互斥，配合 `--json` 输出单份报告。

长运行的 `--json` 在 stdout 输出 JSON Lines，外部程序和编译器日志写入 stderr。`started` 表示会话启动，`changed` 记录一批改动的代表路径，`building`、`built`、`error` 表示编译进度，`running`、`restarted` 带有进程 ID 和代次，`exited` 和 `stopped` 表示进程和会话结束。进程启动不保证端口就绪。NetbaUI 保留 `ready`、`preview`、`built` 和 `error` 等原有事件。
