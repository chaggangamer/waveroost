#!/usr/bin/env bash
# T3 REAL WebView2 EXTENDED scenarios (a-f): fixture ingestion through the
# app's scan/import IPC, real audio playback state, opvid:// own-video
# incl. a Range seek, audio/video mutual exclusion, dock/undock layout
# rects, and IPC beyond ready (library_import_files, video_add, link_add,
# link_video_id, player_status). Sourced by webdriver-smoke.sh AFTER the
# original smoke assertions, inside the SAME session under the disposable
# profile (%TEMP%\op-t3-profile) — never the real %APPDATA% profile.
#
# What this file deliberately does NOT claim:
# - audibility (state assertions only; real-hardware sound is owner-only)
# - live YouTube playback (T4/owner-only; the dock scenario creates the
#   selection and asserts layout, never player state)
# - per-request HTTP 206 verification of opvid (unit-tested Rust-side;
#   here the seek is observed through the real <video> element only)
# - registering a FOLDER location in-app: add_library_location is
#   deliberately gated behind the native folder picker
#   (pending_library_folder slot — a security boundary this harness does
#   not bypass), so the UI "Scan library" folder scan of a registered
#   root remains an owner-only step; file ingestion goes through
#   library_import_files which accepts user-declared paths directly.
#
# Driver transport rules (see webdriver-helpers.sh): scripts must be pure
# ASCII with no embedded payloads — dynamic values travel through the
# args array; non-ASCII expected text is compared shell-side.
#
# Fixture policy: files are created/copied AT RUNTIME into
# %TEMP%\op-t3-lib (marker-guarded) and DELETED at the end. Repo fixtures
# under fixtures/audio/ are referenced READ-ONLY (copied out, never
# modified). The mp4 is ffmpeg-generated at runtime; without ffmpeg the
# opvid scenarios are SKIPPED with a printed reason. No binary is ever
# committed.
set -u

# ---- fixture preparation ----------------------------------------------------
FIXTURE_DIR="$(cygpath -u "$TEMP")/op-t3-lib"
FIXTURE_WIN_DIR="$(cygpath -w "$FIXTURE_DIR")"
# Mixed forward-slash form: JSON-safe with no escaping, and Rust
# canonicalizes it on Windows identically.
FIXTURE_MDIR="$(cygpath -m "$FIXTURE_DIR")"
FIXTURE_MARKER="$FIXTURE_DIR/.op-t3-fixture"
REPO_FIXTURES="$(cd "$(dirname "${BASH_SOURCE[0]}")/../fixtures/audio" && pwd)"

