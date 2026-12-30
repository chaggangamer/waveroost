#!/usr/bin/env bash
# Shared helpers for the T3 real-WebView2 WebDriver scenarios (sourced by
# webdriver-smoke.sh and webdriver-persistence.sh). Raw WebDriver HTTP over
# curl; JSON bodies built with node (present in this repo's toolchain; no
# new dependency). Requires: DRIVER_PORT set and a live tauri-driver;
# SESSION_ID set for the per-session helpers.
set -u

# ---- assertion ledger (re-sourcing does NOT reset the counts) ---------------
if [ -z "${LEDGER_READY:-}" ]; then
  PASS_COUNT=0
  FAIL_COUNT=0
  SKIP_COUNT=0
  FAILED_NAMES=""
  SKIPPED_NAMES=""
  LEDGER_READY=1
fi

ok() { PASS_COUNT=$((PASS_COUNT + 1)); echo "PASS: $1"; }
fail() {
  FAIL_COUNT=$((FAIL_COUNT + 1))
  FAILED_NAMES="$FAILED_NAMES|$1"
  echo "FAIL: $1 — ${2:-no detail}"
}
skip() {
  SKIP_COUNT=$((SKIP_COUNT + 1))
  SKIPPED_NAMES="$SKIPPED_NAMES|$1"
  echo "SKIP: $1 — ${2:-no reason given}"
}
assert_eq() { # name expected actual
  if [ "$3" = "$2" ]; then ok "$1"; else fail "$1" "expected [$2] got [$3]"; fi
}
assert_contains() { # name haystack needle
  case "$3" in *"$2"*) ok "$1" ;; *) fail "$1" "[$3] does not contain [$2]" ;; esac
}
assert_not_contains() { # name haystack needle
  case "$3" in *"$2"*) fail "$1" "[$3] unexpectedly contains [$2]" ;; *) ok "$1" ;; esac
}

# ---- JSON helpers (node; no jq dependency) ----------------------------------
# json_str VALUE -> prints VALUE as a JSON string literal.
json_str() { node -e 'process.stdout.write(JSON.stringify(process.argv[1]))' "$1"; }

# wd_value BODY -> prints body.value normalized for shell comparison:
# strings UNQUOTED (raw text), numbers/booleans bare, null/undefined as
# their names, objects/arrays as compact JSON. "" on parse failure.
wd_value() {
  printf '%s' "$1" | node -e "let d='';process.stdin.on('data',c=>d+=c).on('end',()=>{try{const v=JSON.parse(d).value;if(typeof v==='string'){process.stdout.write(v)}else if(v===undefined){process.stdout.write('undefined')}else if(v===null){process.stdout.write('null')}else{process.stdout.write(JSON.stringify(v))}}catch{process.stdout.write('')}})"
}

# wd_post PATH JSON_BODY -> response body. wd_get PATH -> response body.
wd_post() { curl -s -X POST "http://127.0.0.1:$DRIVER_PORT$1" -H "Content-Type: application/json" -d "$2"; }
wd_get() { curl -s "http://127.0.0.1:$DRIVER_PORT$1"; }

# ---- element helpers --------------------------------------------------------
# find_el CSS -> element reference id or "" (does not fail the ledger).
find_el() {
  local resp
  resp=$(wd_post "/session/$SESSION_ID/element" "{\"using\":\"css selector\",\"value\":$(json_str "$1")}")
  printf '%s' "$resp" | node -e "let d='';process.stdin.on('data',c=>d+=c).on('end',()=>{try{const v=JSON.parse(d).value;const k=Object.keys(v).find(k=>k.startsWith('element-'));process.stdout.write(k?v[k]:'')}catch{process.stdout.write('')}})"
}

# click_el CSS -> WebDriver click on the first matching element; 0 on success.
click_el() {
  local id
  id=$(find_el "$1")
  if [ -z "$id" ]; then return 1; fi
  wd_post "/session/$SESSION_ID/element/$id/click" '{}' >/dev/null
}

# ---- script execution -------------------------------------------------------
# DRIVER TRANSPORT CONSTRAINTS (found empirically against msedgedriver
# 158/WebView2 159): (1) ANY non-ASCII byte in the POST body is rejected
# ("invalid argument: missing command parameters") — every body must be
# pure ASCII, so non-ASCII JS text is written as \uXXXX escapes and
# dynamic values travel through the W3C args array; (2) escaped double
# quotes inside the script field are fragile at the driver's script
# parser — dynamic payloads must NEVER be embedded in the script string;
# they go through arguments[0] instead.
#
# ascii_body SCRIPT ARGS_JSON -> pure-ASCII JSON body (node-built).
ascii_body() {
  node -e '
    const esc = (s) => s.replace(/[\u0080-\uFFFF]/g, (c) => "\\u" + c.charCodeAt(0).toString(16).padStart(4, "0"));
    let args = [];
    try { args = JSON.parse(process.argv[2] || "[]"); } catch (e) { args = []; }
    process.stdout.write(esc(JSON.stringify({ script: process.argv[1], args: args })));
  ' "$1" "${2:-[]}"
}

