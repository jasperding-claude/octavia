#!/usr/bin/env bash
# Data collection for the phase 1 gate soak test (docs/phase1-field-runbook.md).
#
#   soak.sh monitor <out-dir> [interval-s]   record `octavia status`, disk and
#                                            systemd state every interval (default 10 s)
#   soak.sh mark <out-dir> <label> <start|end|point>
#                                            record a disturbance time stamp
#   soak.sh collect <out-dir> <from> <to> <point>...
#                                            export history (one file per point and hour)
#                                            and events for the report
#
# Run as root (or as a user that can read <data-dir>/admin.token).
# Environment: OCTAVIA (CLI path, default `octavia`), OCTAVIA_DATA
# (default /var/lib/octavia), OCTAVIA_UNIT (systemd unit, default octavia).
set -u
OCTAVIA=${OCTAVIA:-octavia}
DATA=${OCTAVIA_DATA:-/var/lib/octavia}
UNIT=${OCTAVIA_UNIT:-octavia}

cli() { "$OCTAVIA" --data-dir "$DATA" --json "$@"; }

usage() { sed -n '2,15p' "$0" >&2; exit 2; }

monitor() {
  local out=${1:?out dir} interval=${2:-10}
  mkdir -p "$out"
  echo "monitoring every ${interval}s into $out/monitor.jsonl (Ctrl-C to stop)" >&2
  while true; do
    local t st du free pid restarts
    t=$(date +%s)
    # Status JSON never contains raw newlines inside strings, so joining lines is safe.
    st=$(cli status 2>>"$out/monitor-errors.log" | tr -d '\n') || st=""
    [ -n "$st" ] || st=null
    du=$(du -sb "$DATA" 2>/dev/null | cut -f1)
    free=$(df -B1 --output=avail "$DATA" 2>/dev/null | tail -1 | tr -d ' ')
    pid=""; restarts=""
    if command -v systemctl >/dev/null 2>&1; then
      pid=$(systemctl show "$UNIT" -p MainPID --value 2>/dev/null)
      restarts=$(systemctl show "$UNIT" -p NRestarts --value 2>/dev/null)
    fi
    printf '{"t":%s,"du":%s,"free":%s,"mainPid":"%s","nRestarts":"%s","status":%s}\n' \
      "$t" "${du:-null}" "${free:-null}" "$pid" "$restarts" "$st" >>"$out/monitor.jsonl"
    sleep "$interval"
  done
}

mark() {
  local out=${1:?out dir} label=${2:?label} phase=${3:?start, end or point}
  case "$phase" in start | end | point) ;; *) usage ;; esac
  mkdir -p "$out"
  printf '{"t":%s,"label":"%s","phase":"%s"}\n' "$(date +%s)" "$label" "$phase" >>"$out/marks.jsonl"
  echo "marked $label $phase at $(date -u +%FT%TZ)"
}

collect() {
  local out=${1:?out dir} from=${2:?from, unix seconds} to=${3:?to, unix seconds}
  shift 3
  [ "$#" -gt 0 ] || usage
  mkdir -p "$out/history"
  local p h start end iso_s iso_e
  for p in "$@"; do
    for ((h = from; h < to; h += 3600)); do
      start=$h; end=$((h + 3600 < to ? h + 3600 : to))
      iso_s=$(date -u -d "@$start" +%FT%TZ); iso_e=$(date -u -d "@$end" +%FT%TZ)
      cli history "$p" --from "$iso_s" --to "$iso_e" >"$out/history/$p.$start.json" ||
        echo "history $p $iso_s failed" >&2
    done
    echo "exported $p" >&2
  done
  cli events --from "$(date -u -d "@$from" +%FT%TZ)" --to "$(date -u -d "@$to" +%FT%TZ)" \
    --limit 1000000 >"$out/events.json" || echo "events export failed" >&2
  cli config history >"$out/config-history.json" || true
  echo "collected into $out" >&2
}

case "${1:-}" in
  monitor) shift; monitor "$@" ;;
  mark) shift; mark "$@" ;;
  collect) shift; collect "$@" ;;
  *) usage ;;
esac
