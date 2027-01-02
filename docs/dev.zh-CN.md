# 本地与远程开发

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

## 远程开发与前后端联合调试

在本地编辑代码，用 `--remote [user@]host:/绝对目录` 将选定应用交给远端编译、启动和检查。单项目可运行 `netba dev --remote devbox:/srv/dev --port 9000`。目标只从命令行读取。未指定时，开发和监听仍在本机进行。

### 准备与示例

两端安装同一版本的 Netba。远端需要支持 POSIX shell 的 SSH 服务、已存在且可写的私有工作目录、对应语言工具链和项目依赖。先确认 `ssh devbox` 已能通过可信主机密钥和非交互认证登录。自定义端口、跳板机等用 OpenSSH 主机别名配置。远端非交互环境需要能找到 `netba`，也可加 `--remote-bin /opt/netba/bin/netba`。路径段仅使用 ASCII 字母、数字、点、下划线和连字符。

以下工作区在本地运行前端，在远端运行 API。API 按 `HOST` 和 `PORT` 监听，提供返回 2xx 的 `/health`。Node 示例可在 `api/package.json` 中配置 `"scripts":{"dev":"node --inspect=127.0.0.1:9229 index.js"}`。调试器监听由应用启动，Netba 负责转发端口。

```json
{
  "dev": {"port": 8080},
  "projects": [
    {
      "name": "web", "path": "web",
      "dev": {"role": "frontend", "port": 5173, "dependsOn": ["api"]}
    },
    {
      "name": "api", "path": "api",
      "dev": {
        "role": "backend", "port": 9000,
        "health": {"type": "http", "path": "/health"},
        "env": {"LOG_LEVEL": "debug"},
        "remote": {
          "port": 19000,
          "include": ["templates/**/*.txt"],
          "exclude": ["fixtures/private/**"]
        }
      }
    }
  ]
}
```

```sh
netba dev --remote devbox:/srv/dev --remote-only api --check --json
netba dev --remote devbox:/srv/dev --remote-only api --doctor
netba dev --remote devbox:/srv/dev --remote-only api --remote-env LOG_LEVEL --forward 9230:9229 -d --wait
netba dev status api --json
netba dev logs api -f
netba dev restart api
netba dev stop api
netba dev start api
netba dev stop
```

访问 `http://127.0.0.1:8080/`，前端通过同源 `/api` 调用后端。网关沿用 HTTP、WebSocket 和 HMR 路由。本机 9000 转发到远端 19000，调试器连接本机 `127.0.0.1:9230`。在 IDE 中将本地 `api/` 映射到 `status --json` 的 `services.api.remote.directory`。Rust、Go 可使用同样的端口映射连接已配置的调试服务。仅转发可信的回环服务，调试端口不要暴露给公网。

### 选择、转发与管理

- `--only` 等选项先选择成员并补齐依赖，`--remote-only api,worker` 再决定其中哪些在远端运行。省略 `--remote-only` 时选中的 Rust、Go、JS 和 TS 应用都在同一目标上运行。网关、内置 NetbaUI 和 Docker 服务留在本机。每个远端成员独占一个 SSH 通道和工作目录，依赖按实际就绪状态放行。原生编译使用远端主机目标，`--jobs` 限制本地编译。
- `dev.port` 是本地应用端口，`dev.remote.port` 默认与它相同。可在成员的 `dev.remote.forward` 中写 `["9230:9229"]`。仅一个远端应用时，可重复传 `--forward 本地端口:远端端口` 或 `--reverse 本地端口:远端端口`。例如 `--reverse 6379:16379` 允许远端访问本机 Redis。若它是该应用直接依赖的 `cache` 容器，自动设置远端 `NETBA_SERVICE_CACHE_HOST=127.0.0.1` 和 `NETBA_SERVICE_CACHE_PORT=16379`。反向转发须显式授权，确认服务端允许转发且 `GatewayPorts` 保持关闭。
- `--check` 离线检查选择和端口，`--doctor` 连接 SSH 检查远端目录及 Netba 协议入口，不运行应用或上传项目。实际启动时，远端对有端口的应用默认执行 TCP 检查，支持覆盖为 HTTP。SSH 断开后按 `restart` 策略重连，并重新比对源码。可用 `--no-restart` 关闭重试。
- 继续从本地会话管理服务。`pid` 是本机 SSH 进程，`remotePid` 是远端启动进程，`sync` 记录最近批次的文件总数、变化数、删除数和文件内容字节数。应用输出和 SSH 诊断进入该服务日志。停止服务时关闭通道，远端收到 EOF 后终止子进程树。断网时清理依赖 SSH 检测到断开。工作目录锁阻止另一个会话同时写入。

