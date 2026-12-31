# Netba CLI 设计与迁移记录

## 产品边界

用户记住一个命令 `netba`，再按产品选择命令组。首版交付 `ui` 和 `studio`。在同一个项目里，开发者可以用 Studio 设计页面，用终端构建，再把相同的校验放进 CI。三种方式沿用相同的项目文件、受管文件标记和构建产物。

```text
netba
├── ui        初始化、开发、生成、构建、发布、部署
├── studio    编辑器、多项目管理、共享工程命令
└── 兼容入口   原有短命令和旧可执行文件名
```

以 `netba <产品> <动作>` 作为稳定入口。需要细分资源时用 `netba <产品> <资源> <动作>`。现有顶层短命令固定为 UI 工程快捷方式，不根据当前目录里的文件猜测目标。后续产品只增加命令组。例如同一个目录包含 UI 和 IoT 配置时，`netba build` 仍然只构建 UI。

## 首版实现

| 位置 | 责任 | 调用关系 |
| --- | --- | --- |
| [src/main.rs](../src/main.rs) | 识别程序名、分组、全局帮助、退出码和错误输出 | 直接分派到内置 Rust 模块 |
| [src/ui/mod.rs](../src/ui/mod.rs) | 选择 UI 与 Studio 入口、运行共享工程操作、管理预览信号与兼容模式 | `cli::parse`、`execute`、`Development` |
| [src/cli.rs](../src/cli.rs)、[src/openapi.rs](../src/openapi.rs) | 解析共享选项、冲突校验和 OpenAPI 参数 | 向库传递 `Command`、`OpenApi`、`Upgrade` |
| [src/studio.rs](../src/studio.rs) | 编辑器和多项目管理 | 完整包链接 `netba_tools::core`，无界面包返回明确错误 |
| [src/ui/native.rs](../src/ui/native.rs) | 编译器与发布命令参数、操作数和参数约束 | 复用共享解析器校验项目选项 |
| [src/ui/analyze.rs](../src/ui/analyze.rs)、[embed.rs](../src/ui/embed.rs) | 按页面统计实际产物、呈现构建优化报告、生成 Cargo 嵌入文件 | NetbaUI 编译器的公开项目 API |
| [src/ui/serve](../src/ui/serve) | 站点检查、静态服务、SSR、独立发布、静态部署和切换 | 校验发布清单与文件后提供服务，独立于编辑会话 |
| [examples/runtime.rs](../examples/runtime.rs)、[scripts/build.mjs](../scripts/build.mjs) | 导出 SDK 运行库、组装两种安装包、校验和打包 | 构建时读取依赖，安装包无需源码目录 |

NetbaCLI 拥有命令行宿主和编译器专用命令代码。NetbaUI 负责 HTML、CSS、JavaScript、TypeScript 编译、模板、项目配置和增量构建。Studio 的 Rust 库继续提供 OpenAPI、升级、内容生成、发布审阅、文件锁、草稿保护和恢复逻辑。CLI 与 IDE 使用相同实现，避免对项目所有权产生两套判断。只有显式进入交互模式才启动编辑器 HTTP 服务。程序不搜索 PATH 或项目目录来加载其他 Netba 可执行文件或插件。

### 三条常见路径

1. `netba studio dev --reload` 启动编辑器和应用预览。管理界面与应用预览使用不同的本机地址。改用 `netba ui dev` 只启动预览，`watch` 仅监听。Ctrl+C 通过宿主停止通道终止任务。
2. `netba ui openapi --check --json` 使用项目内的批次文件，返回原版报告。退出码 2 表示存在待处理变更。审阅后可用 `--write --expect HASH` 绑定计划，变更过期会被拒绝。升级写入必须提供已审阅的哈希值。预览操作不会自动转成写入。
3. `netba ui publish` 在项目中更新内容和构建产物。独立交付用 `release DIRECTORY`，先在目标旁的临时目录构建并验证，再安装到新目录。`deploy --check` 仅读取本地发布文件。实际部署通过 SSH 和 tar 传输静态文件，Linux 端验证后切换 `current`。应用服务器、编辑器、私有 SSR 模板和配置不参与静态部署。

## 迁移来源与兼容性

