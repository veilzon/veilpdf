#!/usr/bin/env bash
# Run under xvfb-run with a window manager (openbox) to verify that VeilPDF
# draws its own client-side headerbar/titlebar and to capture CI screenshots.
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

  local hints
  hints="$(xprop -id "$win" _MOTIF_WM_HINTS 2>/dev/null | tr -d ' ' || true)"
  # GTK CSD windows ask the WM for no decorations: flags=0x3, functions=0x1,
  # decorations=0x0 (the third MotifWmHints field).
  case "$hints" in
    *"=0x3,0x1,0x0,"*) ;;
    *)
      echo "FAIL: window does not request client-side decorations: $hints" | tee -a "$LOG" >&2
      exit 1
      ;;
  esac

  local extents top_extent
  extents="$(xprop -id "$win" _NET_FRAME_EXTENTS 2>/dev/null || true)"
  echo "$extents" | tee -a "$LOG"
  top_extent="$(echo "$extents" | sed -E 's/.*= *([0-9, ]+).*/\1/' | tr ',' '\n' | tr -d ' ' | sed -n '3p')"
  top_extent="${top_extent:-0}"
  if [ "$top_extent" -ge 5 ]; then
    echo "FAIL: window manager added a separate titlebar frame (top extent ${top_extent}px): $extents" | tee -a "$LOG" >&2
    exit 1
  fi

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

  kill "$APP_PID" 2>/dev/null || true
  wait "$APP_PID" 2>/dev/null || true
  APP_PID=""
  sleep 0.5
}

run_app viewer tests/fixtures/sample.pdf
run_app welcome

echo "SCREENSHOT_TEST_OK" | tee -a "$LOG"
