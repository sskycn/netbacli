# HAProxy 摘流、流量灰度和自动回滚

[English](traffic.md) · [集群部署](rollout.zh-CN.md) · [服务重启与健康检查](distribution.zh-CN.md)

`netba deploy`、`netba ui deploy` 和远程 `netba rollback` 共用流量控制。加 `--lb FILE` 可让每批节点先排空请求，完成切换和健康检查后再恢复原权重。省略该参数时不会访问负载均衡器。

## 准备一个后端

当前支持一个 HAProxy 实例中的一个动态加权后端。以下为配置片段，请将地址、健康路径和套接字权限替换为实际值。

```haproxy
global
    stats socket /run/haproxy/admin.sock mode 600 level admin

backend api
    balance roundrobin
    option httpchk GET /ready
    server s1 10.0.0.11:8080 check weight 10
    server s2 10.0.0.12:8080 check weight 20
    server s3 10.0.0.13:8080 check weight 30
```

使用 `balance roundrobin` 和主动健康检查。请避开静态调度、会话粘滞、强制指定服务器、慢启动、备用节点及其他自动调权程序。确保剩余容量足以承担摘流期间的全部负载。权重为 0 只阻止普通调度产生的新请求，持久化规则可能绕过权重。[HAProxy Runtime API 权重说明](https://www.haproxy.com/documentation/haproxy-runtime-api/reference/set-weight/)

将 `hosts.txt` 的每行完整目标映射到 HAProxy 的 server 名。灰度顺序取自清单，JSON 的键顺序无关。

```text
ops@api01:/srv/api
ops@api02:/srv/api
ops@api03:/srv/api
```

`lb.json` 为最大 1 MiB 的本地文件。

```json
{
  "socket": "/run/haproxy/admin.sock",
  "backend": "api",
  "servers": {
    "ops@api01:/srv/api": "s1",
    "ops@api02:/srv/api": "s2",
    "ops@api03:/srv/api": "s3"
  }
}
```

管理连接从运行 netba 的机器发起。Unix 系统可用绝对路径 `socket`。跨机器或 Windows 可将该字段替换为 `"address": "127.0.0.1:19999"`，只接受回环 IP 和非零端口。例如在可信的专用发布机上先运行 `ssh -NT -o ExitOnForwardFailure=yes -L 127.0.0.1:19999:/run/haproxy/admin.sock ops@lb01`。管理接口有写权限，只授权给发布账号，限制本机其他用户访问，发布后关闭隧道。

## 预览与执行

```sh
# 预览清单、映射和分批计划。移除 --check 后执行
netba deploy --hosts hosts.txt --release ./release --lb lb.json \
  --canary 1 --traffic-steps 5,25,50 --canary-wait 30 \
  --service api --health-url http://127.0.0.1:8080/ready --check --json

# 仅做滚动摘流和恢复
netba deploy --hosts hosts.txt --release ./release --lb lb.json \
  --batch-size 1 --drain-timeout 60 --service api \
  --health-url http://127.0.0.1:8080/ready --json

# 分批切回各机已有的同一版本
netba rollback --hosts hosts.txt "$RELEASE_ID" --lb lb.json \
  --service api --health-url http://127.0.0.1:8080/ready --json
```

1. `--check` 只做本地校验。执行时，客户端锁定本地配置文件并读取实时权重。清单必须覆盖全部后端节点，一一对应且至少两批。需要所有节点均为 `UP`，有效权重与用户权重一致且为 1 至 256。遇到维护状态、缺失节点或无法表示的灰度权重，在首次 SSH 前退出。
2. 每批先确认还有健康节点接流，再把本批权重降到 0，约每 100 毫秒读取一次 `show stat`，等每台的 `scur` 和 `qcur` 均为 0，再执行 SSH 切换。`--drain-timeout` 为每次排空或等待 HAProxy 就绪的秒数，正整数，默认 30。超时不会强制断开连接。建议同时配置服务本机的 `--health-url`。
3. `--canary` 选择灰度节点数量或占比。`--traffic-steps` 设置灰度组在整个后端中的目标权重占比，需要同时指定 `--canary` 和 `--lb`。接受逗号分隔、严格递增的 1 至 99 整数，可带 `%`。灰度组跨批时，先保持已切换节点摘流，全部就绪后再一起放量。每档同时按比例调整两组，组内按原比例分配整数余数。例如上面的 5% 对应 20、152、228。实际请求比例会受采样量和连接复用影响。
4. 每档等待 `--canary-wait` 秒后复检灰度节点、HAProxy 状态和权重。默认沿用 `--batch-delay`，两者都省略时立即复检。确认最后一档成功后恢复全部原始权重，再按普通滚动策略更新余下节点。后续摘流时灰度组的流量占比会变化。没有持续监测错误率或延迟。

## 失败时如何处理

任一环节失败或收到中断时停止后续批次，等待在途操作结束。加权灰度失败时先尝试摘除灰度组，再恢复稳定组权重。按批次逆序排空、恢复各机原版本并检查就绪。未执行 SSH 的节点也会尝试恢复权重。无法确认旧版本、首次安装没有前一版本或健康未恢复时，已摘流的节点不重新接流。若无法确认排空，跳过该批的版本切换并报告未确认结果。

命令失败时退出码非零。保存 `--json` 结果，按 `nodes` 顺序对照 `traffic.servers`、`originalWeights` 和 `finalWeights`。`verifiedSteps` 是通过复检的档位。`finalWeights` 为 null 表示最后读取失败。检查 `traffic.recoveryErrors` 和各节点 `rollbackError`，核对 HAProxy 实时状态、`current` 和应用就绪后再人工恢复未确认的权重。

管理命令按节点生效，配置文件锁仅协调使用同一文件的本地发布进程。保证同一后端只有一个写入方。检测到权重偏离预期时会停止覆盖。进程被强杀、HAProxy 重载、管理连接丢失或并发修改时可能需要人工恢复。建议事先保存后端原始权重。