| 来源 | 迁移前的参考提交 | 迁移范围 |
| --- | --- | --- |
| [NetbaUI](https://github.com/sskycn/netbaui/tree/f163d5a7d7dd2c3be4d25e46409386072be66c0e/compiler/rust/src) | `f163d5a7d7dd2c3be4d25e46409386072be66c0e` | 从 `compiler/rust/src/main.rs` 迁移分析、命令约束和 Node 桥接入口。迁入 `embed.rs`、`negotiation.rs` 和 `serve/`，适配模块引用、帮助与错误提示。编译器作为库链接 |
| [NetbaStudio](https://github.com/sskycn/NetbaStudio/tree/768da53acc291fed66e29941d39fce9a1b3dca10) | `768da53acc291fed66e29941d39fce9a1b3dca10` | 按 `src/main.rs` 与 `docs/netbacli.md` 迁移宿主逻辑。使用公开的 `netba_tools` 库，通过 `netba_tools::check_ui` 校验运行库。测试用 teams.json 来自 docs/openapi-example |

- 两个上游仓库已删除原生启动器、各自的命令行打包脚本和 npm 命令入口。已有项目无需转换。Studio 保留编辑器源码、浏览器资源、运行库校验和工作区事务。原生程序直接链接这些库，不会向 `netbaui-rs` 或 `netbastudio` 转发命令。
- 全量安装后可以按原文件名建立硬链接。以 `netbastudio` 启动时保留原帮助、参数错误文本和默认编辑器行为。以 `netbaui-rs` 启动时允许独立初始化、在显式传入 `--ui-root` 的build 和分析命令中使用 SDK 支持的自定义组件包，并保留 Node 协议版本。NetbaUI 的显式空 `--base=` 表示使用相对链接。
- 有意变更是移除对外部 Studio 可执行文件的探测。`netbaui-rs dev` 与 `netba ui dev` 只预览。需要编辑器的脚本请改为 `netba studio dev`。不再依赖 `NETBASTUDIO_BIN`。保留 `netbaui.rs` 的生成标记，确保旧工程仍能识别文件所有权。
- 结构化结果不增加外层包装。共享操作保留原始诊断，参数错误使用 NB5002，OpenAPI 保留版本化 blocked 报告，站点错误沿用 NB8003。诊断不会污染标准输出。遇到草稿冲突或计划过期，先回到 Studio 核对并重新审阅，不自动重试写入。

### 更新与回退

依赖版本在 Cargo.toml 和 Cargo.lock 中固定。升级时同步核对 Studio 使用的 SDK 提交、运行库版本、导出表与 `runtime.json`。完整包和无界面包分别构建，执行 [README 的验证命令](../README.md#从源码构建)。运行库来自 SDK 的 `runtime_assets()`，禁止混用其他版本的 `ui/`。无需从相邻源码目录复制运行资源。

[Cargo.toml](../Cargo.toml) 记录当前依赖。参数解析、OpenAPI 命令帮助和冲突测试分别来自 NetbaStudio `a8db376` 的 `src/tools/cli.rs`、`src/designer/openapi.rs`、`tests/cli.test.mjs`。NetbaUI `4f207d0` 的 SDK 和 Node 桥接协议保留在库中，命令分派由 netbacli 负责。

按 [三仓联调说明](../README.md#三个仓库一起开发) 构建，设置 `NETBA_BIN` 为新包的可执行文件绝对路径。用 Studio 的 `scripts/compare-tools.mjs` 对照旧安装包和新入口，比较四套模板的文本、JSON、退出码、源码树和产物哈希。旧入口的兼容行为和空 PATH 下的独立运行由本仓库验证。

回退时关闭当前会话，切回原来的可执行文件及配套运行库。保留工程、`.netbaui`、浏览器数据和历史备份。切换工具版本不会撤回已经写入的项目变更，升级恢复使用 `upgrade --rollback ID` 先审阅再执行。静态站点版本回退使用独立的 `rollback HOST:/ROOT RELEASE_ID`。

## 后续接入计划

以下命令为设计示例，当前版本尚未注册。

| 建议顺序 | 命令示例 | 首次接入目标 |
| --- | --- | --- |
| 1. NetbaIoT | `netba iot config check`、`netba iot tune` | 先复用现有配置校验和资源评估能力，确认独立子命令的参数和结果约定 |
| 2. NetbaDB | `netba db status`、`netba db backup` | 明确在线服务与离线数据库的所有权，先接入只读状态，再接备份与恢复 |
| 3. NetbaIAM、NetbaServer | `netba iam config check`、`netba server status` | 复用各服务管理接口和授权规则，操作时显式指定目标环境 |
| 4. 跨项目工作区 | `netba workspace list`、`netba workspace check` | 当两个以上模块需要协同时，再定义项目清单和依赖顺序 |

每个产品在 `src/<产品>/` 实现参数解析、调用和诊断映射，再在 `main.rs` 注册分组及帮助。优先调用所属项目提供的 Rust 库或管理 SDK。大体积或平台特定模块通过 Cargo feature 选择。仅提供远端管理接口的服务，由模块处理连接、超时和原有身份验证。

接入时复用产品现有配置文件，首版不引入全局 `netba.yaml`。新增远端写操作需区分预览与执行，标明目标、影响范围和恢复办法。机器输出固定字段和退出码，敏感参数不写入日志。每个模块至少覆盖帮助、错误参数、无写入校验、失败恢复、版本不匹配和打包后独立运行。新增模块不得改变原有 UI 工程的命令含义、输出格式和运行时依赖。
