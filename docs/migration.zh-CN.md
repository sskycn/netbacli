# Netba CLI 工具链迁移

[English](migration.md) · [命令手册](commands.zh-CN.md)

以下版本、数量和耗时是历史迁移记录，不代表当前检出版本已通过相同测试。发布时应针对实际版本重新执行检查。

## 1. 源码审核与基线

审核基线为 NetbaUI `9e668bb`、NetbaStudio `9bd9085`、NetbaCLI `9c7f876`。原 CLI 分别通过 Git 链接编译器与 Studio。Studio 又锁定同一编译器。把库的所有权倒转前必须先断开这两条依赖。保留旧安装包和源码提交，先在独立工作目录做对照。

| 原仓库和路径 | 目标位置 | 验收重点 |
| --- | --- | --- |
| UI 的 compiler/rust/src/{components,compose,html,parser} | netba-compiler | 组件映射、HTML 诊断、原有 Rust 导入名 |
| UI 的 project/{config,graph,restart,analysis,output,verify,audit} | 编译器 project 模块 | 配置、增量缓存、原子发布、外部编辑保护 |
| UI 的 project/{assets,controllers,pack,transform,chunks,ssr} 与 encoding | 编译器和独立编码库 | CSS、JS、TypeScript、压缩变体、模板计划 |
| UI 的 dev_support、dev、init、diagnostic、media、project/{distribution,bridge} | 编译器 SDK | 监听与取消、模板、错误码、Node 协议 |
| UI 的 build.rs、测试、基准、Cargo 示例 | compiler/rust、compiler/tests、compiler/examples | 嵌入资源、701 份金样、独立消费 |
| UI 的 src、package.json、示例站点 | 仍归 UI | 框架无需 CLI。构建所需文件由导出脚本生成只读快照 |
| Studio 的 tools、report、runtime、build、templates | netba-tools | Command、Development、ToolReport、Status、版本及文件摘要 |
| Studio 的 workspace、designer | 共享工程数据、代码生成与审阅事务归 tools | 保留原元数据、历史、发布锁和草稿检查 |
| Studio 的 core、editor、web、交互式批次和草稿写入 | 独立 Studio 宿主 | 进程协议、来源隔离、会话、草稿恢复和冲突审阅 |
| CLI 的 src/ui、cli、openapi | netba-cli | 参数、信号、诊断呈现、SSR、部署和兼容入口 |
| 其他产品 | netba-manager 描述文件与适配器 | 只调用已注册的独立程序 |

## 迁移步骤和回退

1. 在现有独立仓库建立 Cargo Workspace。按依赖边界划分 crate，同一构建图内部保留模块，避免跨 crate 暴露可变缓存。
2. 迁入编译器和编码库，验证静态资源、脚手架、SDK 测试和 Node 协议。
3. 迁入共享工具，保留 Studio 专用交互代码。所有进程退出、标准流和信号处理交给宿主。
4. 统一命令、配置和结构化输出。清理只操作通过所有权和摘要验证的文件。
5. Studio 链接同一公开库，通过版本化进程接口接入。对比旧版生成物、错误、退出码、预览和编辑器。
6. 对照通过后才清理两个来源仓库。CLI 先发布共享库提交，Studio 再锁定该提交。UI 仅在开发时运行 CLI。
7. 产品管理先支持本地注册和转发。下载、签名策略和各产品服务协议留给独立适配器。

用户迁移时，将 `netbaui-rs` 或 `pnpm exec netbaui` 替换为 `netba ui`，将 `netbastudio` 替换为 `netba studio`。暂时无法修改的脚本可在匹配运行库旁放置旧名称的硬链接或副本，升级安装包后重新创建。`netba studio projects DIR` 打开原多项目管理；`netba dev` 识别多种语言，固定使用 UI 预览时改用 `netba ui dev`。旧的 `NETBASTUDIO_BIN` 不再生效，`NETBA_STUDIO_BIN` 指向独立宿主的绝对路径。

回退先停止会话，切回旧工具包和同版本 ui/，必要时基于上表原提交恢复开发环境。保留源码、配置、.netbaui、浏览器存储和已发布目录。换工具不撤销业务数据修改。生成物恢复先用 upgrade --rollback 预览，按审阅哈希确认。

## 复验记录

- 从 CLI 仓库运行 `NETBA_BIN="$PWD/kit/netba" node scripts/test-ui.mjs ../netbaui`。脚本只复制所需测试输入，在临时目录执行。701 个金样精确与最简模式均无差异，117 项编译、预览、打包及嵌入测试通过。
- 将旧版 netba 复制成同目录的 netbastudio 以启用旧语法。在 Studio 仓库执行 `node scripts/compare-tools.mjs /绝对路径/netbastudio`。四套模板的源码、发布目录摘要和 43 组命令的文本、JSON、诊断与退出码一致。
- macOS ARM64 从压缩包解开后清空 PATH，验证 doctor、new、build 和 check。Linux 测试机验证静态站点安装、切换、回滚、所有权与完整性。Windows、Linux 与 macOS 的原生构建、归档和安装检查由 CI 矩阵执行。
- 旧命令名、配置、输出与回滚操作见[命令手册](commands.zh-CN.md)。本地实测条件见[基准说明](compiler-benchmark.zh-CN.md)。

另用本机已安装的 Rust 1.99.0 Linux 目标离线交叉编译 CLI 和 Studio 宿主。在 Linux x86_64 测试机的临时目录清空 PATH 后，验证了运行库、shell 模板、首次与增量构建、深度检查、测试、升级检查、独立发布目录、内容发布、清理和产品注册。独立编辑器与应用预览分别在本机地址访问成功，停止会话后移除了临时目录。正式 CI 使用 1.100.0。
