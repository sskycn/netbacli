# Netba CLI 架构

[English](design.md) · [迁移明细](migration.zh-CN.md) · [命令](commands.zh-CN.md)

Workspace 按依赖边界划分为九个包。项目配置、构建、资源优化和开发预览共用一张增量依赖图，因此保留在同一 crate 内。诊断随着编译结果传递，避免不同宿主重新解析错误文本。

| 包 | 职责 | 仓库内依赖 |
| --- | --- | --- |
| netba-cli | netba 入口、参数、信号、输出、发布站点、部署和编辑器启动 | tools、compiler、manager、build、dev、release |
| netba-build | [多语言构建](build.zh-CN.md)、工具链、目标映射、并行调度、文件收集、受管输出 | lock |
| netba-dev | [本地开发](dev.zh-CN.md)、监听策略、子进程管理和生命周期事件 | build |
| netba-release | 版本化发布、流式打包、摘要、制品校验与安装 | build |
| netba-tools | 共享命令、元数据、代码生成、OpenAPI、审阅、升级、发布、运行库校验 | compiler、lock |
| netba-compiler | HTML 组件、SWC 转换、项目配置、构建图、缓存、资源、SSR 模板、监听与预览 | 可选 encoding、lock |
| netbaui-encoding | 压缩与编码 | 无 |
| netba-manager | 描述文件校验、本地注册、构造产品调用 | lock |
| netba-lock | 跨进程共享锁、独占锁、锁文件身份检查 | 无 |

开发计划复用构建适配器和工作区校验。所选成员独立运行和监听，共享会话停止信号、编译并发限制和事件输出。运行时依赖图复用构建的拓扑排序，依赖边由 `dev.dependsOn` 独立声明。等待者通过条件变量唤醒，网关读取原子就绪标记。探针按需共享一个 Tokio 运行时，失败计数和就绪期限随进程代次重建。重试保留启动命令和上一次成功构建的程序。CLI 提供进程信号及内置 UI 宿主。可选的网关使用单线程 Tokio 和 HTTP/1.1 连接池，按启动时解析的路由流式转发请求和响应，升级后双向透传 WebSocket 数据。原生编译先准备独立可执行文件，再替换旧进程树。Unix 使用进程组，Windows 使用 Job Object。

构建和发布从同一份任务计划调用语言适配器。目标表统一驱动列表、校验、工具链检测和命令生成。`build --doctor` 和智能调度共用按成员探测的逻辑。按依赖层组织项目。层内每个项目准备一次，全部成功后，工作线程按成员轮流领取目标任务。计划序号决定暂存目录和结果顺序。构建命令将文件写入按项目、目标、模式划分的目录，发布命令从相同的文件集合直接生成归档。NetbaUI 由 CLI 回调接入，通用引擎无需链接 UI 编译器。

`graph` 使用拓扑排序检查依赖，反向遍历得到所选成员的全部上游。`engine` 负责层间同步和暂存产物传递。`cache` 按成员计算源码摘要，按目标绑定构建参数和依赖摘要。缓存写入与校验使用流式 SHA-256。全部任务成功后在项目锁内按目录提交快照，受管输出和发布目录仍分别走原有提交逻辑。

`remote` 只接收操作者设置的目的地，负责按计划分片、分配各依赖层的任务和传输缓存对象。`fleet` 在首次未命中时共享一次节点探测结果，并记录调度负载与失败次数。`worker` 在已有检出或临时源码目录重新规划单个成员，使用调度机传入的已验证直接依赖。全量传输重试复用暂存请求，增量传输按成员共享清单，每次尝试分别协商缺失摘要。`cache/wire` 将缓存和节点返回的数据解码到独立临时目录，复用本地校验逻辑。项目文件路径相对工作区，命名空间、目标和 ABI 约束参与指纹计算。

节点池按调用读取一次。调度器在互斥锁内预留槽位，满载时通过条件变量等待，负载采样随节点响应返回。源码仓库在两次 SSH 请求之间临时保护已命中的文件。两类缓存共用淘汰策略，各自持锁清理。只有启用进度时才启动心跳线程。

