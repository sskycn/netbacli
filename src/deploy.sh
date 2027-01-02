# Invoked by the optional SSH adapter on Linux. The operator provides a
# dedicated directory and points the application or static host at its current link.
set -eu
umask 022
fail() { echo "$1" >&2; exit 1; }
mode=${3%%:*}
token=
case "$3" in *:*) token=${3#*:};; esac
tmp=
# An explicit rejection is distinguishable from a lost SSH reply. Replace
# this trap before the first change to current.
preflight_exit() {
  if [ -n "$tmp" ]; then rm -rf -- "$tmp"; fi
  case "$mode" in
    install|application|rollback)
      if [ -n "$token" ]; then printf 'rejected:%s\n' "$token"; fi;;
  esac
}
trap preflight_exit EXIT
cd -P "$1"
[ "$(pwd -P)" = "$1" ] || fail "Use a canonical deployment directory"
exec 9<.
if [ "$mode" = undo ]; then
  # A disconnected sender may still have a remote activation in flight.
  flock -w 10 9 || fail "Deployment still active, recovery unconfirmed"
else
  flock -n 9 || fail "Another deployment is active"
fi
store=.netbaui-releases
payload=public
format=netbaui-static-v1
if [ "$mode" = application ] || { [ "$mode" != install ] && [ -d .netba-releases ]; }; then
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
  ready
}
ready() {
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

# A single ownership record per root lets a later SSH connection undo only
# its own switch, including when the initial SSH acknowledgement was lost.
marker=$store/rollout
record() {
  [ -n "$token" ] || return 0
  printf '%s %s %s %s\n' "$token" "$revision" "${old:--}" "$1" > "$tmp/marker" &&
    mv -Tf "$tmp/marker" "$marker"
}
revision=$2
restore() {
  if recover; then
    record restored
  else
    record failed
    return 1
  fi
}
if [ "$mode" = observe ] || [ "$mode" = undo ]; then
  [ -n "$token" ] && [ -f "$marker" ] && [ ! -L "$marker" ] || fail "No rollout record"
  read -r owner candidate previous state < "$marker" || fail "Invalid rollout record"
  [ "$token" = "$owner" ] && [ "$revision" = "$candidate" ] || fail "Rollout ownership changed"
  if [ "$previous" != - ]; then
    [ "${#previous}" = 64 ] || fail "Invalid predecessor"
    case "$previous" in *[!a-f0-9]*) fail "Invalid predecessor";; esac
  fi
  if [ "$mode" = observe ]; then
    [ "$state" = active ] && [ "$old" = "$revision" ] || fail "Canary changed"
    [ -d "$dest" ] && [ ! -L "$dest" ] || fail "Invalid canary"
    verify "$dest" "$revision"
    ready
    printf 'verified:%s\n' "$previous"
    exit 0
  fi
  case "$state" in
    restored) [ "${old:--}" = "$previous" ] || fail "Restored link changed";;
    active)
      [ "$old" = "$revision" ] || fail "Current link changed"
      old=$previous
      if [ "$old" = - ]; then old=; fi
      restore || fail "Rollout recovery failed";;
    *) fail "Earlier recovery failed, inspect current and service state";;
  esac
  if [ "$previous" = "$revision" ]; then
    printf 'unchanged:%s\n' "$previous"
  else
    printf 'restored:%s\n' "$previous"
  fi
  exit 0
fi

# Hold flock through the entire switch and any single recovery attempt.
finish() {
  trap - EXIT
  trap '' HUP INT TERM PIPE
  if [ "$pending" = 1 ]; then
    restore || echo "Automatic rollback failed, inspect current and service state" >&2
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

if [ -n "$token" ]; then
  record active
elif [ -e "$marker" ] || [ -L "$marker" ]; then
  unlink "$marker"
fi
pending=0
trap 'finish "$?"' EXIT
trap 'exit 1' HUP INT TERM
if [ "$unit" != - ] || [ "$url" != - ]; then pending=1; fi
switch_to "$dest"
activate
pending=0
if [ -n "$token" ]; then
  printf 'activated:%s\n' "${old:--}"
else
  printf '%s\n' "$old"
fi
