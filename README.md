# Netba CLI

一个 `netba` 命令管理 NetbaUI 项目、启动 Netba Studio。完整包包含一个原生可执行文件、配套的 `ui/` 运行库和 `manifest.json`。日常使用无需另装 `netbaui-rs`、`netbastudio`、Rust 或 Node.js。

[架构、迁移记录和后续项目接入](docs/design.zh-CN.md) · [命令测试](tests/cli.rs) · [本地服务测试](tests/sessions.test.mjs)

## 快速开始

校验压缩包旁的 `.sha256`，解压到独立目录，将该目录加入 PATH，保持 `netba` 与 `ui/` 同级。Windows 文件名为 `netba.exe`。在源码仓库完成构建后，也可用 `export PATH="$PWD/kit:$PATH"` 试用。

```sh
netba ui init demo --template shell
cd demo
netba studio dev --reload
```

打开终端中 **Netba Studio** 对应的本机地址编辑页面。另一个地址是应用预览。按 Ctrl+C 退出。已有项目可直接进入项目目录执行最后一行，无需转换。只预览应用时运行 `netba ui dev --reload`。只打开可信项目。

```sh
netba ui build --manifest
netba ui check --deep
netba ui test --json
netba ui serve --check
netba ui serve
```

`dev` 监听源码，`serve` 使用已发布的产物。服务端渲染使用 `netba ui serve --ssr netbaui.ssr.json`，详细参数见 `netba ui serve --help`。使用静态服务器部署时，只提供公开应用文件，保留 SSR 配置和私有构建信息在站点目录之外。

## 命令

| 任务 | 命令 | 要点 |
| --- | --- | --- |
| 创建项目 | `netba ui init [目录] --template shell` | 模板有 minimal、shell、admin、workshop，默认 minimal |
| 监听、预览 | `netba ui watch`、`netba ui dev --reload` | watch 只构建，dev 增加应用预览 |
| 可视化开发 | `netba studio dev --reload` | 完整包同时启动编辑器和预览，`--no-studio` 仅预览 |
| 多项目管理 | `netba studio projects 目录` | 指定已存在的工作目录 |
| 编译单页 | `netba ui compile src/pages/index.html -o single/index.html` | 输入和输出相对项目配置文件 |
| 分析 | `netba ui analyze --json`、`netba ui build --analyze --json` | 前者只分析，后者输出构建结果和优化决策 |
| 校验 | `netba ui check`、`netba ui check --deep`、`netba ui test` | 深度校验需要已有构建产物 |
| 同步接口页面 | `netba ui openapi --help` | 支持 OpenAPI、Swagger 和批次清单 |
| 更新内容 | `netba ui content [--write]` | 适用于 Studio 生成的内容站点，默认预览 |
| 升级或恢复生成代码 | `netba ui upgrade [--rollback ID]` | 写入需要 `--write --expect HASH` |
| 构建并校验应用 | `netba ui publish --json` | 可写入受管内容并深度校验 |
| 创建独立发布目录 | `netba ui release releases/v1` | 父目录需存在，目标目录必须是新的 |
| 验证或启动站点 | `netba ui serve`、`netba ui preview` | 两者等价，`--check` 只校验 |
| 计划静态部署 | `netba ui deploy user@host:/srv/site --check --json` | 只计算清单，无 SSH 连接。去掉 `--check` 才会执行远端切换 |
| 切回静态版本 | `netba ui rollback user@host:/srv/site RELEASE_ID` | 重新验证指定版本并切换远端 current 链接 |
| 框架维护、Rust 嵌入 | `netba ui dist --manifest`、`netba ui embed` | 分别在 NetbaUI 源码根目录、设置了 OUT_DIR 的 Cargo 构建脚本中运行 |

静态部署使用本机 SSH 和 tar，远端为 Linux 专用目录，首次安装时应为空。使用非交互式 SSH 登录，提前核实主机密钥。该操作仅发布清单中的公开静态文件。应用 API、SSR 服务和编辑器不随之部署。

### 审阅和自动化

在 shell 项目中，使用自己的 `api.yaml` 或项目内的 `netbaui.openapi.json`。预览后检查返回的 `planHash` 及文件列表，再按同一组参数写入。若计划已变化，重新预览。