prepare_fixtures() {
  # Marker-guarded pre-clean: never delete unknown content.
  if [ -d "$FIXTURE_DIR" ] && [ ! -f "$FIXTURE_MARKER" ]; then
    echo "T3: $FIXTURE_DIR exists WITHOUT our marker; leaving it untouched"
    return 1
  fi
  rm -rf "$FIXTURE_DIR"
  mkdir -p "$FIXTURE_DIR"
  echo "created by webdriver-extended.sh $(date -u +%Y-%m-%dT%H:%M:%SZ)" > "$FIXTURE_MARKER"

  # 1. A valid WAV written by PowerShell (RIFF PCM16 header + ~2 s silence,
  #    stereo) — proves the header-writer path smoke-prep.ps1 uses.
  powershell -NoProfile -ExecutionPolicy Bypass -Command "
    \$sr=44100; \$ch=2; \$frames=\$sr*2; \$data=\$ch*2*\$frames;
    \$ms=New-Object IO.MemoryStream; \$bw=New-Object IO.BinaryWriter(\$ms);
    \$bw.Write([Text.Encoding]::ASCII.GetBytes('RIFF'));
    \$bw.Write([UInt32](36+\$data)); \$bw.Write([Text.Encoding]::ASCII.GetBytes('WAVEfmt '));
    \$bw.Write([UInt32]16); \$bw.Write([UInt16]1); \$bw.Write([UInt16]\$ch);
    \$bw.Write([UInt32]\$sr); \$bw.Write([UInt32](\$sr*\$ch*2)); \$bw.Write([UInt16](\$ch*2)); \$bw.Write([UInt16]16);
    \$bw.Write([Text.Encoding]::ASCII.GetBytes('data')); \$bw.Write([UInt32]\$data);
    \$bw.Write([byte[]]::new(\$data)); \$bw.Flush();
    [IO.File]::WriteAllBytes('$FIXTURE_WIN_DIR\\tone_t3.wav', \$ms.ToArray())
  " || return 1

  # 2. Read-only copies of committed repo fixtures (never modified).
  cp "$REPO_FIXTURES/gapless_reference.wav" "$FIXTURE_DIR/t3_playback.wav" || return 1
  cp "$REPO_FIXTURES/tone_a.mp3" "$FIXTURE_DIR/" || return 1
  cp "$REPO_FIXTURES/tone_b.mp3" "$FIXTURE_DIR/" || return 1
  cp "$REPO_FIXTURES/tagged_unicode.mp3" "$FIXTURE_DIR/" || return 1

  # 3. ffmpeg-generated own-video clip (2 s, 320x240, h264+aac).
  if command -v ffmpeg >/dev/null 2>&1; then
    ffmpeg -y -loglevel error -f lavfi -i "testsrc=size=320x240:rate=12:duration=2" \
      -f lavfi -i "sine=frequency=440:sample_rate=44100:duration=2" \
      -c:v libx264 -pix_fmt yuv420p -c:a aac -shortest "$FIXTURE_DIR/clip_t3.mp4" || return 1
    FFMPEG_OK=1
  else
    FFMPEG_OK=0
    echo "T3: ffmpeg not on PATH — opvid scenarios will be skipped"
  fi
  return 0
}

cleanup_fixtures() {
  if [ -d "$FIXTURE_DIR" ] && [ -f "$FIXTURE_MARKER" ]; then
    rm -rf "$FIXTURE_DIR" && echo "T3: fixtures cleaned ($FIXTURE_DIR)"
  fi
}

# ipc_event CMD ARGS_JSON -> invoke with a live event Channel (the command
# signature REQUIRES one); the raw events land on window.__opT3Events.
# The command name and its argument object travel through the args array.
ipc_event() {
  local cmd="$1" args="$2"
  local pack
  pack=$(node -e 'process.stdout.write(JSON.stringify([{cmd:process.argv[1],args:JSON.parse(process.argv[2])}]))' "$cmd" "$args")
  exec_js_async "try{var id=window.__TAURI_INTERNALS__.transformCallback(function(m){(window.__opT3Events=window.__opT3Events||[]).push(m)});var a=arguments[0].args;a.onEvent='__CHANNEL__:'+id;window.__TAURI_INTERNALS__.invoke(arguments[0].cmd,a).then(function(r){done(JSON.stringify({ok:r}))},function(e){done(JSON.stringify({err:String(e)}))})}catch(e){done(JSON.stringify({err:String(e)}))}" "$pack"
}

# nav_view LABEL -> navigate via the real sidebar button.
nav_view() {
  exec_js_stmt "document.querySelector('nav button[aria-label=$1]').click();return true" >/dev/null
}

