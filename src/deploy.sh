# Invoked by the optional SSH adapter on Linux. The operator provides a
# dedicated directory and points the application or static host at its current link.
set -eu
umask 022
fail() { echo "$1" >&2; exit 1; }
cd -P "$1"
[ "$(pwd -P)" = "$1" ] || fail "Use a canonical deployment directory"
exec 9<.
flock -n 9 || fail "Another deployment is active"
mode=$3
store=.netbaui-releases
payload=public
format=netbaui-static-v1
if [ "$mode" = application ] || { [ "$mode" = rollback ] && [ -d .netba-releases ]; }; then
  store=.netba-releases
  payload=app
  format=netba-app-v1
  if [ "$mode" = application ]; then mode=install; fi
fi
if [ ! -d "$store" ]; then
  [ "$mode" = install ] && [ -z "$(ls -A)" ] || fail "Expected an empty directory"
  mkdir "$store"
  printf '%s\n' "$format" > "$store/format"
fi
[ ! -L "$store" ] && [ "$(cat "$store/format")" = "$format" ] || fail "Unmanaged store"
old=
if [ -L current ]; then
  link=$(readlink current)
  old=$(basename "$(dirname "$link")")
  [ "$link" = "$store/$old/$payload" ] && [ "$(printf %s "$old" | wc -c)" -eq 64 ] || fail "Unmanaged current link"
  case "$old" in *[!a-f0-9]*) fail "Unexpected current link";; esac
elif [ -e current ]; then
  fail "Refusing to replace an existing file or directory"
fi
tmp=$(mktemp -d "$store/.stage.XXXXXXXX")
trap 'rm -rf -- "$tmp"' EXIT
verify() (
  cd -P "$1"
  [ -f sums ] && [ ! -L sums ] && [ -d "$payload" ] && [ ! -L "$payload" ] || fail "Invalid revision"
  printf '%s  sums\n' "$2" | sha256sum --check --status || fail "Release index differs"
  [ -z "$(find "$payload" ! -type d ! \( -type f -links 1 \) -print -quit)" ] || fail "Unexpected file type or hard link"
  extra=0
  if [ "$payload" = app ]; then
    [ -f execs ] && [ ! -L execs ] && [ -f identity ] && [ ! -L identity ] || fail "Missing application metadata"
    extra=2
  fi
  count=$(find "$payload" -type f -printf x | wc -c)
  [ "$((count + extra))" -eq "$(wc -l <sums)" ] || fail "Unexpected files"
  sha256sum --check --status sums || fail "Release contents differ"
)
dest=$store/$2
if [ "$mode" = install ]; then
  mkdir "$tmp/new"
  tar --no-same-owner --no-same-permissions -xf - -C "$tmp/new"
  verify "$tmp/new" "$2"
  if [ ! -e "$dest" ] && [ ! -L "$dest" ]; then
    mv -T "$tmp/new" "$dest"
  fi
fi
[ -d "$dest" ] && [ ! -L "$dest" ] || fail "Unknown release"
verify "$dest" "$2"
# The sender's umask and archive modes do not define web server access.
# Apply this on rollback too, after verifying the existing revision.
find "$dest/$payload" -type d -exec chmod 0755 {} +
find "$dest/$payload" -type f -exec chmod 0644 {} +
if [ "$payload" = app ]; then
  while IFS= read -r file; do
    case "/$file/" in */../*|*/./*|*//*) fail "Invalid executable path";; esac
    chmod 0755 -- "$dest/app/$file"
  done <"$dest/execs"
fi
ln -s "$dest/$payload" "$tmp/link"
mv -Tf "$tmp/link" current
printf '%s\n' "$old"