```sh
netba ui openapi api.yaml --menu --json
netba ui openapi api.yaml --menu --write --expect REVIEWED_HASH
netba ui openapi api.yaml --menu --check --json
netba ui upgrade --check --json
```

支持 `--json` 的命令在 stdout 输出单个 JSON 文档。退出码 0 表示成功，1 表示失败，2 表示 OpenAPI 或升级检查发现待处理变更。工具不自动确认写入或清理草稿。配置文件默认为 `netbaui.config.json`。可用 `--config FILE` 指定其他项目配置，`--ui-root DIR` 指定匹配的运行库。

### 从旧脚本迁移

- NetbaUI 和 Studio 已移除独立命令。把 `pnpm exec netbaui`、`netbaui` 或 `netbaui-rs` 换成 `netba ui`，把 `netbastudio` 换成 `netba studio`。原 `netbaui-rs studio DIRECTORY` 可换成 `netba studio projects DIRECTORY`。
- `netba build`、`netba check`、`netba openapi` 等短命令也可用。短命令 `netba dev` 始终只预览。需要编辑器时显式用 `netba studio dev`。
- 若旧脚本必须使用原文件名，在独立安装目录内为 `netba` 创建名为 `netbaui-rs` 或 `netbastudio` 的硬链接或副本。名称决定兼容模式。替换安装包后需重新创建链接。旧版使用的 `NETBASTUDIO_BIN` 不再触发外部程序。NetbaUI 的 Node 接口和 Studio 集成测试改用 `NETBA_BIN` 或 PATH 查找 `netba`。直接使用 `@netba/ui` 的 CSS、ESM 不需要 CLI。
- `netba --version` 显示 CLI 版本，`netba ui --version` 显示 NetbaUI SDK 版本。无界面包保留构建、预览、接口生成、内容更新和发布，不能启动编辑器或项目管理器。

## 从源码构建

使用 Rust 1.100.0、Node.js 22 或 24 和 tar。首次构建需要读取 Cargo.toml 锁定的两个 Git 提交及 Cargo.lock 中的依赖。构建脚本只使用 Node 内置模块。源码构建只需当前仓库和依赖缓存。

```sh
node scripts/build.mjs --pack
./kit/netba --help
node scripts/build.mjs --headless --pack
./kit-headless/netba --help
```

构建脚本先编译程序，再由 SDK 导出相同版本的运行库，并在空 PATH 下验证临时项目。开发目录为 `kit/` 和 `kit-headless/`，重新构建时会替换对应的生成目录。加 `--pack` 后归档和 SHA-256 校验文件位于 `artifacts/`。单独执行 `cargo build` 只生成可执行文件，调试时可传 `--ui-root` 指向已生成的 `kit/ui`。

```sh
cargo fmt --all --check
cargo clippy --locked --release --all-targets -- -D warnings
cargo clippy --locked --release --all-targets --no-default-features -- -D warnings
cargo test --release --locked
cargo test --release --locked --no-default-features
node --test tests/options.test.mjs tests/sessions.test.mjs
NETBA_KIT=kit-headless node --test tests/options.test.mjs tests/sessions.test.mjs
# Linux
sh tests/activation.sh
```

## 三个仓库一起开发

在 netbacli 根目录执行以下命令。可单独指定一个源码目录，另一个库沿用锁定版本。构建器在临时目录中覆盖 Cargo 依赖，保留仓库的锁文件。设置了源码路径时禁止 `--pack`，正式打包前先同步三个仓库的 Git 依赖版本。

```sh
NETBAUI_SOURCE="$PWD/../netbaui" NETBASTUDIO_SOURCE="$PWD/../netbastudio" node scripts/build.mjs
export PATH="$PWD/kit:$PATH"
export NETBA_BIN="$PWD/kit/netba"
(cd ../netbaui && pnpm build && pnpm test:compiler && pnpm test:compiler:project)
(cd ../netbastudio && pnpm build && pnpm test)
```

两个库的 CI 会把当前提交链接到 Netba CLI，验证 API、生成物和交互行为。若仓库为私有，配置具有所需仓库只读权限的 `NETBA_READ_TOKEN`。CLI 的 CI 构建完整包和无界面包，运行空 PATH 测试和 Linux 发布切换测试。
