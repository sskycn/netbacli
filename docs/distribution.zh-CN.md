# 制品分发、安装与回滚

[English](distribution.md) · [构建与打包](release.zh-CN.md) · [命令手册](commands.zh-CN.md) · [滚动发布、灰度和集群回滚](rollout.zh-CN.md)

`netba release` 只构建。下面以名为 api 的原生项目为例，构建一次，再选择发布位置。所有示例均使用已审核的项目和制品。使用 `--json` 可读取结构化结果。

```sh
netba release releases/api --release-version 1.2.0
netba release push releases/api --registry ./store --check --json
netba release push releases/api --registry ./store
netba release pull api 1.2.0 ./download --registry ./store
netba install --release ./download --check
netba install --release ./download
netba info api
netba start api
```

## 清单和信任边界

分发使用 `release.json` 以及其中列出的 ZIP 或 tar.gz 归档，包括联合发布中的所有项目。推送前校验所有归档的大小和 SHA-256。拉取时按清单还原目录结构，重新生成 `checksums.sha256`，全部通过后才提交到新目录。安装和部署只读取选中的归档。散装文件需重新打包。单独构建的 NetbaUI 站点使用 `netba ui deploy`。

推送结果的 `sha256` 是原始清单的摘要。通过可信渠道保存这 64 个小写十六进制字符，拉取、安装、更新和部署时用 `--sha256 HEX` 固定清单。未经固定的清单只能检查文件是否与仓库提供的内容一致。摘要无法证明发布者身份，务必使用可信来源。清单上限为 4 MiB，每个归档及其展开内容分别上限 16 GiB、20 万个文件。解包要求普通文件和相对路径，拒绝链接及路径穿越。

`--check` 不联系远端。推送检查本地清单与全部归档，部署检查选中归档并计算版本 ID，本地安装、更新与回滚检查文件和登记状态。`pull` 和直接从仓库安装、更新的检查仅验证本地参数，不能确认远端版本或凭据。需要完整预检时，先拉取再执行 `install --release DIR --check`。

## GitHub Release

```sh
netba release push releases/api --github owner/repo --draft
# 草稿经审核并发布后
netba release pull api 1.2.0 ./from-github --github owner/repo
```

仅该适配器需要 PATH 中已认证的 GitHub CLI `gh`。默认标签为 `v1.2.0`，用 `--tag TAG` 指定其他标签，读取时保持一致。推送调用 `gh release create` 并生成说明，可加 `--prerelease`。清单含完整的 40 位提交 ID 时传给 `--target`，该提交应已推送到目标仓库。缺少提交 ID 时要求远端标签已存在。联合发布在 GitHub 上按文件名平铺附件。失败后检查草稿、标签和附件再重试，命令不会删除已有 Release。

## 目录与 HTTP 制品仓库

```sh
netba release push releases/api --registry https://packages.example.org/raw --token-env NETBA_TOKEN
netba release pull api 1.2.0 ./from-http --registry https://packages.example.org/raw --token-env NETBA_TOKEN --sha256 "$MANIFEST_SHA256"
```

两种仓库均按 `ROOT/名称/版本/` 存储清单、校验文件和归档。目录仓库使用暂存目录和拒绝覆盖的重命名。HTTP 仓库需支持普通 GET 和带 `If-None-Match: *` 的 PUT，服务端必须拒绝覆盖，最后上传清单。中断可能留下部分文件，核对仓库后清理未完成的版本或换用新版本号。单次请求时限 300 秒，直连且不跟随重定向。URL 不允许携带登录信息、查询参数或片段。可从指定环境变量读取 Bearer 令牌。仅回环测试允许不带令牌的明文 HTTP。

## 产品安装、更新与本机回滚

```sh
# 假设 api 1.2.0 已安装，仓库已有 1.3.0
netba update api --release-version 1.3.0 --registry ./store
netba rollback api 1.2.0 --check
netba rollback api 1.2.0

# 从联合发布 suite 中仅安装 worker
netba install suite --release-version 2.0.0 --github owner/suite --only worker --bin worker
# Node 服务使用打包的 package.json main
netba install --release ./service --node "$(node -p process.execPath)" --name service
```

- `install` 新增登记，`update` 要求已通过制品安装。两者都接受 `--release DIR` 或仓库名称与确切版本。联合发布必须用 `--only MEMBER`。默认产品名是成员名或发布名，可用 `--name` 指定以小写字母开头、只含小写字母、数字和短横线的标识，最长 64 字节。更新时沿用同一标识。
- 默认选择本机平台。可用 `--target` 选择兼容的 musl 或 GNU 变体。多可执行文件用 `--bin` 给出包内相对路径，Node 使用绝对运行时路径。更新时同样指定所需选项。静态 web 产物请使用部署命令。
- 版本保存在 `$NETBA_HOME/releases/产品/版本/app`，默认根目录为 `~/.netba`。校验通过后才在锁内切换产品登记。若登记已被其他进程更改会拒绝覆盖，已准备的版本可能留在磁盘上。同一版本只能复用相同内容及启动配置。回滚会复核文件摘要、可执行文件列表和启动配置。运行日志与数据请放到应用目录之外。
- 只登记 `start`，工作目录是该版本的 app。切换不启动或重启进程。`uninstall` 只移除登记，保留版本文件。已有的 `install product.json`、`update product.json` 仍可管理外部程序。

