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
  cd -P "$1" || exit 1
  [ -f sums ] && [ ! -L sums ] && [ -d "$payload" ] && [ ! -L "$payload" ] || fail "Invalid revision"
  printf '%s  sums\n' "$2" | sha256sum --check --status || fail "Release index differs"
  unexpected=$(find "$payload" ! -type d ! \( -type f -links 1 \) -print -quit) || exit 1
  [ -z "$unexpected" ] || fail "Unexpected file type or hard link"
  extra=0
  if [ "$payload" = app ]; then
    [ -f execs ] && [ ! -L execs ] && [ -f identity ] && [ ! -L identity ] || fail "Missing application metadata"
    extra=2
  fi
  count=$(find "$payload" -type f -printf x | wc -c)
  [ "$((count + extra))" -eq "$(wc -l <sums)" ] || fail "Unexpected files"
  sha256sum --check --status sums || fail "Release contents differ"
)

# Reuse the same checks and permissions on install, manual rollback and recovery.
prepare() (
  [ -d "$1" ] && [ ! -L "$1" ] || fail "Unknown release"
  verify "$1" "$2" || exit 1
  find "$1/$payload" -type d -exec chmod 0755 {} + || exit 1
  find "$1/$payload" -type f -exec chmod 0644 {} + || exit 1
  if [ "$payload" = app ]; then
    while IFS= read -r file; do
      case "/$file/" in */../*|*/./*|*//*) fail "Invalid executable path";; esac
      chmod 0755 -- "$1/app/$file" || exit 1
    done <"$1/execs"
  fi
)
switch_to() {
  ln -s "$1/$payload" "$tmp/link" && mv -Tf "$tmp/link" current
}

unit=${4:--}
scope=${5:-system}
restart_timeout=${6:-30}
url=${7:--}
health_timeout=${8:-30}
interval=${9:-1}
control() {
  timeout -k 2 "$restart_timeout" systemctl "--$scope" --no-ask-password "$@" "$unit" </dev/null
}

# One deadline covers all HTTP requests and retry delays. No curl config,
# proxies, redirects or response bodies participate in the readiness check.
probe() {
  timeout -k 2 "$health_timeout" sh -c '
    while :; do
      if code=$(curl -q --silent --globoff --noproxy "*" --max-time 3 \
          --output /dev/null --write-out "%{http_code}" -- "$1"); then
        case "$code" in 2[0-9][0-9]) exit 0;; esac
      fi
      sleep "$2" || exit 1
    done
  ' netba-health "$url" "$interval" </dev/null
}

activate() {
  if [ "$unit" != - ]; then
    control restart >&2 || { echo "Service restart failed: $unit" >&2; return 1; }
  fi
  if [ "$url" != - ]; then
    probe || { echo "Health check failed within ${health_timeout}s" >&2; return 1; }
  fi
  if [ "$unit" != - ]; then
    control is-active --quiet >&2 || { echo "Service is not active: $unit" >&2; return 1; }
  fi
}

dest=$store/$2
recover() {
  [ "$(readlink current)" = "$dest/$payload" ] || {
    echo "Current link changed, refusing automatic rollback" >&2; return 1;
  }
  if [ -z "$old" ]; then
    unlink current || return 1
    echo "No previous release, removed first activation" >&2
    if [ "$unit" != - ]; then control stop >&2 || return 1; fi
  elif [ "$dest" = "$store/$old" ]; then
    echo "No distinct previous release, current unchanged" >&2
  else
    prepare "$store/$old" "$old" || return 1
    switch_to "$store/$old" || return 1
    activate || { echo "Restored link to $old but recovery checks failed" >&2; return 1; }
    echo "Automatic rollback succeeded: $old" >&2
  fi
}

# Hold flock through the entire switch and any single recovery attempt.
finish() {
  trap - EXIT
  trap '' HUP INT TERM PIPE
  if [ "$pending" = 1 ]; then
    recover || echo "Automatic rollback failed, inspect current and service state" >&2
  fi
  rm -rf -- "$tmp"
  exit "$1"
}

if [ "$unit" != - ] || [ "$url" != - ]; then
  command -v timeout >/dev/null || fail "Missing timeout"
  if [ "$url" != - ]; then command -v curl >/dev/null || fail "Missing curl"; fi
  if [ "$unit" != - ]; then
    command -v systemctl >/dev/null || fail "Missing systemctl"
    [ "$(control show --property=LoadState --value)" = loaded ] || fail "Service not loaded: $unit"
  fi
fi

if [ "$mode" = install ]; then
  mkdir "$tmp/new"
  tar --no-same-owner --no-same-permissions -xf - -C "$tmp/new"
fi
if [ "$mode" = install ] && [ ! -e "$dest" ] && [ ! -L "$dest" ]; then
  prepare "$tmp/new" "$2"
  mv -T "$tmp/new" "$dest"
else
  if [ "$mode" = install ]; then verify "$tmp/new" "$2"; fi
  prepare "$dest" "$2"
fi

pending=0
trap 'finish "$?"' EXIT
trap 'exit 1' HUP INT TERM
if [ "$unit" != - ] || [ "$url" != - ]; then pending=1; fi
switch_to "$dest"
activate
pending=0
printf '%s\n' "$old"
