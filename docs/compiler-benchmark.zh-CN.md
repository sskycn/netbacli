# 编译器测量

[English](compiler-benchmark.md) · [优化方案](optimization.zh-CN.md) · [架构](design.zh-CN.md)

使用 NetbaCLI 的 release 检出版本，记录 Rust 版本、CPU、操作系统和 UI 输入版本。运行 Rust 基准前先构建工具包。进程内基准分别报告全量构建、文件修改、无变更和 SSG 模型修改的 5 次测量中位数。

```sh
node scripts/build.mjs
cargo run --release --locked -p netba-compiler --features project --example benchmark
```

生产对比需要匹配的 NetbaUI 检出版本：安装其锁定的 Playwright 依赖和 Chromium，并构建 SDK 库。测试程序使用该检出版本的浏览器依赖和 UI 目录。在 Linux 或 macOS 的 NetbaCLI 仓库中运行；若使用已安装的 Chrome，设置 `NETBA_BROWSER_CHANNEL=chrome`。报告指标前会验证输出是否确定。

```sh
cargo build --release --locked -p netba-compiler --features project --lib
NETBA_BIN="$PWD/kit/netba" node compiler/benchmark-production/run.mjs ../netbaui target/release
```

只在可丢弃的检出目录中运行 `sh compiler/benchmark-production/release.sh`：它会修改 SDK 源文件时间戳以测量重新编译，并报告峰值 RSS。配对的旧版模式需要迁移前的 UI 检出版本及其原始二进制文件和 target 目录。更早的历史数据保存在 NetbaUI 的 docs/compiler-benchmark.md 中。

## 校验后的读取

在空闲主机上单独运行静态响应基准，不要与其他测试同时运行。

```sh
cargo test --release --locked --bin netba hot_static_responses -- --ignored --nocapture
cargo test --release --locked --bin netba large_gets_share_one_verified_snapshot -- --nocapture
```

第一个测试对每种读取线程数运行 5 批；每批从同一已校验文件读取 10,000 个完整的 4 KiB 响应体，并执行 10,000 次无响应体检查。测量不包括 socket 和 HTTP 解析。测试核对字节，并要求所有批次总共只计算一次源文件摘要。第二个测试覆盖并发磁盘快照和缓存压力。

CLI 对比中，每个二进制文件使用独立项目。在 `src/pages` 下生成 `0.html` 至 `999.html`，每页标题和段落包含页码。启用 manifest，关闭压缩、优化和预压缩。先用 `netba ui build --manifest` 预热每个项目；每条命令交替运行两个版本各 9 次，包含进程启动时间。验证重新编译页面数为零，对比完整输出目录树和 JSON 报告字节。

以下为 macOS arm64、Rust 1.100.0、NetbaUI 0.13.0 上的本地 release 中位数，单位毫秒。CLI 使用 Headless 工具包。结果随主机和文件系统变化。

| 工作负载 | 92788ff | 更新后 |
| --- | ---: | ---: |
| 静态批次，1 个读取线程 | 354.86 | 159.94 |
| 静态批次，4 个读取线程 | 435.83 | 74.87 |
| 无变更 CLI 构建，带 manifest | 61.32 | 20.38 |
| 无变更 CLI 构建，带 manifest 和 JSON | 60.98 | 21.21 |
| CLI serve --check | 51.43 | 22.62 |
| CLI check --deep --manifest | 79.87 | 62.59 |

进程内 SDK 基准使用另一工作负载：1,000 页全量构建分别为 103.01 和 102.54 ms，共享布局修改分别为 236.54 和 242.11 ms。替换全部输出仍需检查旧内容并保留回滚副本。

## 共享布局与工具包校验

macOS arm64、Rust 1.100.0、NetbaUI 0.13.0、Node 24.22.3 的配对 release 测量，单位毫秒。每个 SDK 数值是每个版本交替运行 5 次基准的中位数；每次调用包含 5 个样本，并将最终 manifest 和页面字节与干净构建对比。

