# 集群部署、滚动发布和灰度发布

[English](rollout.md) · [制品、服务重启和健康检查](distribution.zh-CN.md) · [命令手册](commands.zh-CN.md)

一次命令可将同一个已校验的归档或 NetbaUI 静态站点部署到多个 Linux 节点。每个节点沿用单机部署的 SSH、目录、权限和服务要求。先在各机准备专用目录，核实 SSH 主机密钥并配置非交互登录。首次部署时目录应为空。

## 指定节点

少量节点可按顺序直接列出。这个示例每次仅切换一台机器，成功后才继续。

```sh
netba deploy ops@api01:/srv/api ops@api02:/srv/api \
  --release ./release --service api --health-url http://127.0.0.1:8080/ready
```

也可用 `--hosts hosts.txt` 替代全部位置参数。文件为 UTF-8 纯文本，最大 1 MiB。每行一个目的地，空行和以 # 开头的行会忽略。主机名不区分大小写，同一主机和目录只能出现一次。请避免用不同 SSH 别名指向同一部署目录。

```text
# 前两个节点优先验证
ops@api01:/srv/api
ops@api02:/srv/api
ops@api03:/srv/api
ops@api04:/srv/api
ops@api05:/srv/api
ops@api06:/srv/api
```

## 预览和执行

```sh
# 本地校验并查看每台机器的批次，不连接远端
netba deploy --hosts hosts.txt --release ./release \
  --canary 2 --canary-wait 30 --batch-size 2 --batch-delay 5 \
  --service api --health-url http://127.0.0.1:8080/ready --check --json

# 灰度两台，观察后每批再发两台
netba deploy --hosts hosts.txt --release ./release \
  --canary 2 --canary-wait 30 --batch-size 2 --batch-delay 5 \
  --service api --health-url http://127.0.0.1:8080/ready --json

# NetbaUI 静态站点滚动发布
netba ui deploy --hosts web-hosts.txt --batch-size 2 --batch-delay 5

# 将所有节点分批切到同一已存在的版本
netba rollback --hosts hosts.txt "$RELEASE_ID" --batch-size 2 \
  --service api --health-url http://127.0.0.1:8080/ready --json
```

| 参数 | 语义 |
| --- | --- |
| `--batch-size N` | 每批最多 N 个并发 SSH 操作，范围 1–32，默认 1。灰度、复检和恢复共用此上限 |
| `--batch-delay S` | 批次之间等待的非负整数秒，默认 0。恢复时跳过等待 |
| `--canary N` 或 `--canary P%` | 取清单前 N 个节点，或按整数百分比向上取整。例如 6 台的 25% 是 2 台。至少保留一台用于后续发布 |
| `--canary-wait S` | 最后一批灰度成功后，等待 S 秒再复检。默认使用批次间隔，显式指定时替代该间隔。需要 `--canary` |
| `--timeout S` | 单机沿用原总时限。集群分别限制本地准备和每次 SSH 操作，默认 300 秒。应为节点内失败恢复留足时间 |

示例中，01 和 02 先并行部署。等待 30 秒后重新连接，检查发布标识、当前链接、文件完整性及已配置的健康条件，不重复重启。通过后部署 03 和 04，等待 5 秒再部署 05 和 06。复检是观察窗口结束时的一次检查，不持续采集业务指标。这里的百分比决定节点数量。要控制流量比例并在切换前排空连接，参见[HAProxy 摘流与流量灰度](traffic.zh-CN.md)。

所有节点共享所选的 `--only` 成员、`--target` 平台、服务和本机探测地址。按平台和服务配置拆分异构集群。未指定 `--service` 或 `--health-url` 时只校验文件与切换结果，无法判断应用是否就绪。建议对生产服务指定本机就绪端点。

## 失败处理

- 同批任一操作失败，等待该批已启动的操作结束，跳过后续批次，反向逐批恢复。节点各自保存前一版本，允许不同起始版本。已成功切换的同批节点和早先批次都参与恢复。单台恢复失败不会阻止其他节点恢复。
- 首次部署失败会撤销新链接并尝试停止本次指定的服务。原本已是目标版本的节点不回退。手动集群回滚的目标 ID 必须在每个节点存在，失败时恢复到各自执行回滚前的状态。
- 每个部署根目录的受管版本库下只保留一条 `rollout` 记录。SSH 丢失回执时会尝试重连并核对该记录。仅当发布标识和当前版本仍匹配才会回滚。若已由节点自行恢复，只核对结果。不要编辑受管记录或版本目录。
- 收到 Ctrl+C 或终止请求后，调度器停止安排新批次，等待在途任务结束并尝试恢复。强制终止客户端、断电、持续断网或另一次部署接管可能导致无法确认结果。不存在跨主机的原子切换保证。避免对同一组节点同时发起多次发布。

用 `--json` 保存报告。顶层 `activated` 表示整次操作成功，`nodes` 按输入顺序列出 `target`、`batch`、`canary`、`previous` 和 `status`。空字符串表示此前没有版本，null 表示未获取。失败时原命令始终非零退出。即使节点的 `status` 为 `activated`，仍需查看该节点后续的 `rollback` 字段。

| `rollback` | 处理结果 |
| --- | --- |
| `restored` | 已恢复旧版本或撤销首次切换 |
| `unchanged` | 原本已是目标版本 |
| `notRequired` | 节点确认在切换前已拒绝操作 |
| `unconfirmed` | 读取 `rollbackError`，检查该机的 current、服务和就绪端点后再处理 |

`status: skipped` 表示该节点尚未执行。应用日志、数据库和业务数据不参与回滚。
