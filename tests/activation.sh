#!/bin/sh
# Linux only. Exercise the remote release operation in a disposable store.
set -eu
script="$(pwd)/src/deploy.sh"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
site=$(pwd -P)/site
mkdir site
umask 077
mkdir -p public/assets
printf compressed > public/assets/style.css.br
chmod 700 public/assets/style.css.br

build_release() {
    printf '%s' "$1" > public/index.html
    sha256sum public/index.html public/assets/style.css.br > sums
    tar -cf "$1.tar" sums public
    sha256sum sums | cut -d ' ' -f 1
}

check_permissions() {
    for path in site/current/. site/current/assets; do
        test "$(stat -c %a "$path")" = 755
    done
    for path in site/current/index.html site/current/assets/style.css.br; do
        test "$(stat -c %a "$path")" = 644
    done
}

first=$(build_release first)
second=$(build_release second)
printf keep > site/owner
if sh "$script" "$site" "$first" install < first.tar 2>error; then exit 1; fi
grep -q 'empty directory' error
test "$(cat site/owner)" = keep
mv site/owner .
sh "$script" "$site" "$first" install < first.tar
check_permissions
chmod 700 site/current/assets
chmod 600 site/current/index.html
previous=$(sh "$script" "$site" "$second" install < second.tar)
test "$previous" = "$first"
test "$(cat site/current/index.html)" = second
previous=$(sh "$script" "$site" "$first" rollback)
test "$previous" = "$second"
test "$(cat site/current/index.html)" = first
check_permissions
ln "site/.netbaui-releases/$second/public/index.html" other
chmod 600 other
if sh "$script" "$site" "$second" rollback 2>error; then exit 1; fi
grep -q 'hard link' error
test "$(stat -c %a other)" = 600
rm other
printf changed > "site/.netbaui-releases/$second/public/index.html"
if sh "$script" "$site" "$second" rollback 2>error; then exit 1; fi
grep -q 'Release contents differ' error
test "$(cat site/current/index.html)" = first
printf '%s\n' 'Linux install, switch, rollback, ownership and integrity checks passed'

# Generic application releases carry metadata and an executable inventory.
root=$(pwd -P)/service
mkdir service app
application() {
    printf '%s' "$1" > app/worker
    printf '%s' "$1" > identity
    printf '%s\n' worker > execs
    printf '%s' config > "app/config file"
    sha256sum app/worker "app/config file" execs identity > sums
    tar -cf "$1.tar" sums app execs identity
    sha256sum sums | cut -d ' ' -f 1
}
first=$(application v1)
second=$(application v2)
sh "$script" "$root" "$first" application < v1.tar
test "$(stat -c %a service/current/worker)" = 755
test "$(stat -c %a "service/current/config file")" = 644
test "$(sh "$script" "$root" "$second" application < v2.tar)" = "$first"
test "$(cat service/current/worker)" = v2
test "$(sh "$script" "$root" "$first" rollback)" = "$second"
test "$(cat service/current/worker)" = v1
printf changed > "service/.netba-releases/$second/execs"
if sh "$script" "$root" "$second" rollback 2>error; then exit 1; fi
grep -q 'Release contents differ' error
test "$(cat service/current/worker)" = v1
printf '%s\n' 'Linux application deploy, permissions and rollback checks passed'

# Service manager double. Record the revision visible to every operation and
# simulate missing units, start failures, inactive units and slow restarts.
export STATE="$work"
mkdir bin
cat > bin/systemctl <<'MOCK'
#!/bin/sh
set -eu
[ "$1" = --user ] && [ "$2" = --no-ask-password ] || exit 2
for last in "$@"; do :; done
[ "$last" = worker.service ] || exit 2
version=$(cat current/worker 2>/dev/null || echo none)
echo "$3 $version" >> "$STATE/ops"
case "$3:${FAULT:-}:$version" in
  show:missing:*) echo not-found ;;
  show:*) echo loaded ;;
  restart:broken:v3|restart:all:*) exit 1 ;;
  restart:slow:v3) exec sleep 15 ;;
  is-active:inactive:v3) exit 1 ;;
  restart:*|is-active:*|stop:*) ;;
  *) exit 2 ;;