| 工作负载 | 0495383 | 更新后 |
| --- | ---: | ---: |
| 1,000 页，共享布局修改 | 250.39 | 172.11 |
| 1,000 页，新目录构建 | 103.56 | 97.31 |
| 1,000 页，单页修改 | 4.13 | 4.37 |
| 1,000 页，无变更 | 3.33 | 3.37 |
| 200 页 SSG，共享模型修改 | 39.29 | 31.11 |
| Headless 首次校验（单次） | 610.87 | 1,979.76 |
| Headless 重复校验中位数 | 639.88 | 138.14 |
| Headless 重复校验 P95 | 3,156.79 | 145.24 |

布局修改仍会重建全部 1,000 页。基线剖析显示文件替换约占 93 ms，备份清理约占 42 ms。大批量操作现在在输出锁下最多使用 4 个线程；macOS 和 Linux 上可对独立替换使用原子文件交换。manifest 和所有权状态在页面之后提交。

工具包测试将相同的 Headless 工具包、压缩包和校验文件复制到两个干净工作区，交替运行 `node scripts/check-package.mjs --headless` 共 41 对，包含进程启动。首次单独报告；其余 40 次取最近秩 P95。macOS 上新解压程序的首次启动是波动的主要来源。重复校验在验证新解压内容和缓存字节后可复用程序；首次启动仍有较大波动。

## 迁移样本

Apple M4、macOS arm64、Rust 1.100.0、Node 24.22.3。旧 CLI 为链接编辑器的 9c7f876；当前列为独立启动器，不含可选编辑器宿主。这些是本地样本，不是性能预算。

| 指标 | 旧版 | 独立版 |
| --- | ---: | ---: |
| 可执行文件字节数 | 21,585,056 | 19,944,416 |
| 热启动 --version，含 Node 启动，21 次中位数 | 3.61 ms | 2.54 ms |
| admin 首次构建，带 manifest，单次 | 104.41 ms | 100.78 ms |
| admin 无变更构建，9 次中位数 | 11.96 ms | 11.29 ms |
| 最后一次无变更构建的重编译页数 | 0 | 0 |

独立版 version 命令的最大 RSS 为 5,488,640 字节；生产测试的 examples 构建为 28,475,392 字节。1,000 页 Rust 基准全量、单页、无变更和共享布局修改分别为 107.79、4.87、4.20 和 265.04 ms。大范围失效可能比全量构建更慢。依赖已缓存时编译器库 release 构建耗时 9.73 秒；未测量冷工具链构建。

## 常驻构建分阶段测量

在仓库根目录准备匹配的 kit 后执行以下命令。

```sh
cargo run --locked --release -p netba-compiler --features benchmark --example benchmark -- 30 > target/phases.jsonl
```

可选的 benchmark 功能只在调用线程采集。数字参数指定预热一轮后的采样轮数。每轮轮换 1000 页的六种场景，每次都重新打开项目并使用独立输出目录。fresh 直接构建布局 B。full 和 layout 先发布 A，再分别全量或增量构建 B。resave 用相同内容覆盖 B，page 修改 B 下的一页，unchanged 提交空变更集。计时覆盖 Project::build，包括获取锁和保留依赖图。准备输入、对照干净构建逐字节核对清单与完整输出目录均在计时区间外。

每行 JSON 的 ns 字段记录各阶段墙钟时间，单位为纳秒。writes 和 bytes 统计计划写入的文件数和字节数，包括所有权记录，不计删除。lock 为获取锁，entries 为入口枚举和排序，pages 包含资源汇总。发布阶段包含 plan（含旧内容校验）、stage（暂存）、replace（含换出文件校验）、metadata（提交所有权记录和最终检查）、cleanup（清理）和 publicationTail（含刷新文件快照）。跳过的阶段不输出。工作线程的耗时计入调用阶段。按场景对 total 计算中位数和最近秩 P95，避免相加各阶段的百分位数。
