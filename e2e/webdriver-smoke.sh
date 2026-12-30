#!/usr/bin/env bash
# T3 REAL WebView2 smoke: tauri-driver + matching msedgedriver + the debug
# app binary under a DISPOSABLE profile. Raw WebDriver HTTP (no selenium
# dependency).
#
# Phase 1 (original smoke, unchanged behavior): session start, window/IPC
# alive (get_db_status path renders), library nav click. Phase 2 (T3_EXTEND=1,
# default): the extended scenarios in e2e/webdriver-extended.sh (fixture
# ingest, audio playback state, opvid:// own video incl. Range seek,
# audio/video mutual exclusion, dock/undock layout, IPC beyond ready) in the
# SAME session, then the restart-persistence scenario in
# e2e/webdriver-persistence.sh under the FIXED dev profile
# (%LOCALAPPDATA%\Waveroost-dev) with its own driver lifecycle.
#
# Verified working 2026-12-14 (webview2 158.0.4370.61, msedgedriver
# 158.0.4370.61, tauri-driver 2.2.0): title "Waveroost", [data-testid=ready]
# found, Library nav found. The two past failures were (1) no dev server —
# the debug binary loads the devUrl and showed a blank page titled
# "localhost" — and (2) msedgedriver never extracted from its zip.
set -u
DRIVER_PORT="${DRIVER_PORT:-4444}"
EXTEND="${T3_EXTEND:-1}"
PERSIST="${T3_PERSISTENCE:-1}"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

# The debug binary: prefer the SHARED target dir (the relocated
# CARGO_TARGET_DIR all agents build into), then this tree's in-repo
# target (stale after relocation — kept only as a fallback).
if [ -n "${WAVEROOST_TARGET:-}" ] && [ -f "$WAVEROOST_TARGET/debug/waveroost.exe" ]; then
  APP="$WAVEROOST_TARGET/debug/waveroost.exe"
elif [ -f "$LOCALAPPDATA/waveroost-target/debug/waveroost.exe" ]; then
  APP="$LOCALAPPDATA/waveroost-target/debug/waveroost.exe"
elif [ -f "$PWD/target/debug/waveroost.exe" ]; then
  APP="$PWD/target/debug/waveroost.exe"
elif [ -n "${WAVEROOST_TARGET:-}" ] && [ -f "$WAVEROOST_TARGET/debug/waveroost.exe" ]; then
  APP="$WAVEROOST_TARGET/debug/waveroost.exe"
elif [ -f "$LOCALAPPDATA/waveroost-target/debug/waveroost.exe" ]; then
  APP="$LOCALAPPDATA/waveroost-target/debug/waveroost.exe"
else
  echo "T3: no debug binary found (build first: CARGO_TARGET_DIR=\"\$LOCALAPPDATA/waveroost-target\" cargo build -p waveroost -j 2 --offline)"
  exit 1
fi
echo "app binary: $APP"

# msedgedriver version drift: WebView2 auto-updates; the extracted driver
# may be older. A major-version mismatch is refused at session creation, so
# resolve a driver matching the installed WebView2 runtime (downloaded
# OUTSIDE the repo into %TEMP% when needed).
resolve_edgedriver() {
  local pv driver_dir
  pv=$(powershell -NoProfile -Command "(Get-ItemProperty 'HKLM:\\SOFTWARE\\WOW6432Node\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}' -ErrorAction SilentlyContinue).pv" 2>/dev/null | tr -d '\r')
  if [ -z "$pv" ]; then
    echo "T3: could not read the WebView2 runtime version; using $TEMP/msedgedriver as-is" >&2
    echo "$TEMP/msedgedriver"
    return 0
  fi
  local current
  current="$("$TEMP/msedgedriver/msedgedriver.exe" --version 2>/dev/null | grep -o '[0-9]*\.[0-9]*\.[0-9]*\.[0-9]*' | head -1)"
  if [ "$current" = "$pv" ]; then
    echo "$TEMP/msedgedriver"
    return 0
  fi
  driver_dir="$TEMP/msedgedriver-$pv"
  if [ ! -f "$driver_dir/msedgedriver.exe" ]; then
    echo "T3: msedgedriver $current does not match WebView2 $pv — fetching the matching driver into $driver_dir" >&2
    mkdir -p "$driver_dir"
    if curl -s -f -o "$driver_dir/edgedriver.zip" "https://msedgedriver.azureedge.net/$pv/edgedriver_win64.zip" \
      && unzip -o "$driver_dir/edgedriver.zip" -d "$driver_dir" > /dev/null; then
      echo "T3: matching msedgedriver installed" >&2
    else
      echo "T3: could not fetch matching msedgedriver; falling back to $TEMP/msedgedriver (session may fail)" >&2
      driver_dir="$TEMP/msedgedriver"
    fi
  fi
  echo "$driver_dir"
}
EDGEDRIVER_DIR="$(resolve_edgedriver)"