### 同步范围与边界

- 单向同步每个选中成员目录内的常用 Rust、Go、JS、TS、前端源文件、常见资源和依赖清单。用 `dev.remote.include` 补充模板、其他 JSON 等文件，`dev.remote.exclude` 和 `dev.ignore` 排除文件。使用项目相对 glob。不会自动同步成员目录外的共享库。同步范围独立于 Git，未提交文件也可能传输。
- 跳过符号链接、隐藏路径、常见密钥、`.env` 类文件、配置引用的环境文件、`netba.json`、`netba.release.json`、依赖和构建输出目录。远端接收启动所需的语言配置。应用继承远端环境，另有 Netba 控制变量、所选环境名和显式列在 `--remote-env KEY1,KEY2` 中的已配置变量。值通过 SSH 数据流传递。项目源码和工具日志仍可能含敏感内容，请检查同步范围并使用可信主机。
- 初次同步和重连按内容摘要比对。后续由本地文件事件触发，批量发送修改文件，重命名按删除和新增处理。远端校验后逐文件替换，仅删除受管文件。默认重启模式在批次完成后重新编译或重启，委托模式由框架在远端处理 HMR，`--no-watch` 只在连接时同步。每个成员最多 10 万个文件、2 GiB 内容，单帧元数据上限 32 MiB。
- 远端源码保留在目标目录内的 `.netba-dev/<标识>/src`，标识由本地成员路径、成员名和环境名决定。可通过 `--check --json` 预览目录。依赖需自行预置，Netba 不会自动执行包安装。停止后保留源码和工具缓存，远端修改不会回传到本地。

## 多环境与 Docker 开发依赖

下面的单项目示例让 API 等待 MySQL 和 Redis。先在项目根目录的 `.env.local` 和 `.env.test` 中分别写入一行 `DB_PASSWORD=应用密码`，在 `.mysql.env` 中写入 `MYSQL_ROOT_PASSWORD=独立的管理员密码`。使用各自的开发密码，并把这三个文件加入项目的 `.gitignore`。API 用 `demo` 用户访问 `demo` 数据库。把下面的配置放进 `netba.json`。

```json
{
  "name": "api",
  "dev": {
    "defaultEnvironment": "local",
    "envFile": ".env.local",
    "env": {"LOG_LEVEL": "debug"},
    "port": 9000,
    "services": {
      "db": {
        "type": "mysql",
        "envFile": ".mysql.env",
        "env": {
          "MYSQL_DATABASE": "demo",
          "MYSQL_USER": "demo",
          "MYSQL_PASSWORD": "${DB_PASSWORD}"
        }
      },
      "cache": {"type": "redis"}
    },
    "environments": {
      "local": {},
      "test": {
        "port": 9100,
        "envFile": ".env.test",
        "env": {"LOG_LEVEL": "warn"},
        "services": {
          "db": {"port": 13306, "persist": false},
          "cache": {"port": 16379, "persist": false}
        }
      }
    }
  }
}
```

```sh
netba dev --env test --check --json
netba dev --env test --doctor
netba dev --env test -d --wait
netba dev status db
netba dev logs cache -f
netba dev restart cache
netba dev stop
```

### 选择环境和传递变量

