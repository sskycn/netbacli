# Artifact distribution, installation and rollback

[简体中文](distribution.zh-CN.md) · [Build and package](release.md) · [Command reference](commands.md)

`netba release` only builds. For a trusted native project named api, build once and choose where to publish. Add `--json` for structured output.

```sh
netba release releases/api --release-version 1.2.0
netba release push releases/api --registry ./store --check --json
netba release push releases/api --registry ./store
netba release pull api 1.2.0 ./download --registry ./store
netba install --release ./download --check
netba install --release ./download
netba info api
netba start api
```

## Integrity and trust

Distribution uses `release.json` and all listed ZIP or tar.gz archives, including workspace members. Push verifies sizes and SHA-256 before publication. Pull restores paths, rebuilds `checksums.sha256` and commits a new directory after verification. Install and deploy fetch or read just the selected archive. Rebuild loose releases with archiving enabled. Use `netba ui deploy` for standalone NetbaUI sites.

Save the push result's `sha256` through a trusted channel. Supply that 64-character lowercase digest with `--sha256 HEX` to pin the exact manifest on pull, install, update or deploy. Without a pin, hashes only verify consistency with the supplied manifest. Digests cannot identify the publisher. Only consume trusted software. Limits are 4 MiB per manifest, 16 GiB each for the compressed archive and expanded payload, and 200,000 files per archive. Extraction accepts ordinary files with relative paths and rejects links and traversal.

`--check` stays offline. Push checks every archive, deploy verifies the selected archive and computes its release ID, and local install, update and rollback check files and registrations. Pull and direct registry installs or updates only validate local arguments in this mode. To check a remote version in full, pull it and run `install --release DIR --check`.

## GitHub Release

```sh
netba release push releases/api --github owner/repo --draft
# After reviewing and publishing the draft
netba release pull api 1.2.0 ./from-github --github owner/repo
```

Only this adapter requires an authenticated GitHub CLI (`gh`) on PATH. The default tag is `v1.2.0`. Use the same `--tag TAG` override for writing and reading. Push uses `gh release create` with generated notes and optional `--prerelease`. A full 40-character commit ID in the manifest becomes `--target`. Push that commit to the repository first. Otherwise the tag must already exist remotely. Workspace attachments use flat filenames. Inspect drafts, tags and attachments after failures before retrying. Netba never deletes an existing release.

## Directory and HTTP registries

```sh
netba release push releases/api --registry https://packages.example.org/raw --token-env NETBA_TOKEN
netba release pull api 1.2.0 ./from-http --registry https://packages.example.org/raw --token-env NETBA_TOKEN --sha256 "$MANIFEST_SHA256"
```

Both stores use `ROOT/NAME/VERSION/` for archives, checksums and the manifest. Directories use staged, no-replace renames. HTTP servers must support GET and enforce create-only PUT with `If-None-Match: *`. The manifest goes last. An interruption can leave partial objects. Review the store and clean up that incomplete version or use a fresh version. Requests are direct, with a 300-second per-request timeout and no redirects. Use credential-free HTTPS URLs without query strings or fragments. Optionally supply a bearer token through the named environment variable. Plain HTTP is limited to loopback testing without tokens.

## Install, update and roll back a product

```sh
# api 1.2.0 is installed and 1.3.0 has been published
netba update api --release-version 1.3.0 --registry ./store
netba rollback api 1.2.0 --check
netba rollback api 1.2.0

# Select a single workspace member
netba install suite --release-version 2.0.0 --github owner/suite --only worker --bin worker
# Run a Node service through its packaged main
netba install --release ./service --node "$(node -p process.execPath)" --name service
```

- Install creates a new registration. Update requires a managed installation. Both accept `--release DIR` or a source, release name and exact version. Workspaces require `--only MEMBER`. The product defaults to the member or release name. Override with `--name` using lowercase ASCII letters, digits and hyphens, starting with a letter, up to 64 bytes. Reuse the identifier on update.
- The host platform is selected by default. Use `--target` for a compatible musl or GNU variant. Specify the relative `--bin` for multiple executables or an absolute `--node` runtime for Node services. Repeat those options on update. Deploy static web artifacts separately.
- Versions live in `$NETBA_HOME/releases/PRODUCT/VERSION/app` under the default home of `~/.netba`. Activation checks for concurrent registration changes under lock. A conflict can leave a staged version installed but inactive. Reuse requires identical content and launch configuration. Rollback checks file digests, executable paths and launch settings again. Keep mutable data and logs outside the app.
- Only `start` is registered, with the app as its working directory. Switching versions never starts or restarts a process. Uninstall removes the registration and retains files. Use `install product.json` and `update product.json` for externally installed programs.

## Linux SSH deployment and rollback

```sh
netba deploy ops@host:/srv/api --release ./cross --only api --target linux-amd64 --check
netba deploy ops@host:/srv/api --release ./cross --only api --target linux-amd64 --json
netba rollback ops@host:/srv/api "$PREVIOUS_RELEASE_ID"
```

Here cross is a workspace release. Omit `--only` for single projects and `--target` for an unambiguous selection. Choose a matching Linux target or web. Package Node services on a matching Linux worker. The sender needs ssh, tar, verified host keys and noninteractive access. The host needs POSIX sh, flock, GNU tar, findutils and coreutils. Create a dedicated, initially empty directory with a canonical absolute path per application. Keep UI stores separate. The remote host needs no Netba installation.

The sender extracts locally and repacks the verified payload. The host locks the root, verifies files and the executable list, retains versions in `.netba-releases` and atomically switches `current`. Directories and executables use 0755, other files 0644. Point your service or web server at current. For rollback, use the deployment's `previous` or a saved `release` digest (64 characters). The first deployment has no predecessor. Rollback verifies the target again. Manage restarts, health checks and migrations separately. Connection and total timeouts default to 15 and 300 seconds respectively. Override with `--connect-timeout` and `--timeout`. Check current before retrying after an SSH timeout.