# The debug binary loads the devUrl (tauri.conf.json build.devUrl); without
# the dev server the window is a blank page titled "localhost".
if ! curl -s -o /dev/null http://localhost:1420; then
  echo "starting dev server for the devUrl-loaded binary"
  npm run dev > "$TEMP/op-t3-vite.log" 2>&1 &
  VITE_PID=$!
  n=0
  until curl -s -o /dev/null http://localhost:1420 || [ $n -ge 30 ]; do sleep 2; n=$((n+1)); done
  if ! curl -s -o /dev/null http://localhost:1420; then
    echo "T3: the dev server did not come up; see $TEMP/op-t3-vite.log"
    exit 1
  fi
else
  echo "WARNING: a dev server is ALREADY running on 1420 and will be REUSED — it may serve a different worktree's frontend"
fi

# msedgedriver may still be zipped (downloaded, never extracted).
if [ -f "$EDGEDRIVER_DIR/edgedriver.zip" ] && [ ! -f "$EDGEDRIVER_DIR/msedgedriver.exe" ]; then
  unzip -o "$EDGEDRIVER_DIR/edgedriver.zip" -d "$EDGEDRIVER_DIR" > /dev/null
fi
export PATH="$(cygpath -u "$EDGEDRIVER_DIR"):$PATH"
rm -rf "$TEMP/op-t3-profile" 2>/dev/null
# The smoke profile env is scoped to THIS driver's launch (env-prefixed
# below), NOT exported globally: a global export was observed to leak
# into the persistence phase's driver-spawned app (run 12: its DB was
# created in op-t3-profile instead of the dev dir). The persistence
# phase sets its own value.
SMOKE_PROFILE_WIN="$(cygpath -w "$TEMP")\\op-t3-profile"
echo "profile: $SMOKE_PROFILE_WIN"
# Same stale-driver guard as the persistence phase: an orphaned driver
# answers /status itself and every later command fails confusingly.
STALE_MAIN=$(powershell -NoProfile -Command "(Get-NetTCPConnection -LocalPort $DRIVER_PORT -State Listen -ErrorAction SilentlyContinue).OwningProcess" 2>/dev/null | tr -d '\r' | head -1)
if [ -n "$STALE_MAIN" ]; then
  echo "T3: port $DRIVER_PORT already has a LISTENER (PID $STALE_MAIN); kill the stale driver or set DRIVER_PORT"
  exit 1
fi
env WAVEROOST_APP_DATA_DIR="$SMOKE_PROFILE_WIN" tauri-driver --port "$DRIVER_PORT" > "$TEMP/tauri-driver.log" 2>&1 &
DRIVER_PID=$!
SMOKE_DRIVER_PID="$DRIVER_PID"
SMOKE_DRIVER_PORT="$DRIVER_PORT" # cleanup() must target THIS driver even
                                 # after the persistence phase reassigns
SMOKE_DRIVER_PID=""              # set right below; the persistence phase
                                 # reassigns DRIVER_PID, so cleanup needs
                                 # BOTH PIDs (a leaked main driver's
                                 # msedgedriver child was observed to
                                 # squat on the persistence port)
                                 # DRIVER_PORT
sleep 3
cleanup() {
  if [ -n "${SESSION_ID:-}" ]; then
    curl -s -X DELETE "http://127.0.0.1:$SMOKE_DRIVER_PORT/session/$SESSION_ID" > /dev/null
  fi
  # MSYS `kill` does not reliably terminate Windows console exes — a
  # surviving tauri-driver keeps the port and poisons the NEXT run.
  if [ -n "${SMOKE_DRIVER_PID:-}" ]; then
    taskkill //F //T //PID "$SMOKE_DRIVER_PID" >/dev/null 2>&1
    wait "$SMOKE_DRIVER_PID" 2>/dev/null
  fi
  if [ -n "${DRIVER_PID:-}" ] && [ "$DRIVER_PID" != "${SMOKE_DRIVER_PID:-}" ]; then
    taskkill //F //T //PID "$DRIVER_PID" >/dev/null 2>&1
    wait "$DRIVER_PID" 2>/dev/null
  fi
  # If THIS script started the dev server, stop it again (do not kill a
  # server that was already running).
  if [ -n "${VITE_PID:-}" ]; then
    kill "$VITE_PID" 2>/dev/null
    wait "$VITE_PID" 2>/dev/null
  fi
}
trap cleanup EXIT

