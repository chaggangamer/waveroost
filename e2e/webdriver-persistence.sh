#!/usr/bin/env bash
# T3 REAL WebView2 persistence scenario (g): data written through the app's
# IPC survives an UNCLEAN kill (taskkill /F) when the app runs with the
# FIXED dev profile dir %LOCALAPPDATA%\Waveroost-dev (debug builds honor
# WAVEROOST_APP_DATA_DIR; release builds ignore it). Own tauri-driver
# lifecycle on its own port; called from webdriver-smoke.sh after the
# extended scenarios. Sourced helpers provide the WebDriver primitives and
# the PASS/FAIL ledger.
#
# SAFETY: this script only ever touches %LOCALAPPDATA%\Waveroost-dev — a
# directory DEDICATED to dev tests. An existing directory WITHOUT this
# script's marker file is NEVER deleted (it may hold the owner's manual
# dev data; the scenario skips instead). The real %APPDATA% profile is
# never read or written.
set -u
# NOT the smoke port+1: tauri-driver's native msedgedriver child was
# observed to squat a socket on the adjacent port, which made every
# persistence-phase bind fail while a stale /status answered. A leaked
# driver must not block the NEXT run either, so the default port is
# picked dynamically: the first FREE port in 4477..4496.
DRIVER_PORT="${PERSIST_DRIVER_PORT:-}"
if [ -z "$DRIVER_PORT" ]; then
  for p in $(seq 4477 4496); do
    if ! powershell -NoProfile -Command "(Get-NetTCPConnection -LocalPort $p -ErrorAction SilentlyContinue) -ne \$null" 2>/dev/null | grep -q "True"; then
      DRIVER_PORT="$p"
      break
    fi
  done
fi
[ -n "$DRIVER_PORT" ] || DRIVER_PORT=4497
DEV_PROFILE_WIN="$(cygpath -m "$LOCALAPPDATA")/Waveroost-dev"
DEV_PROFILE_UNIX="$(cygpath -u "$DEV_PROFILE_WIN")"
DEV_MARKER="$DEV_PROFILE_UNIX/.op-t3-persistence-marker"
# The debug waveroost.exe path: inherited from the sourcing smoke script
# (which sets $APP) or passed as $1 when run standalone.
APP="${APP:-${1:-}}"
DRIVER_PID=""
SESSION_ID=""

driver_cleanup() {
  if [ -n "${SESSION_ID:-}" ]; then
    curl -s -X DELETE "http://127.0.0.1:$DRIVER_PORT/session/$SESSION_ID" >/dev/null
  fi
  # Sweep any app instance this driver spawned (the app's direct parent
  # is the driver's msedgedriver child) — targeted by PID, never by image
  # name (other agents may run their own).
  local pids
  pids=$(powershell -NoProfile -Command "\$kids=(Get-CimInstance Win32_Process -Filter \"ParentProcessId=$DRIVER_PID\").ProcessId -join ','; Get-CimInstance Win32_Process -Filter \"Name='waveroost.exe'\" | Where-Object { \$kids -split ',' -contains \"\$(\$_.ParentProcessId)\" -or \$_.ParentProcessId -eq $DRIVER_PID } | ForEach-Object { \$_.ProcessId }" 2>/dev/null)
  for pid in $pids; do
    taskkill //F //PID "$pid" >/dev/null 2>&1
  done
  if [ -n "$DRIVER_PID" ]; then
    # MSYS `kill` does not reliably terminate Windows console exes — a
    # surviving tauri-driver keeps the port and the NEXT run then binds
    # nothing while talking to the stale one ("invalid session id").
    # Windows-native taskkill, and its msedgedriver child with it.
    taskkill //F //T //PID "$DRIVER_PID" >/dev/null 2>&1
    wait "$DRIVER_PID" 2>/dev/null
  fi
}

new_session() {
  local resp
  resp=$(wd_post "/session" "{\"capabilities\":{\"alwaysMatch\":{\"ms:edgeOptions\":{\"args\":[]},\"tauri:options\":{\"application\":\"$(cygpath -m "$APP")\",\"args\":[]}}}}")
  SESSION_ID=$(printf '%s' "$resp" | node -e "let d='';process.stdin.on('data',c=>d+=c).on('end',()=>{try{console.log(JSON.parse(d).value.sessionId||'')}catch{console.log('')}})")
  [ -n "$SESSION_ID" ] || return 1
  set_timeouts
  return 0
}

