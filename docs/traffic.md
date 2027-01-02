# HAProxy draining, weighted canaries and recovery

[简体中文](traffic.zh-CN.md) · [Cluster deployments](rollout.md) · [Services and health checks](distribution.md)

`netba deploy`, `netba ui deploy` and remote `netba rollback` share the same traffic controls. Pass `--lb FILE` to drain each batch and restore its weights after activation and readiness checks. Omitting it leaves the load balancer untouched.

## Prepare one backend

This adapter manages one dynamically weighted backend on one HAProxy instance. Adapt addresses, health paths and socket permissions to your environment.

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

Use `balance roundrobin` and active health checks. Avoid static scheduling, sticky sessions, forced routing, slow start, backups and competing weight controllers. Size the remaining nodes to serve the entire load during a drain. Weight zero excludes a node from normal scheduling. Persistence can still direct requests to it. [HAProxy Runtime API weights](https://www.haproxy.com/documentation/haproxy-runtime-api/reference/set-weight/)

Map each complete destination in `hosts.txt` to a server name. Inventory order determines the canaries, regardless of JSON key order.

```text
ops@api01:/srv/api
ops@api02:/srv/api
ops@api03:/srv/api
```

Save the following mapping as `lb.json` on the deployment client. The maximum file size is 1 MiB.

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

The machine running netba opens the management connection. Use an absolute `socket` path on Unix. For a remote instance or Windows client replace that field with `"address": "127.0.0.1:19999"`. Only loopback IPs with nonzero ports are accepted. For example, on a trusted dedicated deployment machine run `ssh -NT -o ExitOnForwardFailure=yes -L 127.0.0.1:19999:/run/haproxy/admin.sock ops@lb01` first. Restrict administrative access to the deployment account, protect the forwarded endpoint from other local users and close the tunnel afterwards.

## Preview and run

```sh
# Preview targets, mappings and batches. Remove --check to deploy
netba deploy --hosts hosts.txt --release ./release --lb lb.json \
  --canary 1 --traffic-steps 5,25,50 --canary-wait 30 \
  --service api --health-url http://127.0.0.1:8080/ready --check --json

# Rolling drain and recovery without traffic steps
netba deploy --hosts hosts.txt --release ./release --lb lb.json \
  --batch-size 1 --drain-timeout 60 --service api \
  --health-url http://127.0.0.1:8080/ready --json

# Roll back to a common revision already installed on each node
netba rollback --hosts hosts.txt "$RELEASE_ID" --lb lb.json \
  --service api --health-url http://127.0.0.1:8080/ready --json
```

1. `--check` validates local inputs only. Execution locks the local configuration file and snapshots live weights. Map the entire backend one-to-one and use at least two batches. All nodes must be `UP` with matching effective and user weights between 1 and 256. Maintenance states, missing nodes and unrepresentable shares stop the run before SSH.
2. Before each batch, netba checks for remaining healthy capacity, sets the batch weights to zero and polls `show stat` about every 100 ms until every target has zero `scur` and `qcur`. Only then does SSH activation start. `--drain-timeout` sets a positive number of seconds per drain or HAProxy readiness wait, default 30. Expiry never forces connections closed. Configure a node-local `--health-url` as well.
3. `--canary` selects a count or percentage of nodes. `--traffic-steps` specifies the canary group's share of the entire backend weight and requires both `--canary` and `--lb`. Use strictly increasing comma-separated integers from 1 to 99, with optional `%` signs. Across multiple batches, activated canaries stay drained until the entire group is ready. Each step scales both groups, distributing integer remainders proportionally within each group. For example, 5% above gives weights 20, 152 and 228. Sample size and connection reuse affect observed request shares.
4. After each `--canary-wait` window, netba rechecks canary revisions, readiness, HAProxy state and weights. The delay defaults to `--batch-delay`, or zero when both are omitted. Once the last step passes, netba restores the original weights and updates the remaining nodes with ordinary rolling drains. Shares can change during these later drains. The gates do not continuously monitor latency or error rates.

## Recovery

A failure or interrupt stops further batches and waits for in-flight work. During a weighted gate, recovery first attempts to drain the canaries before restoring stable weights. It drains and undoes attempted batches in reverse order, checking readiness before rejoining. It also attempts to restore weights for targets that never started SSH. Drained nodes stay out if the predecessor cannot be confirmed, a first install had no predecessor or health has not recovered. If a drain cannot be confirmed, netba skips that batch's version change and reports the incomplete recovery.

Failures return a nonzero exit status. Save the `--json` result. Match `traffic.servers`, `originalWeights` and `finalWeights` to `nodes` in inventory order. `verifiedSteps` lists accepted gates. A null `finalWeights` means the final read failed. Inspect `traffic.recoveryErrors` and each `rollbackError`, then check live HAProxy state, `current` and application health before manually restoring any outstanding weights.

Commands take effect per server. The local file lock coordinates clients using the same file. Arrange a single writer per backend. A detected weight conflict blocks further writes. Forced exits, HAProxy reloads, loss of the management endpoint and concurrent changes may require manual reconciliation. Record the starting weights independently before deploying.