- `--env NAME` 优先于根 `dev.defaultEnvironment`。都未设置时直接使用基础配置。所选名称须在根 `dev.environments` 中声明。将同名配置递归合并到 `dev`，对象按键合并，数组和普通值替换，`null` 删除字段。工作区成员可在自己的 `dev.environments` 中覆盖同名环境的端口、依赖、变量等。命令行启动参数优先。
- 外部应用的变量从低到高依次来自父进程、根 `envFile`、根 `env`、成员 `envFile`、成员 `env` 和 `--env-file FILE`。最后写入会话控制变量、选定的 `NETBA_ENV`、已配置的监听地址和端口，以及直接依赖的容器地址。每个应用独立注入。编译器、内置 UI 和网关不接收这些覆盖。会话启动时读取一次，重启单服务沿用原快照。切换环境请停止并重新启动会话。
- 根、服务及命令行文件相对项目根目录，成员文件相对成员目录。文件必须在对应目录内，为至多 1 MiB 的 UTF-8 文本。每行写 `KEY=value`，支持 `export ` 前缀和成对的单引号或双引号。忽略空行和整行 `#` 注释，重复键取最后一项。文件值原样读取，不执行脚本、转义或多行展开。
- `env` 为字符串映射。仅 JSON 值支持 `${KEY}` 引用，依次查找命令行文件、当前层文件、已解析的根变量和父进程，不引用同一映射的其他键。缺失引用会报错。键使用英文字母、数字和下划线，不能以数字开头。Netba 控制变量、缓存令牌和依赖目录为保留项。
- 容器只接收自身 `envFile` 和 `env` 指定的变量，可按需显式引用共享值。服务专用密码应放入独立文件。预览的 `envKeys` 只列键名。Docker CLI 使用临时变量文件，取得容器 ID 后删除。Docker 管理员仍可查看容器环境，应用和镜像输出会原样进入日志。避免在命令参数和日志中输出凭据。

### 容器的启动和停止

| 服务类型 | 默认镜像 | 容器端口 | 默认就绪检查 | 默认持久化目录 |
| --- | --- | --- | --- | --- |
| `mysql` | `mysql:8.4` | 3306 | MySQL v10 握手 | `/var/lib/mysql` |
| `redis` | `redis:7-alpine` | 6379 | PING 返回 PONG | `/data` |
| `docker` | 必填 `image` | 必填 `containerPort` | TCP | 指定 `dataDir` 后启用 |

- 只在选中容器时需要本机 Docker CLI 和运行中的本地引擎。先确认当前 Docker 上下文指向本机。首次运行可能拉取镜像。`--check` 离线预览，`--doctor` 只查询一次 Docker 服务端版本。容器绑定 `127.0.0.1`，宿主机 `port` 默认等于 `containerPort`。容器不进入 HTTP 网关。Redis 预设无密码，适用于可信的单机开发环境。MySQL 需要非空的 `MYSQL_ROOT_PASSWORD`，握手检查不验证用户权限。
- `dev.services` 以服务名为键。支持 `image`、`command` 字符串数组、`port`、`containerPort`、`envFile`、`env`、`dataDir`、`persist`、`dependsOn`、`health`、`restart` 和 `readyTimeoutMs`。例如 `"webtest":{"type":"docker","image":"nginx:alpine","containerPort":80,"port":8181,"health":{"type":"http"}}`。命令参数直接传给镜像入口。容器就绪默认限时 120 秒，包含镜像拉取，支持 `--ready-timeout` 和 `--no-restart`。
- 默认启动全部服务。单项目未列出非空 `dev.dependsOn` 时等待所有容器。工作区在根 `dev.services` 定义容器，在需要它的成员上设置 `"dev":{"dependsOn":["db","cache"]}`。用 `--only api` 带上所需依赖，或 `--only db,cache` 只启动数据库和缓存。直接依赖应用可读取 `NETBA_SERVICE_DB_HOST`、`NETBA_SERVICE_DB_PORT` 和对应的缓存变量。服务名转大写，点和连字符改成下划线。
- 状态 PID 对应本机 Docker CLI。停止服务会按本次启动取得的完整 ID 停止容器，Docker 自动删除容器。命名卷按项目路径、环境和服务名隔离，停止或重启后保留。MySQL 初始化变量只在空数据目录生效。临时测试可设 `persist:false`，每次重启都会丢弃该次数据。并行环境请使用不同的 `--session`、环境名和端口。若宿主被强制终止，请用 `docker ps -a --filter label=io.netba.dev=true` 对照计划中的容器名检查遗留实例。Netba 不会接管同名容器或删除命名卷。

## 后台会话与服务控制

`netba dev` 默认在前台运行。对前后端工作区，可以在一个终端启动后台会话，再到其他终端查看状态或控制服务。以下命令假设工作区包含 `web` 和 `api`。用 Ctrl+C 结束状态监控或日志跟随，后台服务继续运行。

```sh
netba dev -d --wait
netba dev list
netba dev status
netba dev status api --watch
netba dev logs --tail 100
netba dev logs api -f
netba dev stop api
netba dev start api
netba dev restart web
netba dev stop
```

### 启动与定位