## Linux SSH 部署与回滚

```sh
netba deploy ops@host:/srv/api --release ./cross --only api --target linux-amd64 --check
netba deploy ops@host:/srv/api --release ./cross --only api --target linux-amd64 --json
netba rollback ops@host:/srv/api "$PREVIOUS_RELEASE_ID"
```

示例中的 cross 是联合发布目录。单项目省略 `--only`，只有一个目标时可省略 `--target`。选择与服务器匹配的 Linux 目标或 web。Node 服务须在匹配的 Linux 环境中打包。部署前确认本地有 ssh 和 tar，主机密钥已经核实，可非交互登录。远端需有 POSIX sh、flock、GNU tar、findutils 和 coreutils。每个应用预建独占、初始为空的真实绝对目录，不与 UI 站点共用。远端无需安装 Netba。

本地解包后重新生成传输包。远端加锁、核验文件和执行权限清单，在 `.netba-releases` 中保留各版本，原子切换 `current` 链接。目录及可执行文件权限为 0755，其他文件为 0644。应用或静态服务器应从 current 加载。回滚参数使用部署结果的 `previous` 或此前记录的 `release`，均为 64 位摘要，首次部署没有前一版本。回滚会重新校验目标。不传服务或健康检查参数时，仅切换文件。连接和总时限分别用 `--connect-timeout`、`--timeout` 设置，默认 15 和 300 秒。SSH 超时后先检查远端 current 再决定是否重试。

## 自动重启、健康检查和失败回滚

应用、静态站点部署及手动远程回滚共用这些选项。下面假设远端已有 `api.service`，从 `/srv/api/current/api` 启动，在 `127.0.0.1:8080/ready` 报告就绪。先执行离线预检。

```sh
netba deploy ops@host:/srv/api --release ./cross --only api --target linux-amd64 \
  --service api --health-url http://127.0.0.1:8080/ready --check --json

netba deploy ops@host:/srv/api --release ./cross --only api --target linux-amd64 \
  --service api --health-url http://127.0.0.1:8080/ready \
  --restart-timeout 20 --health-timeout 45 --health-interval 2 --json

netba rollback ops@host:/srv/api "$PREVIOUS_RELEASE_ID" \
  --service api --health-url http://127.0.0.1:8080/ready --json
```

| 参数 | 行为 |
| --- | --- |
| `--service UNIT` | 重启一个已加载的 systemd 服务，再用 `is-active` 确认运行状态。可省略 `.service` 后缀，支持 `api@prod` 这样的具体实例 |
| `--service-scope system` | 默认使用系统管理器。用户单元改用 `--service-scope user` |
| `--restart-timeout 30` | 每次 systemctl 调用的超时秒数，包括预检和恢复 |
| `--health-url URL` | 在远端用 curl 发起 GET，仅接受 2xx。允许 HTTP 或 HTTPS 的 127.0.0.1、localhost、[::1]，不带凭据、查询或片段。禁用代理、跳转和 curl 配置 |
| `--health-timeout 30` | 每个版本的整个就绪窗口，含等待间隔。首次立即检查，单次请求最长 3 秒 |
| `--health-interval 1` | 未就绪时等待的秒数。所有时间均使用正整数秒 |

只传 `--service` 会重启并检查运行状态。只传 `--health-url` 时不会操作进程，适合能直接读取 current 的静态站点。两者同时使用时，依次重启、检查 HTTP、确认服务仍在运行。让探针直接命中本机部署实例，避免缓存或其他实例误报成功。每次部署和手动回滚都需要显式传入所需选项。预检只显示 `activation` 计划，不验证远端环境。

远端需提供 GNU timeout 及所选功能对应的 systemctl 和 curl。SSH 用户必须具有非交互操作该单元的权限，CLI 不调用 sudo，也不创建单元。用户级管理器需要能在 SSH 退出后继续运行。重启会中断现有进程，请将日志、数据和配置放在版本目录之外。

**故障处理**

1. 切换前检查所需工具、单元加载状态和文件完整性。检查失败不切换。远端目录锁覆盖切换、重启、探测和恢复。
2. 重启、运行状态或 HTTP 检查失败时，重新校验前一版本，原子切回后按同一策略重启并再次检查。恢复最多一次。即使恢复成功，原命令仍以非零状态退出，`--json` 的 `error.message` 会记录原因和恢复结果。
3. 首次激活失败会撤销 current，并在指定服务时尝试停止该单元。重复激活当前版本失败时保留原链接。旧版本校验失败或链接已被外部改动时拒绝覆盖。恢复后仍不健康时保留已恢复的链接并报告失败。失败制品保留供排查，数据库和业务数据不会随之回滚。
4. 为 `--timeout` 留足传输、两次启动和两轮健康检查的时间。客户端超时、SSH 中断或主机故障可能导致结果未知，重试前在远端确认 `readlink current`、`systemctl is-active api.service` 和就绪端点。
