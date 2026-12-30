# shellcheck shell=bash
# 现场测试脚本的公共函数（docs/phase1-field-runbook.md）。由各用例脚本 source，不单独运行。
#
# 约定：
#   - 每个脚本第一个动作是 field_init <用例> "$@"：解析 --env、读取配置、打开日志、写日志头。
#   - 日志写到 ${FIELD_LOG_DIR:-<脚本目录>/logs}/<用例>-<主机名>-<UTC 时间>.log，终端同时显示。
#   - step 记录一个操作，check 记录一项判定，ask 向人提问（非交互时记为「需人工核对」）。
#   - field_finish 打印汇总和 RESULT: PASS|FAIL|INCOMPLETE，退出码 0 / 1 / 2。
#   - 测试完只保留要发回的文件（日志，以及 keep 登记的文件）：临时文件放在 $FIELD_WORK，
#     跨重启的状态放在 state_dir 给出的目录，结束时都会删掉。
# 这个文件也会在 macOS 自带的 bash 3.2 上运行（push.sh、m7-08.sh、soak-report.sh），
# 所以不用 mapfile、关联数组、${var,,}；变量后面紧跟中文时写成 ${var}。

FIELD_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
FIELD_VERSION=1
# 脚本会写到的系统位置。自测（selftest.sh）把它们指到临时目录，正式运行不用设
SYSTEMD_DIR="${FIELD_SYSTEMD_DIR:-/etc/systemd/system}"
FIELD_STATE_ROOT="${FIELD_STATE_ROOT:-/var/lib/octavia-field}"
BIN_DIR="${FIELD_BIN_DIR:-/usr/local/bin}"
MOSQUITTO_CONF_DIR="${FIELD_MOSQUITTO_CONF_DIR:-/etc/mosquitto/conf.d}"
CHECK_NAMES=()
CHECK_RESULTS=()
MANUAL_PENDING=0
CLEANUPS=()
KEEP=()
FIELD_WORK=""

say() { printf '%s\n' "$*"; }
ts() { date -u +%Y-%m-%dT%H:%M:%SZ; }
now() { date +%s; }
die() {
  say "错误：$*" >&2
  exit 1
}

# 用法提示：各脚本在 field_init 之前定义 usage()。
field_parse_args() {
  FIELD_ENV="${FIELD_ENV:-$FIELD_DIR/field.env}"
  FIELD_ARGS=()
  while [ $# -gt 0 ]; do
    case "$1" in
      --env)
        FIELD_ENV="$2"
        shift 2
        ;;
      --env=*)
        FIELD_ENV="${1#--env=}"
        shift
        ;;
      -h | --help)
        if command -v usage >/dev/null 2>&1; then usage; fi
        exit 0
        ;;
      *)
        FIELD_ARGS+=("$1")
        shift
        ;;
    esac
  done
}

load_env() {
  [ -f "$FIELD_ENV" ] || die "找不到配置文件 ${FIELD_ENV}。先复制 tools/field/field.env.example 为 tools/field/field.env 并填好。"
  # 导出全部配置项，fieldtool.py 从环境变量读取
  set -a
  # shellcheck disable=SC1090
  . "$FIELD_ENV"
  set +a
}

# require_keys KEY...：缺哪个就列出来并退出。
require_keys() {
  local missing="" k v
  for k in "$@"; do
    eval "v=\${$k:-}"
    [ -n "$v" ] || missing="$missing $k"
  done
  [ -z "$missing" ] || die "配置文件 ${FIELD_ENV} 里缺少：${missing}（说明见 field.env.example）"
}

# 需要 root 的脚本调用：不是 root 时用 sudo 重新执行自己，保留配置文件和日志位置。
need_root() {
  [ "$(id -u)" -eq 0 ] && return 0
  say "这一步需要 root 权限，用 sudo 重新运行……"
  exec sudo FIELD_ENV="$FIELD_ENV" FIELD_LOG="${FIELD_LOG:-}" FIELD_LOG_DIR="${FIELD_LOG_DIR:-}" \
    FIELD_NONINTERACTIVE="${FIELD_NONINTERACTIVE:-}" PATH="$PATH" bash "$0" "$@"
}

mask_env() {
  [ -f "$FIELD_ENV" ] || return 0
  sed -E -e '/^[[:space:]]*(#|$)/d' \
    -e 's/^([A-Za-z0-9_]*(PASSWORD|TOKEN|SECRET|PASS)[A-Za-z0-9_]*)=.*/\1=******/' "$FIELD_ENV"
}