- `netba dev -d`、`netba dev --background` 和不带服务名的 `netba dev start` 等价。可组合 `--project`、`--only`、`--jobs`、`--reload` 等启动参数。`--check` 和 `--doctor` 只用于前台检查。
- 默认按项目根目录的规范路径定位会话。在其他目录使用 `netba dev status --project ./path/to/project`。也可以用 `netba dev -d --session demo` 指定名称，之后从任意目录执行 `netba dev status --session demo` 或 `netba dev stop --session demo`。会话名最多 64 字节，可包含小写英文字母、数字、点、下划线、加号和连字符，不能以点或连字符开头，不能以点结尾。不同会话需要独立的监听端口。
- `list` 列出运行中的会话，`list --all` 包含已停止会话。每个名称保留最近一次运行的状态和日志。同一个会话不能重复启动。管理命令直接访问会话记录，配置文件改坏后仍可停止会话。
- 默认在后台管理进程启动、端口预检完成后返回，服务可能仍在编译。`--wait` 或工作区 `dev.wait: true` 等到所有成员首次同时就绪。等待期间出现编译错误或重试耗尽，会关闭新会话并报错。启动命令最多等待 120 秒，超过后会提示如何查询，后台启动仍可继续。单项目使用 `--wait` 时请为外部服务指定端口。

### 状态、日志与操作

| 命令 | 行为 |
| --- | --- |
| `dev status [服务名] [--watch]` | 查看会话、网关、类型、状态、PID、端口、重启次数和最近错误。`--watch` 持续输出发生变化的快照。单项目服务名可从 `status` 获取 |
| `dev logs [服务名] [--tail N] [-f]` | 默认最近 100 条，合并生命周期事件、编译器和应用输出。`--follow` 或 `-f` 持续跟随，`--tail 0 -f` 只看新记录 |
| `dev stop 服务名` | 停止该服务的进程树、编译、探针和监听。网关对该服务返回 503。已运行的下游继续运行，源码变更不会自动拉起手动停止的服务 |
| `dev start 服务名` | 启动已停止的服务，恢复所需的依赖，保留正在运行的成员 |
| `dev restart 服务名` | 停止后重新启动指定服务。启动和重启命令确认控制请求已接收，用 `status --watch` 查看就绪结果 |
| `dev stop` | 停止整个会话，等待管理进程释放网关、子进程和会话锁 |

只可操作当前会话选中的服务。修改成员列表、启动配置或网关路由后，停止会话并重新启动。后台服务重试耗尽时只将故障成员标为 `failed`，保留其他服务和控制能力。修复后用 `restart` 恢复。即使所有成员都已停止，管理进程仍会保留，直至执行 `dev stop`。

管理命令支持 `--json`。`list` 输出数组，`status` 的 `services` 按成员名索引，包含 `ready`、`probe`、`dependsOn`、`since`、`lastError` 等字段。`status --watch` 和 `logs` 输出 JSON Lines。每条日志带 `run`、`seq`、`time`、`service`、`stream` 和 `message`。时间为 Unix 毫秒。日志跟随和状态监控在当前会话结束后退出。

### 存储与边界

每个后台会话使用一个独立的管理进程，控制请求只通过本机文件交换，不监听管理端口。状态和日志保存在 `NETBA_HOME/dev`，默认 `$HOME/.netba/dev`。在 Unix 上，会话目录要求私有权限 `0700`。日志每段最多 2 MiB，保留当前段与上一段，超长输出按约 16 KiB 分段。后台日志按行收集，应用自身的缓冲可能延迟输出，需要即时查看时请主动刷新输出流。高流量时较旧记录可能被覆盖。应用输出可能包含敏感信息，请妥善保护该目录。优先使用 `dev stop` 结束会话。强制杀死管理进程可能留下子进程，CLI 不会根据过期 PID 发信号。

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

