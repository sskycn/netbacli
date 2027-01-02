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
