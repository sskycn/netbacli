#!/bin/sh
# Opt-in loopback integration. Never read or modify the user's SSH config.
set -eu
dir=$(mktemp -d "$PWD/target/dev-ssh.XXXXXXXX")
pid=
cleanup() {
  if [ -n "$pid" ]; then
    kill "$pid" 2>/dev/null || true
    wait "$pid" || true
  fi
  rm -rf -- "$dir"
}
trap cleanup EXIT
port=$(node -e 'const s=require("node:net").createServer().listen(0,"127.0.0.1",()=>{console.log(s.address().port);s.close()})')
ssh-keygen -q -t ed25519 -N '' -f "$dir/host"
ssh-keygen -q -t ed25519 -N '' -f "$dir/client"
printf '[127.0.0.1]:%s %s\n' "$port" "$(cat "$dir/host.pub")" > "$dir/known"
cat > "$dir/server.conf" <<CONF
ListenAddress 127.0.0.1
Port $port
HostKey "$dir/host"
PidFile "$dir/pid"
AuthorizedKeysFile "$dir/client.pub"
AllowUsers $(id -un)
AuthenticationMethods publickey
PasswordAuthentication no
KbdInteractiveAuthentication no
AllowAgentForwarding no
PermitTTY no
SetEnv PATH=$(dirname "$(command -v node)"):/usr/bin:/bin
CONF
cat > "$dir/config" <<CONF
Host devtest
    HostName 127.0.0.1
    Port $port
    UserKnownHostsFile "$dir/known"
    GlobalKnownHostsFile /dev/null
    IdentityFile "$dir/client"
    IdentitiesOnly yes
    IdentityAgent none
CONF
cat > "$dir/ssh" <<'SCRIPT'
#!/bin/sh
exec /usr/bin/ssh -F "$NETBA_TEST_SSH/config" "$@"
SCRIPT
chmod 700 "$dir/ssh"
/usr/sbin/sshd -D -e -f "$dir/server.conf" &
pid=$!
export NETBA_TEST_SSH="$dir" PATH="$dir:$PATH"
sleep 1
ssh -oBatchMode=yes -oStrictHostKeyChecking=yes devtest 'node --version'
node --test --test-name-pattern='remote dev' tests/dev.test.mjs