- 工作区复用 `build` 的成员名、目录、语言及工具配置，按根文件内联定义，不合并成员目录里的 `netba.json`。NetbaUI 仍读取自己的 `netbaui.config.json`。用 `dev.dependsOn` 声明启动依赖，互不依赖的成员并行启动。
- `dev.role` 支持 `frontend`、`backend`、`worker`。默认 Rust、Go 和 `node.kind: "server"` 为后端，其他为前端。前后端端口分别从 5173、9000 按同角色的声明顺序编号，显式端口覆盖对应编号。worker 默认无端口。指定角色或名称只筛选启动项，保持其余编号不变。`--frontend` 与 `--backend` 互斥，可结合 `--only` 和 `--exclude`。
- 成员地址只允许回环 IP 或 `localhost`，默认 `127.0.0.1`。工作区 `--host`、`--port` 覆盖根 `dev.host`、`dev.port`，仅修改网关。启动前检查端口冲突。仅在可信网络中显式开放网关，开发服务没有登录保护。
- `--jobs` 或根 `dev.jobs` 控制同时执行的原生编译数（1–64，默认不超过 4）。运行中的服务不占编译名额。各成员独立监听，单个成员改动只重启该成员。`--debounce` 覆盖成员及根设置，`--no-watch` 作用于全部所选成员。Ctrl+C 统一关闭网关和子进程。`--json` 的 `gateway` 事件给出访问地址，成员事件带 `project`。监听成功不代表应用已就绪。

### 网关与热更新

- 默认网关为 `127.0.0.1:8080`。未配置 `dev.proxy` 时，`/` 转发到首个前端，`/api` 转发到首个后端，路径保持原样。只有后端时 `/` 转发到首个后端。声明 `proxy` 会替换默认规则。通过 `--no-gateway`、`dev.gateway: false` 或空路由表关闭网关。
- 只允许有端口的工作区成员作为目标。按路径段最长前缀匹配，`/api` 不匹配 `/apix`。除根路径外前缀不带结尾斜杠。`stripPrefix` 默认关闭，打开后只移除前缀，保留查询字符串。未匹配返回 404，目标被筛掉返回 503，服务尚未监听或重启时可能返回 502。
- 网关流式转发 HTTP/1.1 和 SSE，保留 Host，设置 `X-Forwarded-For`、`X-Forwarded-Host`、`X-Forwarded-Proto`。WebSocket 升级默认开启，单条规则可用 `websocket: false` 禁用。透传子协议及双向数据，连接上限 256，等待上游响应头最多 60 秒。
- 前端建议挂载在 `/`，框架 HMR 客户端使用浏览器当前入口和端口。对于裸 `vite`、`vite dev` 或 `vite serve` 脚本，工作区自动传递成员地址、端口和 `--strictPort`。自定义脚本需自行使用分配的地址。若框架写死 HMR 地址，请调到网关地址。NetbaUI 工作区用 `netba dev --reload`，确保预览资源及 `/_netbaui/` 路由到同一成员。

## 服务依赖、就绪与失败重启

如果前端启动时需要访问 API，在前端成员的 `dev.dependsOn` 中声明 `api`。下面的配置要求 API 监听 `127.0.0.1:9000`，且 `GET /ready` 只在可以接收请求时返回 2xx。前端启动后还要等其端口可连接，工作区才会报告就绪。

```json
{
  "dev": {
    "wait": true,
    "readyTimeoutMs": 30000,
    "restart": {
      "maxRetries": 3, "delayMs": 250,
      "maxDelayMs": 5000, "resetAfterMs": 30000
    }
  },
  "projects": [
    { "name": "web", "path": "web", "dev": { "dependsOn": ["api"] } },
    {
      "name": "api", "path": "api",
      "dev": {
        "role": "backend", "port": 9000,
        "health": {
          "type": "http", "path": "/ready",
          "timeoutMs": 1000, "intervalMs": 1000, "failures": 3
        }
      }
    }
  ]
}
```

```sh
netba dev --only web --check --json
netba dev --wait --ready-timeout 20000 --json
netba dev --no-restart
```

### 启动顺序

- `dev.dependsOn` 接受工作区成员名数组。`--only`、`--frontend`、`--backend` 自动带上直接和间接依赖。排除必需成员、引用未知成员、重复依赖或形成环都会在启动前报错。成员外层的 `dependsOn` 只定义构建顺序。
- 各成员在自己的直接依赖全部就绪后启动。独立分支并行运行，等待期间不占用 `--jobs` 名额。`--check --json` 按声明顺序显示成员及从 0 开始的依赖层级 `level`。`--doctor` 和 `--check` 都不会发送健康检查请求。
- 默认只对被依赖且有端口的外部服务自动启用 TCP 检查。其他外部服务可以显式设置 `dev.health`。无探针时，以进程启动为准。NetbaUI 在工作区中以首次构建并发布预览成功为准，使用内置监听，不接受成员级探针或重启配置。
- `--wait` 或工作区根 `dev.wait: true` 为所有有端口的外部服务补上 TCP 检查，保留显式探针。无端口 worker 在进程启动后就绪。全部成员首次同时就绪时产生一次 `workspaceReady` 事件。前台命令继续运行，后台启动命令返回会话状态。单项目也可用 `netba dev --wait --port 9000` 并等待 `ready`。
- `--json` 下，`waiting` 表示等待依赖，`running` 和 `restarted` 表示进程已启动，`ready` 表示成员就绪。等待、重试和未就绪期间，网关对该成员的新请求返回 503。依赖故障不会强制重启已经运行的下游，下游下次启动时会重新等待。

