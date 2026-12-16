#!/usr/bin/env bash
# Память Axiom на Linux без экрана (Xvfb, X11): PSS всех процессов Axiom — сам axiom,
# процессы WebKitGTK и их обёртки. Два сценария, по два прогона:
#   tabs5  — пять сайтов во вкладках, через 50 с;
#   wiki12 — одна вкладка проходит двенадцать статей Википедии подряд (адрес набирается
#            в адресной строке через xdotool): так в одном процессе копится кэш.
# memory.sh <папка для итогов>. Debug-сборка: target/debug/axiom.
set -u
OUT=$1
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
BIN=$ROOT/target/debug/axiom
mkdir -p "$OUT"
SUMMARY=$OUT/summary.txt
: >"$SUMMARY"

export XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
chmod 700 "$XDG_RUNTIME_DIR"
export NO_AT_BRIDGE=1
Xvfb :99 -screen 0 1280x800x24 >"$OUT/xvfb.log" 2>&1 &
export DISPLAY=:99 GDK_BACKEND=x11
sleep 2

tree() { # pid и все потомки
  echo "$1"
  local c
  for c in $(pgrep -P "$1"); do tree "$c"; done
}
pss_mb() { # сумма PSS дерева процессов, МБ
  local total=0 p v
  for p in $(tree "$1"); do
    v=$(awk '/^Pss:/ {print $2}' "/proc/$p/smaps_rollup" 2>/dev/null)
    total=$((total + ${v:-0}))
  done
  echo $((total / 1024))
}
dump() { # по процессам: pid, PSS МБ, команда
  local p
  for p in $(tree "$1"); do
    printf '%7s %5s MB  %s\n' "$p" "$(awk '/^Pss:/ {print int($2/1024)}' "/proc/$p/smaps_rollup" 2>/dev/null)" \
      "$(tr '\0' ' ' <"/proc/$p/cmdline" 2>/dev/null | cut -c1-90)"
  done
}
start() { # start <имя> <адреса…>
  export AXIOM_PROFILE
  AXIOM_PROFILE=$(mktemp -d)
  cat >"$AXIOM_PROFILE/settings.json" <<'JSON'
{"onboarded":true,"check_updates":false,"usage_stats":false,"crash_reports":false,"live_tabs":10,"sleep_minutes":60}
JSON
  local name=$1
  shift
  "$BIN" "$@" >"$OUT/$name.log" 2>&1 &
  PID=$!
}
stop() {
  kill "$PID" 2>/dev/null
  sleep 3
  kill -9 "$PID" 2>/dev/null
  pkill -9 -f WebKitWebProcess 2>/dev/null
  pkill -9 -f WebKitNetworkProcess 2>/dev/null
  sleep 2
}
report() { # report <имя>
  local mb
  mb=$(pss_mb "$PID")
  echo "$1: ${mb} MB" | tee -a "$SUMMARY"
  dump "$PID" >"$OUT/$1.procs"
  import -window root "$OUT/$1.png" 2>/dev/null
}

for run in 1 2; do
  start "tabs5-$run" https://en.wikipedia.org/wiki/WebKit https://github.com/tauri-apps/wry \
    https://developer.mozilla.org/en-US/docs/Web/JavaScript https://stackoverflow.com/questions/tagged/rust \
    https://www.rust-lang.org/
  sleep 50
  report "tabs5-$run"
  stop

  start "wiki12-$run" https://en.wikipedia.org/wiki/Russia
  sleep 15
  win=$(xdotool search --pid "$PID" --onlyvisible 2>/dev/null | head -1)
  [ -n "$win" ] && xdotool windowfocus --sync "$win" 2>/dev/null
  for page in Moscow Paris Germany France Italy Japan China India Brazil Canada Australia; do
    xdotool key ctrl+l
    sleep 0.5
    xdotool type --delay 10 "https://en.wikipedia.org/wiki/$page"
    xdotool key Return
    sleep 8
  done
  sleep 15
  report "wiki12-$run"
  stop
done
cat "$SUMMARY" >>"${GITHUB_STEP_SUMMARY:-/dev/null}"
true