[制品分发、安装与回滚](distribution.zh-CN.md)由 CLI 选择目录、HTTP 或 GitHub 传输方式。netba-release 统一验证清单、归档和展开后的文件。netba-manager 在写锁内核对旧登记并提交新版本。应用与 UI 复用 SSH 传输和原子切换逻辑，分别使用独立的版本目录。部署参数由 CLI 解析，制品无法指定服务或命令。远端脚本在同一个目录锁内执行切换、可选的 systemd 重启和 HTTP 检查。失败恢复只尝试一次，复用版本校验与启动逻辑，无需额外 SSH 连接。

[滚动发布、灰度和集群回滚](rollout.zh-CN.md)调度器复用单次解包和打包结果。每个 SSH 进程独立打开暂存归档，批内并行、批间等待。节点在锁内保存本次发布标识与前一版本，后续复检或恢复时核对记录，拒绝已失效的回滚请求。

[HAProxy 摘流与流量灰度](traffic.zh-CN.md)由独立模块负责。调度器控制批次、观察窗口和逆序恢复，流量模块记录原权重、计算分组比例和核对实时状态。HAProxy 适配器通过标准库套接字调用 Runtime API。

[多语言发布](release.zh-CN.md)将项目和目标展开为有序任务。调度器按规范路径排序获取项目锁，限制工作线程数，隔离暂存目录，最后统一安装。服务打包模块遍历已安装的生产依赖，按需保留嵌套版本。Rust、Go 和 Node 模块负责工具参数与产物来源。执行阶段使用独立暂存目录，写入归档时同步计算摘要。UI 适配由 CLI 负责，沿用编译器校验流程，与其他类型共享防覆盖安装逻辑。

UI 发布依次获取工作区写锁、必要的草稿索引锁和输出目录锁。产品注册使用独立锁。单次构建可以在共享锁下校验缓存。若未命中，会先释放共享锁，再获取独占锁并重新核对配置、页面和产物清单。`build_verified` 持有输出锁直到验证结束；`build_guarded` 将预留锁保留到项目被释放，以便调用方完成源码事务。长驻项目每次调用 `build` 结束后都会释放预留的输出锁，包括构建失败时。

## 共享库

netba-compiler 保留 Rust 导入名 netbaui_compiler，默认只启用 HTML 编译。project 功能提供项目 SDK。可参考 [SDK 测试](../compiler/rust/tests/sdk.rs)和[共享工具测试](../crates/netba-tools/tests/tools.rs)。嵌入时显式设置 ProjectOptions 的 cwd 和 ui_root，用 execute 执行 Command。`ToolReport` 分离 `data`、`output`、`diagnostics` 和 `status`（`Success`、`Failure` 或 `Pending`）。`execute` 返回 `Result<ToolReport, String>`：构造错误直接交给宿主，已完成操作可在报告中返回失败或待处理状态。纯文本宿主可使用 `execute_for_output` 跳过结构化构建数据。宿主决定输出流和进程退出码。

Development 持有项目、可选预览服务和请求通道。宿主在构建循环中接收 Ready、Preview、Built、Warning、Request 事件，通过 sender() 发送 Message::Stop 结束任务。同步命令执行至当前操作完成，事务沿用原有冲突检测与回滚机制。共享库不接管终端或信号。

Studio 锁定启用 editor-api 的 netba-tools，保留浏览器界面、编辑会话、草稿和专用 HTTP 服务。CLI 验证运行库后，通过 `--netba-session-v1` 传递 EditorSession JSON。Unix 直接切换进程，Windows 使用私有管道在启动器退出时通知宿主停止。产品注册独立于应用项目配置，产品自行实现服务和业务能力。

## 资源维护

UI 源码由 NetbaUI 维护。发布配套版本时在 CLI 仓库运行 `node scripts/snapshot-ui.mjs /path/to/netbaui`，脚本从指定仓库 HEAD 导出受版本控制的输入和提交号至 compiler/runtime.json，编译后导出运行库并更新 crates/netba-tools/runtime.json 摘要。审阅两处变更，再执行跨仓测试。正常构建无需其他仓库。运行时校验版本、导出及 CSS 和 JS 摘要。

公开产物仅含 HTML、CSS、ES 模块和资源。将私有路由、工程状态与编辑记录保留在站点目录之外。静态应用可独立部署，SSR 与后端接口仍需对应的服务。