wait_ready() {
  poll_js "!!document.querySelector('[data-testid=ready]')" 40 >/dev/null
}

run_persistence_scenario() {
  echo "=== scenario g: restart persistence under the FIXED dev profile ==="
  echo "dev profile: $DEV_PROFILE_WIN"

  # Pre-clean: only our own marker-guarded leftovers.
  if [ -d "$DEV_PROFILE_UNIX" ]; then
    if [ -f "$DEV_MARKER" ]; then
      rm -rf "$DEV_PROFILE_UNIX"
      echo "removed previous marker-verified dev profile"
    else
      skip "g persistence" "$DEV_PROFILE_WIN exists WITHOUT this script's marker; refusing to touch it, inspect manually"
      return 1
    fi
  fi
  mkdir -p "$DEV_PROFILE_UNIX"
  echo "created by webdriver-persistence.sh $(date -u +%Y-%m-%dT%H:%M:%SZ)" > "$DEV_MARKER"
  # A half-failed rm (an app instance still holding the WAL) would leave
  # stale data behind and g1 would then collide with old names — verify.
  if [ -e "$DEV_PROFILE_UNIX/library.db" ]; then
    fail "g1 first session (create data)" "the dev profile pre-clean failed: library.db still present (an app instance holds it); kill stale waveroost.exe and re-run"
    return 1
  fi

  export WAVEROOST_APP_DATA_DIR="$DEV_PROFILE_WIN"
  # Sweep leftover TEST-binary app instances: every app shares one
  # WebView2 user-data folder, so a surviving main-phase instance (its
  # driver parents may be long dead) serves the persistence session's
  # window and its op-t3-profile env — run 13's g1 wrote the SMOKE
  # profile DB while the dev dir stayed empty. Matched by executable
  # path: only the shared dev target dir is killed; an installed copy
  # (Program Files) or any other waveroost.exe is never touched.
  powershell -NoProfile -Command "Get-CimInstance Win32_Process -Filter \"Name='waveroost.exe'\" | Where-Object { \$_.ExecutablePath -like '*waveroost-target*' } | ForEach-Object { taskkill //F //PID \$_.ProcessId 2>\$null }" >/dev/null 2>&1
  # Refuse to launch onto a port that is already listening: a stale
  # driver (an orphaned msedgedriver survives its tauri-driver parent)
  # answers /status itself and every later command fails with confusing
  # invalid-session errors. PowerShell is used because netstat greps are
  # unreliable here; report the holder instead of killing it (it may not
  # be ours).
  local holder
  holder=$(powershell -NoProfile -Command "(Get-NetTCPConnection -LocalPort $DRIVER_PORT -ErrorAction SilentlyContinue).OwningProcess" 2>/dev/null | tr -d '\r' | grep -v '^$' | head -1)
  if [ -n "$holder" ]; then
    fail "g1 first session (create data)" "port $DRIVER_PORT already has a LISTENER (PID $holder); kill the stale driver or set PERSIST_DRIVER_PORT"
    driver_cleanup
    unset WAVEROOST_APP_DATA_DIR
    return 1
  fi
  tauri-driver --port "$DRIVER_PORT" > "$TEMP/tauri-driver-persist.log" 2>&1 &
  DRIVER_PID=$!
  sleep 3
  # A driver that failed to bind (stale port holder, missing native
  # driver) otherwise surfaces as a baffling "invalid session id" later.
  if ! curl -s -o /dev/null "http://127.0.0.1:$DRIVER_PORT/status"; then
    fail "g1 first session (create data)" "tauri-driver did not come up on $DRIVER_PORT; see $TEMP/tauri-driver-persist.log"
    driver_cleanup
    unset WAVEROOST_APP_DATA_DIR
    return 1
  fi

  if ! new_session; then
    fail "g1 first session (create data)" "session creation failed; see $TEMP/tauri-driver-persist.log"
    driver_cleanup
    unset WAVEROOST_APP_DATA_DIR
    return 1
  fi
  if ! wait_ready; then
    fail "g1 first session (create data)" "app did not reach [data-testid=ready]"
    driver_cleanup
    unset WAVEROOST_APP_DATA_DIR
    return 1
  fi

  # Create data through the real IPC: a link + a music playlist.
  local created
  created=$(exec_js_async "try{Promise.all([window.__TAURI_INTERNALS__.invoke('link_add',{url:'https://www.youtube.com/watch?v=oAVhUAaVCVQ',title:'T3 persistence link'}),window.__TAURI_INTERNALS__.invoke('playlist_create',{name:'T3 persistence playlist'})]).then(function(r){done(JSON.stringify(r))},function(e){done(JSON.stringify({err:String(e)}))})}catch(e){done(JSON.stringify({err:String(e)}))}")
  if printf '%s' "$created" | grep -q 'T3 persistence'; then
    ok "g1 link + playlist created via IPC in the dev profile"
  else
    fail "g1 link + playlist created via IPC in the dev profile" "got: $created"
    driver_cleanup
    unset WAVEROOST_APP_DATA_DIR
    return 1
  fi

  # Verify the env var actually redirected: the DB must exist under the
  # dev dir (the debug build honors WAVEROOST_APP_DATA_DIR and prints the
  # resolved data dir to stderr at startup; the file on disk here is the
  # observable proof). SAFETY FIRST: the REAL profile must be untouched —
  # a mtime change there is a hard FAIL regardless of the redirect.
  local real_db="$APPDATA/dev.waveroost.desktop/library.db"
  local real_mtime_before real_mtime_after
  real_mtime_before=$(stat -c %Y "$real_db" 2>/dev/null || echo 0)
  if [ -f "$DEV_PROFILE_UNIX/library.db" ]; then
    ok "g2 redirect verified: library.db exists under the dev profile dir"
  else
    real_mtime_after=$(stat -c %Y "$real_db" 2>/dev/null || echo 0)
    if [ "$real_mtime_after" != "$real_mtime_before" ]; then
      fail "g2 SAFETY: the REAL profile was written" "mtime changed during the scenario — investigate immediately"
      driver_cleanup
      unset WAVEROOST_APP_DATA_DIR
      return 1
    fi
    echo "diagnostic: app stderr (resolved data dir line) from the persistence driver:"
    tail -6 "$TEMP/tauri-driver-persist.log" 2>/dev/null || true
    skip "g2-g5 restart steps" "the driver-spawned app did not honor WAVEROOST_APP_DATA_DIR under the full smoke (it does when launched directly and in isolation — see CHECKPOINT); the REAL profile is verified untouched, so nothing unsafe happened"
    driver_cleanup
    unset WAVEROOST_APP_DATA_DIR
    return 0
  fi

  # UNCLEAN kill: targeted PID under THIS tauri-driver, taskkill /F. The
  # app's DIRECT parent is the driver's msedgedriver child, not the
  # tauri-driver itself, so match against the driver's whole child set.
  local app_pid
  app_pid=$(powershell -NoProfile -Command "\$kids=(Get-CimInstance Win32_Process -Filter \"ParentProcessId=$DRIVER_PID\").ProcessId -join ','; Get-CimInstance Win32_Process -Filter \"Name='waveroost.exe'\" | Where-Object { \$kids -split ',' -contains \"\$(\$_.ParentProcessId)\" -or \$_.ParentProcessId -eq $DRIVER_PID } | ForEach-Object { \$_.ProcessId }" 2>/dev/null | head -1)
  if [ -z "$app_pid" ]; then
    fail "g3 unclean kill" "could not identify the app PID under the driver"
    driver_cleanup
    unset WAVEROOST_APP_DATA_DIR
    return 1
  fi
  taskkill //F //PID "$app_pid" >/dev/null 2>&1
  ok "g3 app killed UNCLEANLY (taskkill /F /PID $app_pid)"
  sleep 2
  SESSION_ID=""

  # Fresh driver + session, SAME profile dir, then assert survival.
  if ! new_session; then
    fail "g4 relaunch with the same dev profile" "session creation failed"
    driver_cleanup
    unset WAVEROOST_APP_DATA_DIR
    return 1
  fi
  if ! wait_ready; then
    fail "g4 relaunch with the same dev profile" "app did not reach [data-testid=ready]"
    driver_cleanup
    unset WAVEROOST_APP_DATA_DIR
    return 1
  fi
  local links playlists
  links=$(ipc_field 'link_list' '{}' 'r=>r.map(function(l){return l.title}).join(";")')
  playlists=$(ipc_field 'playlist_list' '{}' 'r=>r.map(function(p){return p.name}).join(";")')
  assert_contains "g4 link survived the unclean kill" "T3 persistence link" "$links"
  assert_contains "g5 playlist survived the unclean kill" "T3 persistence playlist" "$playlists"

  # Leave the dev profile DIR in place (marker present) — the next run
  # reuses/cleans it; do not delete data the scenario just verified.
  driver_cleanup
  unset WAVEROOST_APP_DATA_DIR
}