# ---- a. ingest the fixture files through the scan/import pipeline ------------
scenario_scan() {
  echo "=== scenario a: fixture ingestion via library_import_files (IPC) ==="
  local paths="[\"$FIXTURE_MDIR/tone_t3.wav\",\"$FIXTURE_MDIR/t3_playback.wav\",\"$FIXTURE_MDIR/tone_a.mp3\",\"$FIXTURE_MDIR/tone_b.mp3\",\"$FIXTURE_MDIR/tagged_unicode.mp3\"]"
  local resp
  resp=$(ipc_event 'library_import_files' "{\"paths\":$paths}")
  assert_contains "a1 library_import_files accepted 5 fixture paths (IPC)" '"ok"' "$resp"

  local status
  if status=$(poll_js "window.__TAURI_INTERNALS__.invoke('library_scan_status').then(function(s){return s.running?false:s}).catch(function(e){return {__err:String(e)}})" 40); then
    ok "a2 import/scan completed (library_scan_status.running=false)"
    assert_eq "a3 ingested all 5 fixture files" "5" \
      "$(printf '%s' "$status" | node -e "let d='';process.stdin.on('data',c=>d+=c).on('end',()=>{process.stdout.write(String(JSON.parse(d).ingested))})")"
    assert_eq "a4 no scan/import error" "null" \
      "$(printf '%s' "$status" | node -e "let d='';process.stdin.on('data',c=>d+=c).on('end',()=>{process.stdout.write(String(JSON.parse(d).error))})")"
  else
    fail "a2 import/scan completed (library_scan_status.running=false)" "timed out; last: $status"
  fi

  # UI reflects the ingest: the panel listens to ITS OWN scan events only,
  # so force a remount (navigate away and back) before reading the rows.
  nav_view Links
  nav_view Library
  local count
  count=$(poll_js "document.querySelector('[data-testid=library-count]')&&document.querySelector('[data-testid=library-count]').textContent.trim()!==''&&document.querySelector('[data-testid=library-count]').textContent.trim()!==arguments[0].placeholder?document.querySelector('[data-testid=library-count]').textContent.trim():false" 20 "[{\"placeholder\":\"…\"}]")
  if [ -n "$count" ] && [ "$count" -ge 5 ] 2>/dev/null; then
    ok "a5 library-count = $count (>= 5) in the UI"
  else
    fail "a5 library-count = (>= 5) in the UI" "got [$count]"
  fi
  local list_text
  list_text=$(exec_js "document.querySelector('[data-testid=track-list]').textContent")
  assert_contains "a6 tagged fixture title 'Spike Tone A' listed" "Spike Tone A" "$list_text"
  assert_contains "a7 unicode-tagged title listed" "Café Ünïcode" "$list_text"
  assert_contains "a8 untagged fallback title (stem) listed" "t3_playback" "$list_text"
  local scan_error
  scan_error=$(exec_js_stmt "var e=document.querySelector('[data-testid=scan-result]');return e?e.textContent:''")
  assert_eq "a9 no scan-error element" "" "$scan_error"

  # Documented behavior: the folder "Scan library" button (path=null over
  # REGISTERED roots) is picker-gated by design; with no registered root it
  # must fail with the controlled message, never scan anything. The
  # controlled message surfaces in the section's generic role=alert line.
  exec_js_stmt "Array.from(document.querySelectorAll('button')).find(function(b){return b.textContent.trim()==='Scan library'}).click();return true" >/dev/null
  poll_js "Array.from(document.querySelectorAll('p[role=alert]')).some(function(p){return p.textContent.indexOf('no library locations configured')>=0})" 12 >/dev/null
  local gate_err
  gate_err=$(exec_js "Array.from(document.querySelectorAll('p[role=alert]')).map(function(p){return p.textContent}).join('|')")
  assert_contains "a10 unregistered-root scan yields the controlled error" "no library locations configured" "$gate_err"
}

# ---- b. real audio playback (player STATE; audibility is owner-only) --------
scenario_audio_playback() {
  echo "=== scenario b: audio playback state (real device; audibility unobservable here) ==="
  nav_view Library
  exec_js_stmt "var b=Array.from(document.querySelectorAll('[data-testid=track-list] button')).find(function(x){return x.getAttribute('aria-label')==='Play t3_playback in context'});return b?(b.click(),true):false" >/dev/null
  local st
  if st=$(poll_js "window.__TAURI_INTERNALS__.invoke('player_status').then(function(s){return s.state==='Playing'?s:false}).catch(function(e){return {__err:String(e)}})" 24); then
    ok "b1 player state reached Playing (real WebView2 IPC)"
    assert_contains "b2 playing track is the fixture" "t3_playback" "$st"
  else
    fail "b1 player state reached Playing (real WebView2 IPC)" "timed out; last: $st"
    return 1
  fi
  local p1 p2
  p1=$(ipc_field 'player_status' '{}' 'r=>r.position_ms')
  sleep 1
  p2=$(ipc_field 'player_status' '{}' 'r=>r.position_ms')
  if [ -n "$p1" ] && [ -n "$p2" ] && [ "$p2" -gt "$p1" ] 2>/dev/null; then
    ok "b3 position advances while playing ($p1 -> $p2 ms)"
  else
    fail "b3 position advances while playing" "$p1 -> $p2"
  fi
  # Pause via the real mini-player control, then assert state.
  if ! click_el '[data-testid=mini-player] button[aria-label=Pause]'; then
    exec_js_stmt "document.querySelector('[data-testid=mini-player] button[aria-label=Pause]').click();return true" >/dev/null
  fi
  sleep 1
  local paused
  paused=$(ipc_field 'player_status' '{}' 'r=>r.state')
  assert_eq "b4 pause via mini-player control" "Paused" "$paused"
  echo "NOTE: the engine opened the default audio output on this machine; whether sound was AUDIBLE cannot be verified by this harness (owner-only)."
}