field_header() {
  local commit="unknown"
  if git -C "$FIELD_DIR" rev-parse --short HEAD >/dev/null 2>&1; then
    commit=$(git -C "$FIELD_DIR" rev-parse --short HEAD)
  elif [ -f "$FIELD_DIR/VERSION" ]; then
    commit=$(cat "$FIELD_DIR/VERSION")
  fi
  say "================ Octavia 现场测试 ================"
  say "case: $FIELD_CASE"
  say "script: $(basename "$0") v$FIELD_VERSION (commit $commit)"
  say "time: $(ts)"
  say "host: $(hostname)"
  say "uname: $(uname -a)"
  if [ -f /etc/os-release ]; then
    say "os: $(. /etc/os-release && echo "${PRETTY_NAME:-unknown}")"
  elif command -v sw_vers >/dev/null 2>&1; then
    say "os: macOS $(sw_vers -productVersion)"
  fi
  if [ -r /proc/cpuinfo ]; then
    say "cpu: $(grep -m1 'model name' /proc/cpuinfo | cut -d: -f2- | sed 's/^ //') x $(grep -c ^processor /proc/cpuinfo)"
    say "memory: $(awk '/MemTotal/ {printf "%.1f GB", $2/1048576}' /proc/meminfo)"
  fi
  say "disk: $(df -h / 2>/dev/null | tail -1)"
  if command -v "${OCTAVIA:-octavia}" >/dev/null 2>&1; then
    say "octavia: $("${OCTAVIA:-octavia}" --version 2>/dev/null || echo unknown)"
  fi
  say "env file: $FIELD_ENV"
  say "---- config (secrets masked) ----"
  mask_env
  say "=================================================="
}

# field_init <用例> "$@"
field_init() {
  FIELD_CASE="$1"
  shift
  field_parse_args "$@"
  load_env
  if [ -z "${FIELD_LOG:-}" ]; then
    FIELD_LOG_DIR="${FIELD_LOG_DIR:-$FIELD_DIR/logs}"
    mkdir -p "$FIELD_LOG_DIR" 2>/dev/null
    # 之前用 sudo 跑过的话日志目录属于 root：提示用 sudo，而不是悄悄丢掉日志
    [ -w "$FIELD_LOG_DIR" ] || die "日志目录 $FIELD_LOG_DIR 不可写，请用 sudo 运行"
    FIELD_LOG="$FIELD_LOG_DIR/$FIELD_CASE-$(hostname)-$(date -u +%Y%m%d-%H%M%S).log"
    FIELD_NEW_LOG=1
  else
    mkdir -p "$(dirname "$FIELD_LOG")"
    FIELD_NEW_LOG=0
  fi
  export FIELD_LOG FIELD_ENV
  exec > >(tee -a "$FIELD_LOG") 2>&1
  if [ "$FIELD_NEW_LOG" = 1 ]; then
    field_header
  else
    say ""
    say "================ 继续：$FIELD_CASE（$(ts)） ================"
  fi
  say "日志文件：$FIELD_LOG"
  FIELD_WORK=$(mktemp -d "${TMPDIR:-/tmp}/octavia-field-$FIELD_CASE.XXXXXX")
  trap field_on_exit EXIT
  trap 'say "收到中断，清理后退出。"; exit 130' INT TERM
}

interactive() {
  [ -z "${FIELD_NONINTERACTIVE:-}" ] && [ -t 0 ]
}

# 退出时按登记的倒序执行清理命令。
on_cleanup() { CLEANUPS+=("$*"); }
run_cleanups() {
  local i
  i=${#CLEANUPS[@]}
  while [ "$i" -gt 0 ]; do
    i=$((i - 1))
    say "[cleanup] ${CLEANUPS[$i]}"
    eval "${CLEANUPS[$i]}" || say "[cleanup] 失败：${CLEANUPS[$i]}"
  done
  CLEANUPS=()
  if [ -n "$FIELD_WORK" ] && [ -d "$FIELD_WORK" ]; then
    rm -rf "$FIELD_WORK"
  fi
}
field_on_exit() {
  local code=$?
  run_cleanups
  # 给 tee 一点时间把最后几行写进日志
  sleep 0.2 2>/dev/null || true
  return "$code"
}

# step <名称> <命令...>：执行并记录耗时；失败时返回命令的退出码。
step() {
  local name="$1" start rc
  shift
  start=$(now)
  # 步骤标记写到 stderr（同样进日志），这样 step ... >文件 只把命令输出写进文件
  {
    say ""
    say "---- step: $name ($(ts))"
    say "\$ $*"
  } >&2
  "$@"
  rc=$?
  say "---- end: $name rc=$rc $(($(now) - start))s" >&2
  return "$rc"
}

# record <PASS|FAIL> <名称> [说明]
record() {
  CHECK_NAMES+=("$2${3:+ — $3}")
  CHECK_RESULTS+=("$1")
  say "[$1] $2${3:+ — $3}"
}

# check <名称> <命令...>：命令成功记 PASS，否则 FAIL。
check() {
  local name="$1"
  shift
  if "$@"; then record PASS "$name"; else record FAIL "$name"; fi
}

note() { say "[note] $*"; }

# keep <文件>：登记一个要发回的文件（除日志外），汇总里列出来。
keep() { KEEP+=("$1"); }

# state_dir <名称>：跨重启保存状态的目录（结束时由 drop_state 删除）。
state_dir() {
  local d="$FIELD_STATE_ROOT/$1"
  mkdir -p "$d"
  echo "$d"
}
drop_state() {
  rm -rf "${FIELD_STATE_ROOT:?}/${1:?}"
  rmdir "$FIELD_STATE_ROOT" 2>/dev/null || true
}

# ask <问题>：交互时读一行回答写进日志，返回到变量 ANSWER；非交互时记为需人工核对。
ask() {
  ANSWER=""
  if interactive; then
    printf '\n>>> %s\n> ' "$1" >/dev/tty
    IFS= read -r ANSWER </dev/tty || ANSWER=""
    say "[ask] $1"
    say "[answer] $ANSWER"
  else
    say "[ask] $1"
    say "[answer] （非交互运行，需人工核对）"
    MANUAL_PENDING=$((MANUAL_PENDING + 1))
    return 1
  fi
}

# confirm <问题>：y/yes 返回 0。非交互时返回 1。
confirm() {
  ask "$1 (y/N)" || return 1
  case "$ANSWER" in y | Y | yes | YES | 是) return 0 ;; *) return 1 ;; esac
}