### 探针和重试

- `dev.health.type` 支持 `tcp`（默认）和 `http`。探针直连成员的回环地址和端口，绕过网关。HTTP 对 `path`（默认 `/`）发送 GET，仅接受 2xx，不跟随重定向。`path` 必须以单个 `/` 开头。单项目配置探针时需指定端口。
- `--ready-timeout MS` 覆盖成员和根 `dev.readyTimeoutMs`（1–3600000，默认 30000）。每次启动进程后重新计时，只限制探针等待，不含依赖等待和编译。单次检查受 `timeoutMs`（1–60000，默认 1000）和剩余就绪时间共同限制。初次未就绪时检查间隔上限为 100 毫秒。
- 就绪后每隔 `intervalMs`（50–60000，默认 1000）检查。连续失败达到 `failures`（1–100，默认 3）时停止进程树。检查成功会清零连续失败次数。就绪超时、持续不健康和非零退出触发重试。被依赖、启用探针或工作区开启 `--wait` 的常驻服务正常退出也会重试。
- 工作区外部服务默认启用 `dev.restart`。成员对象完整覆盖根策略，缺省字段使用上例默认值。单项目在配置 `dev.restart`、`dev.health` 或 `--wait` 时启用。`maxRetries` 为额外尝试次数（0–100）。等待时间从 `delayMs` 起逐次翻倍，到 `maxDelayMs` 封顶（1–60000 毫秒）。就绪后稳定运行 `resetAfterMs`（1000–3600000）或源码更新成功后重置预算。
- `unhealthy`、`retrying`、`failed` 分别报告探针故障、重试次数与延迟、重试耗尽。前台耗尽后停止整个会话并以非零状态退出。已启动的后台会话保留其他成员。`--no-restart` 等同于将重试次数设为 0，保留源码监听。`--no-watch` 不会关闭故障恢复。Rust 和 Go 故障重启复用已编译程序。缺少工具、无法启动命令等启动错误直接报错，监听模式下的编译错误等待下一次编辑。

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
- `--no-watch` 关闭 Netba 的监听，保留脚本自身行为。未启用重试策略的单项目随外部程序退出。NetbaUI 只构建一次并持续提供预览，不能同时指定 `--reload`。
- `restart` 模式用原生文件事件，默认合并 150 毫秒内的变更。`--debounce MS` 或 `dev.debounce` 接受 1 至 60000 毫秒。默认监听 Rust、Go 或前端源文件及相关清单。`dev.watch` 增加项目相对 glob，`dev.ignore` 排除匹配项。默认跳过 `target`、`node_modules`、`build`、`dist`、`.git`、`.netba-cache` 等输出和依赖目录。框架委托和 UI 预览沿用各自规则。
- Rust 和 Go 复用工具链本地缓存。编译期间旧服务继续运行。编译失败会等待下次修改，成功后停止旧进程并启动新程序。切换期间可能短暂不可用。未启用重试策略的单项目在重启监听模式下退出后等待下一次修改。
- 开发默认在本机运行，显式指定 SSH 时才会连接远端。不会启用构建节点池、写入 `build/` 的受管制品或发布归档。工具链、脚本和 UI 仍可能生成各自的文件。

## 检查和事件

`--check` 只解析计划，不启动工具、监听或服务。`--doctor` 检查选中的工具链或 UI 运行库，不运行开发脚本。它们互斥，配合 `--json` 输出单份报告。

长运行的 `--json` 在 stdout 输出 JSON Lines，外部程序和编译器日志写入 stderr。`started` 表示会话启动，`changed` 记录一批改动的代表路径，`building`、`built`、`error` 表示编译进度，`running`、`restarted` 带有进程 ID 和代次，`exited` 和 `stopped` 表示进程和会话结束。进程启动不保证端口就绪。NetbaUI 保留 `ready`、`preview`、`built` 和 `error` 等原有事件。