# ---- c. own video via opvid:// (ffmpeg-generated, runtime fixture) ----------
scenario_own_video() {
  echo "=== scenario c: own video via opvid:// incl. Range seek ==="
  if [ "${FFMPEG_OK:-0}" != "1" ]; then
    skip "c opvid own-video scenarios" "ffmpeg unavailable — no mp4 could be produced; none committed"
    return 1
  fi
  local added
  added=$(ipc_field 'video_add' "{\"path\":\"$FIXTURE_MDIR/clip_t3.mp4\"}" 'r=>r.id')
  if [ -n "$added" ]; then ok "c1 video_add registered the ffmpeg-generated clip (id=$added)"; else
    fail "c1 video_add registered the ffmpeg-generated clip" "$(ipc video_add "{\"path\":\"$FIXTURE_MDIR/clip_t3.mp4\"}")"
    return 1
  fi
  # Navigate: Video view -> "Own videos" tab.
  nav_view Video
  exec_js_stmt "Array.from(document.querySelectorAll('[role=tab]')).find(function(t){return t.textContent.trim()==='Own videos'}).click();return true" >/dev/null
  sleep 1
  local row
  row=$(poll_js "Array.from(document.querySelectorAll('[data-testid=video-files-list] button')).some(function(x){return x.getAttribute('aria-label')==='Play clip_t3'})" 12)
  assert_eq "c2 own-video row rendered" "true" "$row"
  exec_js_stmt "Array.from(document.querySelectorAll('[data-testid=video-files-list] button')).find(function(x){return x.getAttribute('aria-label')==='Play clip_t3'}).click();return true" >/dev/null
  sleep 1
  # The row button only SELECTS the clip (play(row) sets current); start
  # playback explicitly — the same thing the user's play click does.
  exec_js_stmt "var v=document.querySelector('[data-testid=own-video]');return v?(v.play(),true):'gone'" >/dev/null
  local meta
  if meta=$(poll_js "(function(){var v=document.querySelector('[data-testid=own-video]');if(!v){return false}return v.error?{err:v.error.code,net:v.networkState}:(v.readyState>=2?{d:v.duration,rs:v.readyState}:false)})()" 24); then
    assert_eq "c3 <video> loads via opvid:// with no error" "true"       "$(printf '%s' "$meta" | node -e "let d='';process.stdin.on('data',c=>d+=c).on('end',()=>{const o=JSON.parse(d);process.stdout.write(o.err?'false (error code '+o.err+' networkState '+o.net+')':'true')})")"
    local dur
    dur=$(printf '%s' "$meta" | node -e "let d='';process.stdin.on('data',c=>d+=c).on('end',()=>{process.stdout.write(String(JSON.parse(d).d))})")
    if node -e "process.exit(Math.abs(Number('$dur')-2)<0.5?0:1)"; then
      ok "c4 parsed duration ~2 s ($dur s) — mp4 container readable"
    else
      fail "c4 parsed duration ~2 s" "got $dur"
    fi
  else
    fail "c3 <video> loads via opvid:// (readyState>=2)" "timed out; the element never produced data"
    return 1
  fi
  if poll_js "(function(){var v=document.querySelector('[data-testid=own-video]');return v&&!v.paused})()" 12 >/dev/null; then
    ok "c5 own clip is playing (element not paused)"
  else
    fail "c5 own clip is playing (element not paused)" "still paused"
  fi

  # Range seek: PAUSE first (so natural playback cannot explain the jump),
  # then jump to 60% — WebView2 must issue an HTTP Range request against
  # opvid.localhost for the new offset; observable as currentTime at the
  # seek target with no error element.
  exec_js_stmt "var v=document.querySelector('[data-testid=own-video]');v.pause();v.currentTime=v.duration*0.6;return true" >/dev/null
  local seek
  if seek=$(poll_js "(function(){var v=document.querySelector('[data-testid=own-video]');return v.paused&&v.currentTime>=v.duration*0.6-0.05&&!v.error?{t:v.currentTime}:false})()" 16); then
    ok "c6 Range seek while paused: currentTime at ~60% with no video error ($seek)"
  else
    fail "c6 Range seek while paused: currentTime at ~60% with no video error" "timed out"
  fi
  exec_js_stmt "document.querySelector('[data-testid=own-video]').play();return true" >/dev/null
  local err
  err=$(exec_js_stmt "var e=document.querySelector('[data-testid=video-files-error]');return e?e.textContent:''")
  assert_eq "c7 no video-files error element" "" "$err"
}

