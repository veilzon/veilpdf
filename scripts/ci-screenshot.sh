#!/usr/bin/env bash
# Run under xvfb-run with a window manager (openbox) to verify that VeilPDF's
# window closes through the window manager and to capture CI screenshots.
# A separate WM titlebar (with the native close button) is expected on X11.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

OUT_DIR="target/screenshots"
LOG="target/screenshot-test.txt"
mkdir -p "$OUT_DIR"
: > "$LOG"

TMP="$(mktemp -d)"
APP_PID=""
WM_PID=""
cleanup() {
  if [ -n "$APP_PID" ]; then
    kill "$APP_PID" 2>/dev/null || true
    wait "$APP_PID" 2>/dev/null || true
  fi
  if [ -n "$WM_PID" ]; then
    kill "$WM_PID" 2>/dev/null || true
    wait "$WM_PID" 2>/dev/null || true
  fi
  rm -rf "$TMP"
}
trap cleanup EXIT

[ -x target/release/veilpdf ] || { echo "FAIL: release binary missing" >&2; exit 1; }
command -v openbox >/dev/null || { echo "FAIL: openbox missing" >&2; exit 1; }
command -v xdotool >/dev/null || { echo "FAIL: xdotool missing" >&2; exit 1; }
command -v import >/dev/null || { echo "FAIL: ImageMagick import missing" >&2; exit 1; }

openbox --sm-disable >"$TMP/openbox.log" 2>&1 &
WM_PID=$!
sleep 1

run_app() {
  local name="$1"
  local pdf="${2:-}"
  local cfg="$TMP/${name}-cfg"
  local data="$TMP/${name}-data"
  mkdir -p "$cfg" "$data"

  # Isolate portal/dconf state so the run is deterministic in CI.
  if [ -n "$pdf" ]; then
    env GDK_BACKEND=x11 GSK_RENDERER=cairo GTK_A11Y=none NO_AT_BRIDGE=1 \
      ADW_DEBUG_COLOR_SCHEME=prefer-light VEILPDF_DISABLE_UPDATE_CHECK=1 \
      XDG_CONFIG_HOME="$cfg" XDG_DATA_HOME="$data" \
      ./target/release/veilpdf "$pdf" >"$TMP/${name}-app.log" 2>&1 &
  else
    env GDK_BACKEND=x11 GSK_RENDERER=cairo GTK_A11Y=none NO_AT_BRIDGE=1 \
      ADW_DEBUG_COLOR_SCHEME=prefer-light VEILPDF_DISABLE_UPDATE_CHECK=1 \
      XDG_CONFIG_HOME="$cfg" XDG_DATA_HOME="$data" \
      ./target/release/veilpdf >"$TMP/${name}-app.log" 2>&1 &
  fi
  APP_PID=$!

  local win=""
  for _ in $(seq 1 80); do
    win="$(xdotool search --onlyvisible --class veilpdf 2>/dev/null | head -1 || true)"
    if [ -n "$win" ]; then
      break
    fi
    sleep 0.25
  done
  if [ -z "$win" ]; then
    echo "FAIL: VeilPDF window not found for $name" | tee -a "$LOG" >&2
    cat "$TMP/${name}-app.log" >&2 || true
    exit 1
  fi

  # Let the document render (viewer) or the welcome page settle.
  sleep 3

  echo "=== $name (window $win) ===" | tee -a "$LOG"
  xprop -id "$win" WM_CLASS WM_NAME _NET_WM_NAME _MOTIF_WM_HINTS _NET_FRAME_EXTENTS | tee -a "$LOG"

  import -display "$DISPLAY" -window root "$OUT_DIR/${name}.png"
  identify "$OUT_DIR/${name}.png" | tee -a "$LOG"
  local bytes
  bytes=$(stat -c%s "$OUT_DIR/${name}.png")
  echo "screenshot bytes: $bytes" | tee -a "$LOG"
  if [ "$bytes" -lt 20000 ]; then
    echo "FAIL: screenshot for $name looks empty" | tee -a "$LOG" >&2
    exit 1
  fi

  if [ "$name" = "viewer" ]; then
    local synced_icon="$data/icons/hicolor/256x256/apps/io.github.veilzon.VeilPdf.png"
    if ! cmp -s "$synced_icon" data/icons/io.github.veilzon.VeilPdf-256.png; then
      echo "FAIL: startup icon sync did not update $synced_icon" | tee -a "$LOG" >&2
      exit 1
    fi
    echo "user icon sync verified: $synced_icon" | tee -a "$LOG"
  fi

  # Closing through the window manager must really exit VeilPDF (this is the
  # same WM_DELETE_WINDOW path used by the native X11 titlebar close button).
  if ! xdotool windowactivate --sync "$win" 2>/dev/null; then
    xdotool windowfocus "$win" 2>/dev/null || true
  fi
  xdotool key --clearmodifiers alt+F4
  local closed=0
  for _ in $(seq 1 40); do
    if ! kill -0 "$APP_PID" 2>/dev/null; then
      closed=1
      break
    fi
    sleep 0.25
  done
  if [ "$closed" -ne 1 ]; then
    echo "FAIL: window did not close via WM close request (Alt+F4) for $name" | tee -a "$LOG" >&2
    kill "$APP_PID" 2>/dev/null || true
    wait "$APP_PID" 2>/dev/null || true
    APP_PID=""
    exit 1
  fi
  echo "window closed via WM close request: $name" | tee -a "$LOG"
  wait "$APP_PID" 2>/dev/null || true
  APP_PID=""
  sleep 0.5
}

run_app viewer tests/fixtures/sample.pdf
run_app welcome

echo "SCREENSHOT_TEST_OK" | tee -a "$LOG"
