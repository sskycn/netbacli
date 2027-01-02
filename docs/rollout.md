# Cluster deployments, rolling updates and canaries

[简体中文](rollout.zh-CN.md) · [Artifacts, restarts and readiness](distribution.md) · [Command reference](commands.md)

Deploy one verified archive or NetbaUI static site across Linux nodes. Each node needs the same SSH, directory, permission and service setup as a single deployment. Verify host keys and configure noninteractive access. Create a dedicated, initially empty directory on each node.

## Select nodes

List destinations in order for a small fleet. This example switches one host at a time and waits for success before advancing.

```sh
netba deploy ops@api01:/srv/api ops@api02:/srv/api \
  --release ./release --service api --health-url http://127.0.0.1:8080/ready
```

Alternatively, replace all positional destinations with `--hosts hosts.txt`. Supply up to 1 MiB of UTF-8 text with one destination per line. Blank lines and lines beginning with # are ignored. Each host and path pair must be unique, ignoring hostname case. Avoid multiple SSH aliases for the same deployment directory.

```text
# Verify these first two nodes before promotion
ops@api01:/srv/api
ops@api02:/srv/api
ops@api03:/srv/api
ops@api04:/srv/api
ops@api05:/srv/api
ops@api06:/srv/api
```

## Plan and deploy

```sh
# Verify locally and inspect batch assignments without SSH
netba deploy --hosts hosts.txt --release ./release \
  --canary 2 --canary-wait 30 --batch-size 2 --batch-delay 5 \
  --service api --health-url http://127.0.0.1:8080/ready --check --json

# Deploy two canaries, observe, then advance two at a time
netba deploy --hosts hosts.txt --release ./release \
  --canary 2 --canary-wait 30 --batch-size 2 --batch-delay 5 \
  --service api --health-url http://127.0.0.1:8080/ready --json

# Roll out a NetbaUI static site
netba ui deploy --hosts web-hosts.txt --batch-size 2 --batch-delay 5

# Switch the fleet to a common, previously deployed revision
netba rollback --hosts hosts.txt "$RELEASE_ID" --batch-size 2 \
  --service api --health-url http://127.0.0.1:8080/ready --json
```

| Flag | Meaning |
| --- | --- |
| `--batch-size N` | Maximum concurrent SSH operations per batch, 1–32, default 1. Applies to canaries, rechecks and recovery. |
| `--batch-delay S` | Nonnegative whole seconds between batches, default 0. Recovery skips delays. |
| `--canary N` or `--canary P%` | Select the first N hosts or the ceiling of an integer percentage. For example, 25% of six selects two. Leave at least one host for promotion. |
| `--canary-wait S` | Wait S seconds after the last canary batch before rechecking. Defaults to the batch delay and replaces it at this boundary. Requires `--canary`. |
| `--timeout S` | Single-host commands retain the total deadline. Cluster preparation and each SSH operation have separate budgets, default 300 seconds each. Allow for local recovery on the host. |

In the example, hosts 01 and 02 switch concurrently. After 30 seconds Netba reconnects to verify ownership, current links, files and configured readiness checks without restarting again. Success admits 03 and 04, followed five seconds later by 05 and 06. The gate checks readiness at the end of the observation window. It does not continuously sample metrics. Percentages here count hosts. See [HAProxy draining and weighted canaries](traffic.md) to manage traffic shares and drain connections before activation.

All nodes share the selected `--only` member, `--target` platform, unit and loopback endpoint. Group heterogeneous hosts by platform and service configuration. Without `--service` or `--health-url`, file and activation checks provide no application readiness signal. Use a local readiness endpoint for production services.

## Failure handling

- Any failure stops later batches. In-flight operations finish first, then recovery runs in reverse batch order. Each host keeps its own predecessor, including successful peers of a failed node. An individual recovery failure does not block other hosts.
- First deployments remove the new link and attempt to stop the specified service on recovery. Nodes already on the requested version retain it. Manual cluster rollback requires the selected ID on every node. A failed rollback attempts to restore each node's pre-command state.
- Each managed store retains one `rollout` record. If an SSH acknowledgement is lost, Netba tries to reconnect. Recovery checks ownership and the current version before changing a link. It confirms any completed host-local recovery without repeating it. Leave managed records and revisions intact.
- On Ctrl+C or a termination request, the coordinator stops admitting batches, waits for in-flight work and attempts recovery. A hard kill, power loss, persistent network failure or superseding deployment can leave outcomes uncertain. Multi-host changes are not atomic. Avoid overlapping rollouts on the same fleet.

Save the `--json` report. Top-level `activated` reports success for the whole operation. The ordered `nodes` array includes `target`, `batch`, `canary`, `previous` and `status`. An empty previous ID means no prior release. Null means unknown. Failed commands always exit nonzero. Check the subsequent `rollback` field even for nodes whose forward `status` was `activated`.

| `rollback` | Result |
| --- | --- |
| `restored` | Previous version restored or first activation undone. |
| `unchanged` | Already on the requested version. |
| `notRequired` | Remote confirmed rejection before switching. |
| `unconfirmed` | Inspect `rollbackError`, the current link, unit and readiness on that host before further action. |

A `skipped` status means the node was never scheduled. Logs, databases and application data are outside rollback.