# ---- d. audio/video mutual exclusion (both directions) ----------------------
scenario_mutual_exclusion() {
  echo "=== scenario d: audio/video mutual exclusion ==="
  if [ "${FFMPEG_OK:-0}" != "1" ]; then
    skip "d mutual exclusion" "requires the ffmpeg-generated mp4 (skipped with c)"
    return 1
  fi
  # 1) local audio playing -> start the own clip -> audio must pause.
  # (The own-video row button only SELECTS the clip; playback is started
  # explicitly below, which is what fires the mutual-exclusion gate.)
  nav_view Library
  exec_js_stmt "Array.from(document.querySelectorAll('[data-testid=track-list] button')).find(function(x){return x.getAttribute('aria-label')==='Play t3_playback in context'}).click();return true" >/dev/null
  if ! poll_js "window.__TAURI_INTERNALS__.invoke('player_status').then(function(s){return s.state==='Playing'}).catch(function(){return false})" 24 >/dev/null; then
    fail "d1 audio started (precondition)" "player did not reach Playing"
    return 1
  fi
  ok "d1 audio started (precondition)"
  nav_view Video
  exec_js_stmt "Array.from(document.querySelectorAll('[role=tab]')).find(function(t){return t.textContent.trim()==='Own videos'}).click();return true" >/dev/null
  sleep 1
  exec_js_stmt "Array.from(document.querySelectorAll('[data-testid=video-files-list] button')).find(function(x){return x.getAttribute('aria-label')==='Play clip_t3'}).click();return true" >/dev/null
  sleep 1
  # Loop the 2 s clip so it cannot END before the later assertions — the
  # gate is then the only possible cause of a pause.
  exec_js_stmt "var v=document.querySelector('[data-testid=own-video]');return v?(v.loop=true,v.play(),true):'gone'" >/dev/null
  local audio_state clip_paused
  audio_state=$(ipc_field 'player_status' '{}' 'r=>r.state')
  # The play() call takes a beat to un-pause the element; poll briefly so
  # a slow start is not misread as an exclusion failure (run-3 flake).
  clip_paused='true'
  local n=0
  until [ "$clip_paused" = "false" ] || [ $n -ge 10 ]; do
    sleep 0.5
    clip_paused=$(exec_js_stmt "var v=document.querySelector('[data-testid=own-video]');return v?String(v.paused):'gone'")
    n=$((n+1))
  done
  assert_eq "d2 starting the clip PAUSED local audio" "Paused" "$audio_state"
  assert_eq "d3 own clip playing after start" "false" "$clip_paused"

  # 2) clip playing -> start local audio again -> clip must pause.
  # Staying on the Video view: navigating away unmounts the own-videos
  # block and clears its local selection, so the element would be gone
  # by design and the exclusion could not be observed. player_play
  # resumes the paused engine track from here.
  exec_js_stmt "window.__TAURI_INTERNALS__.invoke('player_play').then(function(){return true},function(e){return 'ERR:'+String(e)});return true" >/dev/null
  sleep 2
  clip_paused=$(exec_js_stmt "var v=document.querySelector('[data-testid=own-video]');return v?String(v.paused):'gone'")
  assert_eq "d4 starting local audio PAUSED the own clip" "true" "$clip_paused"
  local audio_state2
  audio_state2=$(ipc_field 'player_status' '{}' 'r=>r.state')
  assert_eq "d5 local audio playing after restart" "Playing" "$audio_state2"
  # Leave audio paused and stop the looping clip so the dock scenarios
  # start from a quiet engine.
  exec_js_stmt "var v=document.querySelector('[data-testid=own-video]');if(v){v.loop=false;v.pause()}window.__TAURI_INTERNALS__.invoke('player_pause');return true" >/dev/null
}