esac
MOCK
chmod +x bin/systemctl
export PATH="$work/bin:$PATH"
third=$(application v3)
managed() {
    sh "$script" "$root" "$third" "$1" worker.service user 1 - 2 1
}
reject() {
    : > ops
    if FAULT="$1" managed "$2" >out 2>error; then exit 1; fi
    test ! -s out
    test "$(cat service/current/worker)" = v1
}
reject missing application < v3.tar
grep -q 'Service not loaded' error
test "$(cat ops)" = "show v1"
reject broken application < v3.tar
test "$(cat ops)" = "show v1
restart v3
restart v1
is-active v1"
grep -q "Automatic rollback succeeded: $first" error
reject inactive rollback
grep -q 'Service is not active' error
grep -q "Automatic rollback succeeded: $first" error
reject slow rollback
grep -q "Automatic rollback succeeded: $first" error
reject all rollback
grep -q 'Automatic rollback failed' error
test "$(grep -c '^restart' ops)" = 2
test "$(managed rollback)" = "$first"
test "$(cat service/current/worker)" = v3
# A failed first activation has no working predecessor to restore.
root=$(pwd -P)/initial
mkdir initial
if FAULT=broken managed application < v3.tar 2>error; then exit 1; fi
test ! -L initial/current
grep -q 'No previous release' error
test "$(tail -1 ops)" = "stop none"
printf '%s\n' 'Service restart, timeout, status, first deployment and recovery checks passed'

# Never reactivate a damaged predecessor, even when the candidate fails.
root=$(pwd -P)/service
if FAULT=broken managed rollback 2>error; then exit 1; fi
grep -q 'No distinct previous release' error
test "$(cat service/current/worker)" = v3
printf damaged > service/current/worker
if FAULT=all sh "$script" "$root" "$first" rollback worker.service user 1 - 2 1 2>error; then exit 1; fi
grep -q 'Release contents differ' error
grep -q 'Automatic rollback failed' error
test "$(cat service/current/worker)" = v1

# Each SSH process reacquires the lock. Old coordinators cannot replace a
# subsequent release, even when the release digest happens to be identical.
cluster=$(pwd -P)/cluster
mkdir cluster
owner1=$(printf owner1 | sha256sum | cut -d ' ' -f 1)
owner2=$(printf owner2 | sha256sum | cut -d ' ' -f 1)
rollout() {
    sh "$script" "$cluster" "$1" "$2:$3"
}
test "$(rollout "$first" application "$owner1" < v1.tar)" = "activated:-"
test "$(rollout "$first" observe "$owner1")" = "verified:-"
test "$(rollout "$first" undo "$owner1")" = "restored:-"
test ! -L cluster/current
test "$(rollout "$first" rollback "$owner1")" = "activated:-"
test "$(rollout "$second" application "$owner2" < v2.tar)" = "activated:$first"
if rollout "$first" undo "$owner1" 2>error; then exit 1; fi
grep -q 'ownership changed' error
test "$(cat cluster/current/worker)" = v2
test "$(rollout "$second" undo "$owner2")" = "restored:$first"
test "$(cat cluster/current/worker)" = v1
test "$(rollout "$second" rollback "$owner1")" = "activated:$first"
test "$(rollout "$second" rollback "$owner2")" = "activated:$second"
if rollout "$second" undo "$owner1" 2>error; then exit 1; fi
test "$(rollout "$second" undo "$owner2")" = "unchanged:$second"
test "$(cat cluster/current/worker)" = v2
if rollout "$third" rollback "$owner1" >out 2>error; then exit 1; fi
test "$(cat out)" = "rejected:$owner1"
sh "$script" "$cluster" "$first" rollback >/dev/null
test ! -e cluster/.netba-releases/rollout
printf '%s\n' 'Cluster ownership, guarded undo and rollback receipts passed'
