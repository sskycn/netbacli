# Netba CLI

[English](README.md) · [命令手册](docs/commands.zh-CN.md) · [架构](docs/design.zh-CN.md) · [审核清单与迁移](docs/migration.zh-CN.md) · [基准测试](docs/compiler-benchmark.zh-CN.md) · [优化方案](docs/optimization.zh-CN.md)

一个 `netba` 命令提供多语言构建、发布部署、前后端开发工具和本地产品管理。Rust Workspace 独立构建，无需 NetbaUI 或 NetbaStudio 源码。安装包包含 netba、ui/ 和 manifest.json。本地 UI 开发无需 Node.js、Rust 或网络连接。访问外部 API 和远程部署需要相应连接。

## 快速开始

校验压缩包旁的 `.sha256`，解压到独立目录，将该目录加入 PATH，保持 `netba` 与 `ui/` 同级。Windows 文件名为 `netba.exe`。在源码仓库完成构建后，也可用 `export PATH="$PWD/kit:$PATH"` 试用。

```sh
netba doctor
netba new demo --template shell
cd demo
netba dev --reload
```

打开打印的本机地址预览应用。按 Ctrl+C 退出。已有项目可直接进入项目目录执行最后一行，无需转换。安装 Studio 后可改用 `netba studio dev --reload` 进行可视化编辑。只打开可信项目。

```sh
netba build --manifest
netba check --deep
netba test --json
netba serve --check
netba package release-v1
```

`dev` 监听源码，`serve` 使用已发布的产物；`package` 创建独立的发布目录。服务端渲染使用 `netba ui serve --ssr netbaui.ssr.json`，详细参数见 `netba ui serve --help`。使用静态服务器部署时，只提供公开应用文件，保留 SSR 配置和私有构建信息在站点目录之外。

## 本地开发

在可信的 Rust、Go、JS、TS 或 NetbaUI 项目和工作区中运行 `netba dev`。配置 `projects` 后即可联合启动前后端，默认通过 `http://127.0.0.1:8080/` 访问页面、API、WebSocket 和 HMR。用 `dev.dependsOn` 声明服务依赖，`netba dev --wait` 等待就绪。支持 HTTP/TCP 健康检查和失败自动重启。用 `netba dev --check --json` 预览启动计划，`netba dev --doctor` 检查工具链。后台启动用 `netba dev -d --wait`，再用 `netba dev status`、`netba dev logs -f` 和 `netba dev stop` 查看状态、跟随日志和停止会话。用 `netba dev --env local` 选择环境，配置 `dev.services` 自动启动 MySQL、Redis 或自定义 Docker 依赖。运行 `netba dev --remote devbox:/srv/dev --remote-only api` 可将本地前端与远程 API 联调。详见[远程调试、多环境、后台会话和服务控制](docs/dev.zh-CN.md)。

## 多语言构建

在项目根目录执行 `netba build`。原生项目默认构建本机 Release，使用 `--debug` 切换到调试模式。支持 Rust、Go、JS、TS 和 NetbaUI。详见[构建配置、目标和工作区](docs/build.zh-CN.md)、[远程缓存、增量源码同步、节点池、实时进度与 CI 分片](docs/build.zh-CN.md#远程缓存与分布式构建)。

```sh
netba build --list-targets --type go
netba build --doctor
netba build --check --json
netba build --release --incremental --json
netba release --reuse-build
netba build --test
# 已准备交叉编译工具链的 Rust 或 Go 项目
netba build --target linux-amd64,linux-arm64 --jobs 2
```

## 多语言发布

在可信的 Rust、Go、JavaScript、TypeScript 或 NetbaUI 项目中执行以下命令。外部项目需安装对应工具链。详见[联合发布、交叉编译和 Node 服务打包](docs/release.zh-CN.md) · [制品分发、安装与回滚](docs/distribution.zh-CN.md)。

```sh
netba release --check
netba release
# 已配置交叉编译工具链的 Rust 或 Go 项目
netba release releases/cross --target linux-amd64,linux-arm64 --jobs 2
```

[SSH 部署](docs/distribution.zh-CN.md#自动重启健康检查和失败回滚)时加 `--service api --health-url http://127.0.0.1:8080/ready`，即可重启 Linux 服务并在检查失败时自动恢复原版本。使用 `--check --json` 预览。

多台服务器可用 `netba deploy --hosts hosts.txt --release ./release --canary 10% --batch-size 2 --check --json` 预览发布计划。详见[滚动发布、灰度和集群回滚](docs/rollout.zh-CN.md)。

使用 `--lb lb.json --canary 1 --traffic-steps 5,25,50 --canary-wait 30` 启用[HAProxy 摘流与流量灰度](docs/traffic.zh-CN.md)。

## 构建和验证

使用 Rust 1.100.0、启用了内置 `node:sqlite` 的 Node.js 22 或 24，以及 tar。首次构建需下载 Cargo.lock 中的依赖。发布集成测试还需 Git 和 npm 或 pnpm。安装 Go 1.22 及以上版本可运行 Go 可执行文件测试。单独使用 `cargo build` 生成的程序时，通过 `--ui-root` 指定匹配的运行库。

```sh
cargo fmt --all --check
cargo clippy --locked --release --workspace --all-features --all-targets -- -D warnings
cargo test --locked --release --workspace --all-features
node scripts/build.mjs --pack
node scripts/check-package.mjs
node scripts/build.mjs --headless --pack
node scripts/check-package.mjs --headless
node --test tests/*.test.mjs
```

构建脚本先验证一个临时项目，成功后替换生成的 kit/。归档与 SHA-256 文件位于 artifacts/。兼容参数 `--headless` 生成 kit-headless/。安装可视化编辑器时，将独立发布的 netba-studio-host 放在 netba 旁边，或设置绝对路径 NETBA_STUDIO_BIN。打包时设置该变量可生成组合包，用 `node scripts/check-package.mjs --studio` 可明确要求包内包含编辑器。

使用 `--pack` 时，构建脚本会先验证暂存的压缩包和 SHA-256 文件，再替换安装目录和成对产物。进程中断后，使用相同版本选项重新运行构建或校验脚本即可触发恢复。打包和校验使用 `.kit-locks/` 下的独占文件锁，请保留锁文件。回滚前会核对目录清单及文件摘要。若安装内容已变化或旧记录没有清单，请保留安装目录及 `.kit-*.pending/previous/` 中的备份，人工核对后再处理。

在 macOS 上，校验脚本会在 `.kit-locks/*.checked/` 中为每个安装目录保留一份已通过测试的可执行文件。每次仍会重新解压并完整校验，只有压缩包摘要、程序内容、权限和属主都一致，且缓存是私有目录中的单链接普通文件时，才会复用程序。运行库和测试项目每次都重新准备。新压缩包的首次校验仍受系统启动耗时影响。

产品管理支持登记本地软件、安装已验证的归档、切换版本和转发服务命令。[命令手册](docs/commands.zh-CN.md)给出了描述文件格式和限制。