# ---- e. dock/undock layout rects --------------------------------------------
# Uses a saved LINK selection to mount the dock (layout machinery only).
# The YouTube iframe may load live content — playback itself is never
# asserted here (owner-only).
scenario_dock_layout() {
  echo "=== scenario e: dock/undock layout rects ==="
  local link_id
  link_id=$(ipc_field 'link_list' '{}' 'r=>r.length?r[0].id:""')
  if [ -z "$link_id" ]; then
    link_id=$(ipc_field 'link_add' '{"url":"https://www.youtube.com/watch?v=oAVhUAaVCVQ","title":"T3 dock link"}' 'r=>r.id')
  fi
  if [ -z "$link_id" ]; then
    fail "e1 dock selection source link" "could not obtain a link id"
    return 1
  fi
  nav_view Links
  exec_js_stmt "var b=Array.from(document.querySelectorAll('button')).find(function(x){return (x.getAttribute('aria-label')||'').indexOf('in the app')>=0});return b?(b.click(),true):false" >/dev/null
  sleep 1
  local dock
  if dock=$(poll_js "(function(){var d=document.querySelector('[data-testid=video-dock]');return d?d.getBoundingClientRect():false})()" 12); then
    ok "e1 dock mounted for a link selection"
  else
    fail "e1 dock mounted for a link selection" "no [data-testid=video-dock]"
    return 1
  fi
  # FULL mode: dock overlays the video frame slot.
  local overlay
  overlay=$(exec_js_stmt "var f=document.querySelector('[data-testid=video-frame]');return f?f.getBoundingClientRect():null")
  assert_eq "e2 full mode dock overlays the frame slot" "true" \
    "$(node -e "const d=JSON.parse(process.argv[1]);const f=process.argv[2]==='null'?null:JSON.parse(process.argv[2]);if(!f){console.log('no frame');process.exit(0)};console.log(d.left<=f.left+1&&d.right>=f.right-1&&d.top<=f.top+1&&d.bottom>=f.bottom-1?'true':'false')" "$dock" "$overlay")"
  assert_eq "e3 full mode dock does not intersect the transport bar" "true" \
    "$(bar_intersection "[data-testid=video-dock]")"
  # Switch to MINI (dock) mode via the real panel button.
  exec_js_stmt "var b=Array.from(document.querySelectorAll('button')).find(function(x){return x.textContent.trim()==='Dock player'});return b?(b.click(),true):false" >/dev/null
  sleep 1
  local mini_geo bar_top
  mini_geo=$(exec_js_stmt "return document.querySelector('[data-testid=video-dock]').getBoundingClientRect()")
  bar_top=$(exec_js_stmt "return document.querySelector('[data-testid=mini-player]').getBoundingClientRect().top")
  local w h
  w=$(node -e "console.log(Math.round(JSON.parse(process.argv[1]).width))" "$mini_geo")
  h=$(node -e "console.log(Math.round(JSON.parse(process.argv[1]).height))" "$mini_geo")
  if [ "$w" = "320" ] && [ "$h" -ge 200 ] 2>/dev/null; then
    ok "e4 mini dock: 320 wide, height $h >= the 200 compliance floor (floor applies to the player; the container adds the chrome row)"
  else
    fail "e4 mini dock: 320 wide, height >= 200" "got ${w}x${h}"
  fi
  assert_eq "e5 mini dock bottom sits at/above the transport-bar top (64px clearance)" "true" \
    "$(node -e "const d=JSON.parse(process.argv[1]);console.log(d.bottom<=Number(process.argv[2])+1?'true':'bottom='+d.bottom+' barTop='+process.argv[2])" "$mini_geo" "$bar_top")"
  assert_eq "e6 mini dock does not intersect the transport bar" "true" \
    "$(bar_intersection "[data-testid=video-dock]")"
  # Navigate away -> auto-dock keeps the player.
  nav_view Library
  sleep 1
  local still
  still=$(exec_js_stmt "var d=document.querySelector('[data-testid=video-dock]');return d?{w:Math.round(d.getBoundingClientRect().width),h:Math.round(d.getBoundingClientRect().height)}:'gone'")
  assert_contains "e7 leaving the view auto-docks (player survives)" '"w":320' "$still"
  assert_eq "e8 auto-docked dock does not intersect the transport bar" "true" \
    "$(bar_intersection "[data-testid=video-dock]")"
  # Close the player so later runs start clean.
  nav_view Video
  exec_js_stmt "var b=Array.from(document.querySelectorAll('button')).find(function(x){return x.textContent.trim()==='Close player'});return b?(b.click(),true):false" >/dev/null
  sleep 1
  assert_eq "e9 close removes the dock" "null" \
    "$(exec_js_stmt "return String(document.querySelector('[data-testid=video-dock]'))")"
}

