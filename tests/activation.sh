#!/bin/sh
# Linux only. Exercise the remote release operation in a disposable store.
set -eu
script="$(pwd)/src/ui/serve/deploy.sh"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
site=$(pwd -P)/site
mkdir site public

build_release() {
    printf '%s' "$1" > public/index.html
    sha256sum public/index.html > sums
    tar -cf "$1.tar" sums public
    sha256sum sums | cut -d ' ' -f 1
}

first=$(build_release first)
second=$(build_release second)
printf keep > site/owner
if sh "$script" "$site" "$first" install < first.tar 2>error; then exit 1; fi
grep -q 'empty directory' error
test "$(cat site/owner)" = keep
mv site/owner .
sh "$script" "$site" "$first" install < first.tar
previous=$(sh "$script" "$site" "$second" install < second.tar)
test "$previous" = "$first"
test "$(cat site/current/index.html)" = second
previous=$(sh "$script" "$site" "$first" rollback)
test "$previous" = "$second"
test "$(cat site/current/index.html)" = first
printf changed > "site/.netbaui-releases/$second/public/index.html"
if sh "$script" "$site" "$second" rollback 2>error; then exit 1; fi
grep -q 'Release contents differ' error
test "$(cat site/current/index.html)" = first
printf '%s\n' 'Linux install, switch, rollback, ownership and integrity checks passed'
