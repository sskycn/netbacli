# Netba CLI 命令手册

[English](commands.md) · [安装](../README.zh-CN.md)

| 任务 | 命令 | 要点 |
| --- | --- | --- |
| 创建项目 | `netba ui init [目录] --template shell` | 模板有 minimal、shell、admin、workshop，默认 minimal |
| [前后端开发](dev.zh-CN.md) | `netba dev [--project DIR] [--type TYPE]` | 自动识别单项目或联合启动工作区。支持 `--only`、`--exclude`、`--frontend`、`--backend` 筛选，`--no-gateway` 关闭 HTTP、WebSocket 和 HMR 转发。`--wait` 等待就绪，`--ready-timeout MS` 限制探针等待，`--no-restart` 禁用故障重试。可用 `--check`、`--doctor` 和 `--json` |
| [远程开发](dev.zh-CN.md#远程开发与前后端联合调试) | `netba dev --remote HOST:/DIR [--remote-only NAMES]` | SSH 增量同步及联合调试。支持 `--remote-bin PATH`、`--remote-env KEYS`、`--forward LOCAL:REMOTE`、`--reverse LOCAL:REMOTE` |
| [开发环境](dev.zh-CN.md#多环境与-docker-开发依赖) | `netba dev --env NAME [--env-file FILE]` | 选择环境、覆盖应用变量，通过 `dev.services` 管理 MySQL、Redis 和其他 Docker 依赖 |
| [开发会话](dev.zh-CN.md) | `netba dev -d [--session NAME]` | `dev list`、`dev status [服务名] --watch`、`dev logs [服务名] -f`、`dev start 服务名`、`dev restart 服务名`、`dev stop [服务名]` |
| 监听、预览 | `netba ui watch`、`netba ui dev --reload` | watch 只构建，dev 增加应用预览 |
| 可视化开发 | `netba studio dev --reload` | 安装 Studio 宿主后同时启动编辑器和预览，`--no-studio` 仅预览 |
| 多项目管理 | `netba studio projects 目录` | 指定已存在的工作目录 |
| 编译单页 | `netba ui compile src/pages/index.html -o single/index.html` | 输入和输出相对项目配置文件 |
| 分析 | `netba ui analyze --json`、`netba ui build --analyze --json` | 前者只分析，后者输出构建结果和优化决策 |
| 校验 | `netba ui check`、`netba ui check --deep`、`netba ui test` | 深度校验需要已有构建产物 |
| 同步接口页面 | `netba ui openapi --help` | 支持 OpenAPI、Swagger 和批次清单 |
| 更新内容 | `netba ui content [--write]` | 适用于 Studio 生成的内容站点，默认预览 |
| 升级或恢复生成代码 | `netba ui upgrade [--rollback ID]` | 写入需要 `--write --expect HASH` |
| 构建并校验应用 | `netba ui publish --json` | 可写入受管内容并深度校验 |
| [多语言构建](build.zh-CN.md) | `netba build --target linux-amd64,linux-arm64 --jobs 2` | 支持 Rust、Go、JS、TS 和 NetbaUI，`--check --json` 预览，`--debug` 调试 |
| 构建环境 | `netba build --list-targets --type rust` | 离线查询目标。用 `netba build --doctor --json` 检查已选项目工具链 |
| 联合构建 | `netba build --project-target api=linux-armv7,linux-riscv64 --project-target worker=host` | 逐个指定工作区成员的目标，可配合 `--only` |
| 增量构建 | `netba build --incremental --json` | `dependsOn` 编排上游，`--rebuild` 刷新缓存，`--no-cache` 禁用缓存 |
| 远程缓存 | `netba build --remote-cache ci@cache:/srv/objects --cache-required` | [共享存储和跨机器复用](build.zh-CN.md#远程缓存与分布式构建) |
| 分布式构建 | `netba build --worker ci@builder:/srv/project --worker local` | 按计划轮询，默认使用已有检出 |
| 智能调度 | `netba build --worker ci@builder:/srv/jobs --sync-source --schedule smart --worker-retries 2` | [自动同步与跨节点依赖](build.zh-CN.md#ssh-构建节点)。用 `--doctor --worker ci@builder:/srv/jobs` 检查节点 |
| 节点池 | `netba build pool workers.json list --json` | 查看[节点池配置](build.zh-CN.md#节点池与动态调度) |
| 动态构建 | `netba build --worker-pool workers.json --sync-incremental --progress --cache-max-age 14` | 动态分配任务，在可信节点保留源码，显示实时进度并清理旧缓存 |
| CI 分片 | `netba build --target linux-amd64,linux-arm64 --shard 1/2` | 各片共享缓存，全部完成后汇总发布 |
| 复用发布 | `netba release --reuse-build` | 缺失或损坏时退出。用 `release --incremental` 自动补构建 |
| [多语言本地发布](release.zh-CN.md) | `netba release [目录]` | 使用 `--target`、`--project-target`、`--jobs` 和 `--only` 选择平台、并发和成员，`--check` 查看计划 |
| [制品分发、安装与回滚](distribution.zh-CN.md) | `netba release push DIR`、`netba release pull NAME VERSION DIR` | 指定 `--github OWNER/REPO` 或 `--registry PATH_OR_URL` |
| 管理本机版本 | `netba install --release DIR`、`netba update --release DIR` | `netba rollback NAME VERSION` 重新校验并切换登记 |
| 部署应用 | `netba deploy HOST:/ROOT --release DIR` | `netba rollback HOST:/ROOT ID` 恢复远端版本 |
| [滚动发布、灰度和集群回滚](rollout.zh-CN.md) | `netba deploy --hosts hosts.txt --release DIR --canary 10% --batch-size 2` | 按清单顺序选灰度节点，复检通过后分批发布。失败时反向逐批恢复 |
| [HAProxy 摘流与流量灰度](traffic.zh-CN.md) | `netba deploy --hosts hosts.txt --release DIR --lb lb.json --canary 1 --traffic-steps 5,25,50 --canary-wait 30` | 自动摘流、按权重分档复检，失败时恢复版本和权重 |
| [重启和健康检查](distribution.zh-CN.md#自动重启健康检查和失败回滚) | 部署或远程回滚时加 `--service api --health-url http://127.0.0.1:8080/ready` | 重启或检查失败会尝试恢复原版本。用 `--check --json` 离线预览 |
| 创建独立发布目录 | `netba ui release releases/v1` | 父目录需存在，目标目录必须是新的 |
| 验证或启动站点 | `netba ui serve`、`netba ui preview` | 两者等价，`--check` 只校验 |
| 计划静态部署 | `netba ui deploy user@host:/srv/site --check --json` | 只计算清单，无 SSH 连接。去掉 `--check` 才会执行远端切换 |
| 切回静态版本 | `netba ui rollback user@host:/srv/site RELEASE_ID` | 重新验证指定版本并切换远端 current 链接 |
| 框架维护、Rust 嵌入 | `netba ui dist --manifest`、`netba ui embed` | 分别在 NetbaUI 源码根目录、设置了 OUT_DIR 的 Cargo 构建脚本中运行 |

`analyze` 只检查、不发布，并报告每页的传输体积估算（包括可达的延迟加载资源）；`build --analyze` 会发布并附带优化决策。`test` 的无障碍或过时标记检查出现 NB7 警告时返回失败。

`content`、`content --write` 和 `publish` 使用相同的路由检查，覆盖手写页面、生成页面、目录首页、无扩展名别名及动态参数。文章和草稿不能用 `index`、`404` 或 `error` 作 slug。企业站保留 `news`，内容站保留 `topics` 和 `search`。自动分页从 `page-2` 开始，`page-1` 和 `page-02` 仍可用。已登记在原集合中的同名文章可继续使用，直到分页实际需要该地址。

`content --write` 和 `publish` 在持锁时复核工作区版本、文章清单、路由源码和生成内容，即使没有计划变更也会检查。写入输出前和安装后都会复核输入，校验通过后才释放输出备份。失败时恢复本次修改，遇到外部修改时保留现场并报告冲突。若输入已变化，请先用 `netba content --json` 重新审阅。生成页面和引用路径遵循项目的 `src`、`pages` 和 `layouts` 配置。标签去除首尾空格后按首次出现顺序去重，保留大小写差异。

构建、发布和清理共用产物清单旁的锁文件。默认输出目录对应 `.dist.netbaui-state.lock`，请保留此文件。命令执行期间请勿为它创建链接、重命名或删除它。若等待锁时配置发生变化，请核对配置后重试。进程退出时操作系统会释放锁。只读检查会使用已有锁，不创建锁文件。

无法创建历史记录时，命令会在写入源码前停止。完整回滚会清理本次待处理记录。部分回滚会保留记录并标记 `rollbackIncomplete`。异常中断后，下次写入会核对原源码目录、文件和目录状态，只清理已确认恢复的记录。若源码已保存但历史归档失败，警告会输出到 stderr 或 JSON 的 `warnings` 数组。请保留提示中的 `.netbaui/history/*.pending.json` 供恢复使用，重试前先核对已保存的文件。恢复操作会拒绝不完整的文件条目，并保留原始记录。新版历史记录绑定源码目录，恢复前请切换回原目录。旧版记录没有目录信息，恢复前请核对当前 `src`。

Windows、Linux 和 macOS 的 `release` 和 `package` 都会拒绝覆盖已有目标，包括构建期间由其他进程新建的目录。发布后请保持文件不变。`serve` 在返回静态内容或 304 前，按清单校验实际选中的原文件或压缩文件。校验失败时返回 HTTP 500 和 `Cache-Control: no-store`，不附带 ETag。可恢复原文件，或发布新版本并重新启动服务。

`serve` 每站点最多保留 32 MiB 内存缓存和 128 MiB 临时文件缓存。启动时预载不超过 8 MiB 的响应，按需加载时不超过 16 MiB 的响应保存在内存中，更大的响应使用私有临时文件。CLOCK 淘汰策略优先保留近期重复访问的响应。缓存淘汰后，正在读取的请求仍可读完原快照。GET、HEAD 和条件请求会检查已打开文件的身份和时间戳。元数据变化或无法可靠判断时重新计算摘要。

`serve` 和 `preview` 需要带 manifest 的已发布站点，例如 `netba build --manifest` 的结果。默认输出目录为 `dist`，监听 `127.0.0.1:4177`；可通过 `--out-dir`、`--host`、`--port` 和 `--base` 指定站点和监听地址。`--check` 不监听，也不获取 SSR 数据；只有配合它才能使用 `--json`。`--ssr` 路由文件必须位于公开目录之外；SSR 需要 `.nbhtml` 模板、显式构建 base 和已配置的 origin 环境变量。

静态部署使用本机 SSH 和 tar，远端为 Linux 专用目录，首次安装时应为空。使用非交互式 SSH 登录，提前核实主机密钥。该操作仅发布清单中的公开静态文件。应用 API、SSR 服务和编辑器不随之部署。部署和回滚通过校验后，将公开目录权限设为 `0755`，公开文件（含压缩版本）设为 `0644`。部署根目录及其父目录的访问权限由运维人员管理。

单机 `deploy` 和 `rollback` 支持 `--connect-timeout 秒数`（SSH 连接，默认 15 秒）和 `--timeout 秒数`（总时限，默认 300 秒），均为正整数。校验、暂存、打包和 SSH 共用总时限。若在 SSH 阶段超时，远端可能已经完成切换，重试前请先检查 `current` 链接。

### 审阅和自动化

OpenAPI 接受 UTF-8 的 OpenAPI 3.0/3.1 或 Swagger 2.0 JSON/YAML 文件及 HTTP(S) URL。`--list` 无需项目即可发现资源；默认预览计划，`--check` 报告待处理变更，`--write --expect HASH` 应用已审阅计划。`--batch FILE` 指定批次清单，默认使用配置文件旁的 `netbaui.openapi.json`；`--list`、`--check`、`--write` 互斥。

在 shell 项目中，使用自己的 `api.yaml` 或项目内的 `netbaui.openapi.json`。预览后检查返回的 `planHash` 及文件列表，再按同一组参数写入。若计划已变化，重新预览。

```sh
netba ui openapi api.yaml --menu --json
netba ui openapi api.yaml --menu --write --expect REVIEWED_HASH
netba ui openapi api.yaml --menu --check --json
netba ui upgrade --check --json
```

`--json`、`--help`（`-h`）和 `--version`（`-v`）均可放在命令前后，但必须位于 `--` 之前。`--json` 的支持范围取决于命令，交互式编辑器和运行中的发布服务器不接受它；该选项只能指定一次。`--` 后的参数按原样传递。管道读端关闭时保留命令退出码，其他标准输出错误写入 stderr 并返回 1。

支持 `--json` 的短任务向 stdout 输出一个 JSON 文档，开发服务器和监听任务则每行输出一个事件。退出码 0 表示成功，1 表示失败，2 表示 OpenAPI 或升级检查发现待处理变更。工具不自动确认写入或清理草稿。配置文件默认为 `netbaui.config.json`。可用 `--config FILE` 指定其他项目配置，`--ui-root DIR` 指定匹配的运行库。

### 从旧脚本迁移

- NetbaUI 和 Studio 已移除独立命令。把 `pnpm exec netbaui`、`netbaui` 或 `netbaui-rs` 换成 `netba ui`，把 `netbastudio` 换成 `netba studio`。原 `netbaui-rs studio DIRECTORY` 可换成 `netba studio projects DIRECTORY`。
- `netba build`、`netba check`、`netba openapi` 等短命令也可用。`netba dev` 自动识别项目类型。仅预览 UI 可用 `netba ui dev`。需要编辑器时显式用 `netba studio dev`。
- 若旧脚本必须使用原文件名，在独立安装目录内为 `netba` 创建名为 `netbaui-rs` 或 `netbastudio` 的硬链接或副本。名称决定兼容模式。替换安装包后需重新创建链接。旧版使用的 `NETBASTUDIO_BIN` 不再触发外部程序。NetbaUI 的 Node 接口和 Studio 集成测试改用 `NETBA_BIN` 或 PATH 查找 `netba`。直接使用 `@netba/ui` 的 CSS、ESM 不需要 CLI。
- `netba --version` 显示 CLI 版本，`netba ui --version` 显示 NetbaUI SDK 版本。编辑器和多项目管理需要额外安装宿主。


## 统一入口和参数

在项目根目录执行 `netba new` 或 `netba init`。已有项目可以直接执行 `netba build`。顶层 `build` 会识别项目类型，混合项目可用 `netba ui build` 指定 UI 编译器。`studio` 共享 `init`、`dev`、`watch`、`build`、`check`、`test`、`clean`、`doctor`、`openapi`、`upgrade`、`content` 和 `publish`，但不支持 UI 专属命令及 `new`、`run`、`package`、`generate` 等别名。其他等价入口如下。

| 命令 | 行为 |
| --- | --- |
| `netba run --reload` | 等同于 `ui dev --reload`，启动应用预览 |
| `netba generate openapi api.yaml` | 等同于 `openapi api.yaml`，默认预览计划 |
| `netba package releases/v1` | 等同于 `netba ui release releases/v1`，生成可验证的新目录 |
| `netba clean --check --json` | 预览受管文件。去掉 `--check` 执行清理。保留未登记文件和状态账本，发现修改则拒绝清理 |
| `netba doctor --json` | 检查运行库版本、导出和文件摘要，并检查显式指定或当前目录中的配置 |
| `netba studio` | 等同于 `studio dev`，宿主查找顺序为绝对路径 NETBA_STUDIO_BIN、同目录程序、studio 产品登记 |
| `netba help`、`netba help build`、`netba version` | 也支持 `--help`、`--version` 和 JSON |

显式选项覆盖所选配置文件，缺省项使用 SDK 默认值。项目选项包括 `--src`、`--pages`、`--out-dir`、`--base`、`--host`、`--port`；构建模式包括 `--asset-mode auto|full`、`--html-mode readable|compact|minimal`、`--css-mode full|shared|page`、`--js-mode modules|shared`。布尔选项 `manifest`、`minify`、`strict`、`manual`、`optimize`、`max-compress` 和 `precompress` 支持 `--NAME` 或 `--no-NAME`。各命令支持的选项不同：例如 `serve` 只接受站点和监听选项，单文件 `compile` 接受 `-o`/`--output`。详见 `netba ui --help` 和 `netba serve --help`。项目路径相对于配置文件解析。运行库默认使用可执行文件旁的 ui/。`--quiet` 抑制普通输出，保留请求的 JSON 和诊断。`--verbose` 将命令及工作目录写入 stderr。两者互斥。错误保留 NB 诊断码与原有字段。监听事件含 event，可能包含 url、report、message 或 error。可视化会话、Cargo 构建指令和长驻的发布站点使用各自的文本协议。

## 本地产品登记

只登记已安装且可信的可执行文件。将下列示例的路径、版本和参数改成实际产品提供的值，保存为 product.json。

```json
{"schema":1,"name":"db","version":"1.0","executable":"/opt/netba/db","actions":{"status":["status"],"logs":["logs"]}}
```

执行 `netba install product.json` 新增，`netba update product.json` 更新已登记项。`netba list --json` 和 `netba info db` 查看登记。`netba uninstall db` 只删除登记文件。默认保存到用户目录的 .netba/products，可用绝对路径 NETBA_HOME 覆盖 .netba。名称以小写字母开头，后续允许小写字母、数字和连字符，最长 64 字节。Windows 使用绝对 exe 路径。

注册、更新和卸载共用 `products/.lock` 文件进行跨进程互斥。查询单个产品和列出产品时，会对已有锁文件加共享读锁。进程退出时操作系统释放锁。即使已卸载最后一个产品，也请保留此文件。

`start`、`stop`、`restart`、`status` 和 `logs` 只执行已声明动作。例如 `netba logs db -- --tail 30` 按参数数组直接调用程序，输出和退出状态由产品提供。若指定 `--json`，产品也必须支持它。CLI 将该选项放在已登记动作之后、透传参数之前。例如 `netba logs db --json -- --tail 30 -- access` 会向上述程序传入 `logs --json --tail 30 -- access`。描述文件登记不会下载软件。制品安装请使用 `--release` 或指定仓库。系统服务配置由运维人员管理。Studio 可以用名称 studio 和空 actions 登记。