field_finish() {
  local i pass=0 fail=0 result
  run_cleanups
  say ""
  say "================ 汇总：$FIELD_CASE ================"
  i=0
  while [ "$i" -lt "${#CHECK_NAMES[@]}" ]; do
    say "${CHECK_RESULTS[$i]}  ${CHECK_NAMES[$i]}"
    if [ "${CHECK_RESULTS[$i]}" = PASS ]; then pass=$((pass + 1)); else fail=$((fail + 1)); fi
    i=$((i + 1))
  done
  if [ "$fail" -gt 0 ]; then
    result=FAIL
  elif [ "$MANUAL_PENDING" -gt 0 ] || [ "$pass" -eq 0 ]; then
    result=INCOMPLETE
  else
    result=PASS
  fi
  [ "$MANUAL_PENDING" -gt 0 ] && say "需人工核对的项：$MANUAL_PENDING"
  say "RESULT: $result (pass=$pass fail=$fail)"
  say "临时文件已清理。要发给 Claude 的文件："
  say "  $FIELD_LOG"
  i=0
  while [ "$i" -lt "${#KEEP[@]}" ]; do
    say "  ${KEEP[$i]}"
    i=$((i + 1))
  done
  case "$result" in PASS) exit 0 ;; FAIL) exit 1 ;; *) exit 2 ;; esac
}

# 等待条件成立：wait_for <超时秒> <间隔秒> <命令...>
wait_for() {
  local limit="$1" every="$2" start
  shift 2
  start=$(now)
  while :; do
    "$@" && return 0
    [ $(($(now) - start)) -ge "$limit" ] && return 1
    sleep "$every"
  done
}

# 把时长（90、90s、10m、1h、72h）换成秒。
to_seconds() {
  case "$1" in
    *h) echo $((${1%h} * 3600)) ;;
    *m) echo $((${1%m} * 60)) ;;
    *s) echo "${1%s}" ;;
    *) echo "$1" ;;
  esac
}

# ---- 网关侧（Linux）常用函数 ----
OCTAVIA="${OCTAVIA:-octavia}"
octavia_json() { "$OCTAVIA" --data-dir "${OCTAVIA_DATA:-/var/lib/octavia}" --json "$@"; }
svc_active() { [ "$(systemctl is-active "${OCTAVIA_UNIT:-octavia}" 2>/dev/null)" = active ]; }
unit_prop() { systemctl show "${OCTAVIA_UNIT:-octavia}" -p "$1" --value 2>/dev/null; }
fieldtool() { python3 "$FIELD_DIR/fieldtool.py" "$@"; }

# 重启后继续：装一个一次性 systemd 单元，下次开机执行 <脚本> --phase2，接着写同一个日志。
schedule_after_boot() {
  local name="$1" script="$2" unit="$SYSTEMD_DIR/octavia-field-$1.service"
  cat >"$unit" <<EOF
[Unit]
Description=Octavia field test $name (after reboot)
After=octavia.service network-online.target
Wants=network-online.target

[Service]
Type=oneshot
Environment=FIELD_LOG=$FIELD_LOG
Environment=FIELD_ENV=$FIELD_ENV
Environment=FIELD_NONINTERACTIVE=1
ExecStart=/bin/bash $script --phase2

[Install]
WantedBy=multi-user.target
EOF
  systemctl daemon-reload
  systemctl enable "octavia-field-$name.service"
}

unschedule_after_boot() {
  systemctl disable "octavia-field-$1.service" >/dev/null 2>&1 || true
  rm -f "$SYSTEMD_DIR/octavia-field-$1.service"
  systemctl daemon-reload || true
}