# bar_intersection SELECTOR -> "true" when the element's rect does NOT
# intersect the transport bar ([data-testid=mini-player]); "false"
# otherwise; "n/a" when either element is missing.
bar_intersection() {
  exec_js_stmt "var d=document.querySelector('$1'),b=document.querySelector('[data-testid=mini-player]');if(!d||!b){return 'n/a'}var r=d.getBoundingClientRect(),t=b.getBoundingClientRect();var sep=(r.bottom<=t.top+1)||(r.top>=t.bottom-1)||(r.right<=t.left+1)||(r.left>=t.right-1);return sep"
}

# ---- f. IPC smoke beyond ready ----------------------------------------------
scenario_ipc() {
  echo "=== scenario f: IPC beyond ready ==="
  local url="https://www.youtube.com/watch?v=oAVhUAaVCVQ"
  local link_id
  link_id=$(ipc_field 'link_add' "{\"url\":$(json_str "$url"),\"title\":\"T3 IPC link\"}" 'r=>r.id')
  if [ -n "$link_id" ]; then
    ok "f1 link_add via IPC (id=$link_id)"
  else
    fail "f1 link_add via IPC" "$(ipc link_add "{\"url\":$(json_str "$url"),\"title\":\"T3 IPC link\"}")"
    return 1
  fi
  local vid
  vid=$(ipc_field 'link_video_id' "{\"id\":$link_id}" 'r=>r')
  assert_eq "f2 link_video_id returns the validated 11-char id" "oAVhUAaVCVQ" "$vid"
  local bad
  bad=$(ipc link_video_id '{"id":424242}')
  assert_contains "f3 link_video_id rejects an unknown row" '"err"' "$bad"
  local locations
  locations=$(ipc_field 'list_library_locations' '{}' 'r=>r.length')
  assert_eq "f4 list_library_locations shows 0 registered roots (picker-gated by design)" "0" "$locations"
  local rows
  rows=$(ipc_field 'link_list' '{}' 'r=>r.map(function(l){return l.title}).join(";")')
  assert_contains "f5 link_list renders the added link" "T3 IPC link" "$rows"
}

# ---- run all ----------------------------------------------------------------
run_extended_scenarios() {
  if prepare_fixtures; then
    scenario_scan
    scenario_audio_playback
    scenario_own_video
    scenario_mutual_exclusion
    scenario_ipc
    scenario_dock_layout
    cleanup_fixtures
  else
    fail "fixture preparation" "fixture dir could not be prepared (marker-guarded refusal or generation error)"
  fi
}