echo "--- new session"
CAPS='{"capabilities":{"alwaysMatch":{"ms:edgeOptions":{"args":[]},"tauri:options":{"application":"'"$(cygpath -m "$APP")"'","args":[]}}}}'
RESP=$(curl -s -X POST "http://127.0.0.1:$DRIVER_PORT/session" -H "Content-Type: application/json" -d "$CAPS")
echo "$RESP" | head -c 400; echo
SESSION_ID=$(echo "$RESP" | node -e "let d='';process.stdin.on('data',c=>d+=c).on('end',()=>{try{console.log(JSON.parse(d).value.sessionId||'')}catch{console.log('')}})")
if [ -z "$SESSION_ID" ]; then echo "T3: session failed"; exit 1; fi
echo "session: $SESSION_ID"

# The first page load can take tens of seconds (cold dev server +
# WebView2 init) and the assertions below are meaningless until the
# shell renders. Poll instead of asserting blind; give up after 60 s.
READY_POLL_START=$SECONDS
until curl -s -X POST "http://127.0.0.1:$DRIVER_PORT/session/$SESSION_ID/element" \
    -H "Content-Type: application/json" \
    -d '{"using":"css selector","value":"[data-testid=ready]"}' | grep -q 'element-'; do
  if [ $((SECONDS - READY_POLL_START)) -ge 60 ]; then
    echo "T3: app did not render [data-testid=ready] within 60 s"
    break
  fi
  sleep 2
done

SMOKE_OK=1
echo "--- window title"
TITLE_RESP=$(curl -s "http://127.0.0.1:$DRIVER_PORT/session/$SESSION_ID/title")
echo "$TITLE_RESP"
case "$TITLE_RESP" in *'Waveroost'*) echo "PASS: title is Waveroost" ;; *) echo "FAIL: title is not Waveroost"; SMOKE_OK=0 ;; esac

echo "--- ready element (IPC alive: db status rendered)"
READY_RESP=$(curl -s -X POST "http://127.0.0.1:$DRIVER_PORT/session/$SESSION_ID/element" \
  -H "Content-Type: application/json" \
  -d '{"using":"css selector","value":"[data-testid=ready]"}')
echo "$READY_RESP"
case "$READY_RESP" in *'element-'*) echo "PASS: [data-testid=ready] found" ;; *) echo "FAIL: ready element not found"; SMOKE_OK=0 ;; esac

echo "--- library nav element"
NAV_RESP=$(curl -s -X POST "http://127.0.0.1:$DRIVER_PORT/session/$SESSION_ID/element" \
  -H "Content-Type: application/json" \
  -d '{"using":"css selector","value":"[aria-label=Library]"}')
echo "$NAV_RESP"
case "$NAV_RESP" in *'element-'*) echo "PASS: Library nav found" ;; *) echo "FAIL: Library nav not found"; SMOKE_OK=0 ;; esac

# ---- extended scenarios (share this session; failure does not undo the
# smoke phase results above) ----
if [ "$EXTEND" = "1" ]; then
  # shellcheck disable=SC1091
  source "$HERE/webdriver-helpers.sh"
  set_timeouts
  # shellcheck disable=SC1091
  source "$HERE/webdriver-extended.sh"
  run_extended_scenarios
fi

if [ -n "${SESSION_ID:-}" ]; then
  curl -s -X DELETE "http://127.0.0.1:$DRIVER_PORT/session/$SESSION_ID" > /dev/null
  SESSION_ID=""
fi

# ---- scenario g: restart persistence under the FIXED dev profile ----
# Sweep any surviving main-phase app instance FIRST: every test instance
# shares one WebView2 user-data folder, so a survivor holding the smoke
# profile env can end up serving the persistence session's window and the
# g1 writes land in the wrong DB (the run-13 failure). Matched by
# executable path: only the shared dev target dir is killed.
powershell -NoProfile -Command "Get-CimInstance Win32_Process -Filter \"Name='waveroost.exe'\" | Where-Object { \$_.ExecutablePath -like '*waveroost-target*' } | ForEach-Object { taskkill //F //PID \$_.ProcessId 2>\$null }" >/dev/null 2>&1
sleep 2
if [ "$PERSIST" = "1" ]; then
  # shellcheck disable=SC1091
  source "$HERE/webdriver-helpers.sh"
  # shellcheck disable=SC1091
  source "$HERE/webdriver-persistence.sh"
  run_persistence_scenario "$APP"
fi

echo "T3 smoke finished"
echo "summary: pass=$PASS_COUNT fail=$FAIL_COUNT skip=$SKIP_COUNT"
[ "${SMOKE_OK:-1}" = "1" ] || { echo "SMOKE PHASE FAILED"; exit 1; }
if [ "$FAIL_COUNT" -gt 0 ]; then
  echo "failed assertions:${FAILED_NAMES:-}"
  exit 1
fi
exit 0