# When T3_DEBUG_BODY is set, every execute body is appended to
# %TEMP%\op-t3-bodies.log (diagnostics for driver-level script failures).
dbg_body() {
  if [ -n "${T3_DEBUG_BODY:-}" ]; then
    printf '%s\n' "$1" >> "$(cygpath -u "$TEMP")/op-t3-bodies.log"
  fi
}

# exec_js JS_EXPRESSION [ARGS_JSON] -> response value of a SYNC script.
# The expression must be a single EXPRESSION (not statements) and must
# contain no non-ASCII characters (use arguments[N] for dynamic text).
exec_js() {
  local body
  body=$(ascii_body "return ($1)" "${2:-[]}")
  dbg_body "$body"
  wd_value "$(wd_post "/session/$SESSION_ID/execute/sync" "$body")"
}

# exec_js_stmt JS_STATEMENTS [ARGS_JSON] -> response value of a SYNC
# script wrapping the statements in an IIFE; the statements must end with
# `return X` and contain no non-ASCII characters.
exec_js_stmt() {
  local body
  body=$(ascii_body "return (function(){$1})()" "${2:-[]}")
  dbg_body "$body"
  wd_value "$(wd_post "/session/$SESSION_ID/execute/sync" "$body")"
}

# exec_js_async JS_STATEMENTS [ARGS_JSON] -> response value of an ASYNC
# script (done(result) terminates it). Statements must contain no
# non-ASCII characters; dynamic values go through arguments[0..n].
exec_js_async() {
  local body
  body=$(ascii_body "var done=arguments[arguments.length-1];$1" "${2:-[]}")
  dbg_body "$body"
  wd_value "$(wd_post "/session/$SESSION_ID/execute/async" "$body")"
}

# ipc CMD [ARGS_JSON] -> stringified JSON of {ok:...} or {err:"..."}.
# Calls the real Tauri IPC from inside the WebView2 page context via
# __TAURI_INTERNALS__ (the same entry @tauri-apps/api uses). The command
# name and its argument object travel through the args array — the script
# field stays free of embedded payloads.
ipc() {
  local cmd="$1" args="${2-}"
  [ -n "$args" ] || args='{}'
  local pack
  pack=$(node -e 'process.stdout.write(JSON.stringify([{cmd:process.argv[1],args:JSON.parse(process.argv[2])}]))' "$cmd" "$args")
  exec_js_async "try{window.__TAURI_INTERNALS__.invoke(arguments[0].cmd,arguments[0].args).then(function(r){done(JSON.stringify({ok:r}))},function(e){done(JSON.stringify({err:String(e)}))})}catch(e){done(JSON.stringify({err:String(e)}))}" "$pack"
}

# ipc_field CMD ARGS JSONPATH_EXPR -> raw value of field via node lookup,
# "" when the call errored. JSONPATH_EXPR is a JS arrow over the result.
ipc_field() {
  local raw
  local _args="${2-}"
  [ -n "$_args" ] || _args='{}'
  raw=$(ipc "$1" "$_args")
  printf '%s' "$raw" | node -e "let d='';process.stdin.on('data',c=>d+=c).on('end',()=>{try{let o=JSON.parse(d);if(typeof o==='string'){o=JSON.parse(o)}if(o.err){process.stdout.write('')}else{const f=(${3:-r=>r})(o.ok);process.stdout.write(f===undefined||f===null?'':(typeof f==='object'?JSON.stringify(f):String(f)))}}catch{process.stdout.write('')}})"
}

# poll_js JS_EXPRESSION [TRIES] [ARGS_JSON] -> value once truthy; "" on
# timeout. One poll every 0.5 s (40 tries = 20 s). Truthy = not "",
# false, null, undefined, and no "__err" key.
poll_js() {
  local expr="$1" tries="${2:-40}" args="${3:-[]}" n=0 v
  while [ "$n" -lt "$tries" ]; do
    v=$(exec_js "$expr" "$args")
    case "$v" in
      "" | "false" | "null" | "undefined" | *'"__err"'*) sleep 0.5 ;;
      *) printf '%s' "$v"; return 0 ;;
    esac
    n=$((n + 1))
  done
  return 1
}

# set_timeouts -> defensive session timeouts (some drivers default script
# timeout to 0, which would break execute/async immediately).
set_timeouts() {
  wd_post "/session/$SESSION_ID/timeouts" '{"script":15000,"pageLoad":60000,"implicit":5000}' >/dev/null
}
