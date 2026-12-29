# shellcheck shell=bash
# M8-04、M8-10 共用：把真实设备通道加进当前配置、运行一段时间、抽查数值、检查失败次数和历史数据，
# 最后回滚到测试前的配置版本。由 m8-04.sh、m8-10.sh source。
#
# m8_run <通道种类...>   种类：rtu、plc、opcua（fieldtool.py channel 生成通道）

# 设备 ID 与通道种类的对应（fieldtool.py 里固定）
m8_device() {
  case "$1" in rtu) echo rtu01 ;; plc) echo plc01 ;; opcua) echo ua01 ;; esac
}
m8_points() {
  case "$1" in rtu) echo "$RTU_POINTS" ;; plc) echo "$PLC_POINTS" ;; opcua) echo "$OPCUA_POINTS" ;; esac
}

# 引擎当前读数：point_value <点位ID>
point_value() {
  octavia_json point read "$1" | python3 -c 'import json,sys; print(json.load(sys.stdin)[sys.argv[1]]["value"])' "$1"
}

# 独立读数：independent_value <种类> <地址> <类型>；读不了返回 1
independent_value() {
  case "$1" in
    plc)
      fieldtool modbus-read --host "$PLC_HOST" --port "${PLC_PORT:-502}" --unit "${PLC_UNIT_ID:-1}" \
        --address "$2" --type "$3" --word-order "${PLC_WORD_ORDER:-big}"
      ;;
    opcua)
      [ -n "${M8_ASYNCUA:-}" ] || return 1
      "$M8_ASYNCUA" "$FIELD_DIR/fieldtool.py" opcua-read "$OPCUA_ENDPOINT" "$2"
      ;;
    *) return 1 ;;
  esac
}

# 抽查一次全部点位
spot_check() {
  local kind="$1" round="$2" item pid rest addr typ engine other
  for item in $(m8_points "$kind"); do
    pid=${item%%:*}
    rest=${item#*:}
    addr=${rest%:*}
    typ=${rest##*:}
    engine=$(point_value "$pid" 2>/dev/null)
    if other=$(independent_value "$kind" "$addr" "$typ" 2>/dev/null); then
      if fieldtool compare "$engine" "$other" --tolerance "${M8_TOLERANCE:-0.0001}"; then
        record PASS "抽查 $round $pid" "引擎 $engine，独立读取 $other"
      else
        record FAIL "抽查 $round $pid" "引擎 $engine，独立读取 $other，不一致"
      fi
    elif ask "抽查 $round：$pid 引擎读数是 ${engine}。请看仪表面板或厂家软件同一个量的数值，输入它（直接回车跳过）："; then
      if [ -z "$ANSWER" ]; then
        note "抽查 $round $pid 跳过"
        MANUAL_PENDING=$((MANUAL_PENDING + 1))
      elif fieldtool compare "$engine" "$ANSWER" --tolerance "${M8_TOLERANCE:-0.0001}"; then
        record PASS "抽查 $round $pid" "引擎 $engine，设备 $ANSWER"
      else
        record FAIL "抽查 $round $pid" "引擎 $engine，设备 $ANSWER，不一致"
      fi
    fi
  done
}

# OPC UA 证书：服务器证书被拒绝时显示指纹并决定是否信任；告诉用户要在服务器上信任哪张客户端证书
opcua_trust() {
  local pki="${OCTAVIA_DATA:-/var/lib/octavia}/pki/opcua" f fp sha own
  [ "${OPCUA_SECURITY_POLICY:-None}" = None ] && return 0
  sleep 10
  for f in "$pki"/rejected/*; do
    [ -f "$f" ] || continue
    fp=$(fieldtool fingerprint "$f")
    sha=$(python3 -c 'import json,sys; print(json.loads(sys.argv[1])["sha256"])' "$fp")
    note "服务器证书被拒绝（第一次连接是正常的）：$(basename "$f") $fp"
    if [ -n "${OPCUA_TRUST_FINGERPRINT:-}" ] && [ "$OPCUA_TRUST_FINGERPRINT" = "$sha" ]; then
      note "指纹和 OPCUA_TRUST_FINGERPRINT 一致，信任它"
    elif ! confirm "请在 OPC UA 服务器上核对它的证书 SHA-256 指纹是否为 ${sha}。一致就输入 y 信任它"; then
      record FAIL "信任 OPC UA 服务器证书" "没有确认指纹"
      continue
    fi
    mv "$f" "$pki/trusted/"
    record PASS "信任 OPC UA 服务器证书" "$sha"
  done
  for own in "$pki"/own/*; do
    [ -f "$own" ] || continue
    note "引擎的客户端证书：$own $(fieldtool fingerprint "$own")"
  done
  confirm "请在 OPC UA 服务器上信任上面这张引擎客户端证书（按服务器的说明操作）。完成后输入 y" ||
    note "没有确认服务器已信任客户端证书；如果设备一直不在线，先检查这一步"
}

m8_run() {
  local kinds="$*" kind dev before channels="" dur start end pct round item pid t0 t1
  before=$(octavia_json config get | python3 -c 'import json,sys; print(json.load(sys.stdin)["version"])')
  note "测试前的配置版本：$before"
  octavia_json config get >"$FIELD_WORK/current.json"
  for kind in $kinds; do
    fieldtool channel "$kind" >"$FIELD_WORK/channel-$kind.json" || die "生成 $kind 通道失败，检查 field.env"
    channels="$channels $FIELD_WORK/channel-$kind.json"
  done
  # shellcheck disable=SC2086
  fieldtool merge "$FIELD_WORK/current.json" "$FIELD_WORK/test.json" $channels
  step "config validate" "$OCTAVIA" config validate -f "$FIELD_WORK/test.json" || die "配置校验没通过"
  if [ "${M8_KEEP_CONFIG:-0}" != 1 ]; then
    on_cleanup "$OCTAVIA config rollback $before >/dev/null && echo '已回滚到测试前的配置版本 $before'"
  fi
  step "config apply" "$OCTAVIA" config apply -f "$FIELD_WORK/test.json" || die "应用配置失败"
  case " $kinds " in *" opcua "*) opcua_trust ;; esac
  for kind in $kinds; do
    dev=$(m8_device "$kind")
    online() { octavia_json device get "$dev" >"$FIELD_WORK/dev.json" && fieldtool device "$FIELD_WORK/dev.json" >/dev/null; }
    if wait_for 120 3 online; then
      record PASS "$dev 在线"
    else
      octavia_json device get "$dev"
      record FAIL "$dev 在线" "120 秒内没有上线"
    fi
  done

  dur=$(to_seconds "${M8_DURATION:-1h}")
  start=$(now)
  end=$((start + dur))
  note "开始连续采集 $dur 秒，到 $(date -d "@$end" '+%F %T' 2>/dev/null || date -r "$end") 结束；期间不要动设备"
  round=0
  for pct in 10 50 90; do
    round=$((round + 1))
    t0=$((start + dur * pct / 100))
    while [ "$(now)" -lt "$t0" ]; do sleep $((t0 - $(now) > 30 ? 30 : t0 - $(now))); done
    for kind in $kinds; do spot_check "$kind" "$round" ; done
  done
  while [ "$(now)" -lt "$end" ]; do sleep $((end - $(now) > 30 ? 30 : end - $(now))); done

  # 历史窗口两头各让出一点（最多 5 秒），避开开始和结束时刻不完整的扫描周期
  local margin=$((dur / 10 < 5 ? dur / 10 : 5))
  for kind in $kinds; do
    dev=$(m8_device "$kind")
    octavia_json device get "$dev" >"$FIELD_WORK/dev-$dev.json"
    step "device get $dev" fieldtool device "$FIELD_WORK/dev-$dev.json"
    check "$dev 运行期间 failures 为 0、仍在线" fieldtool device "$FIELD_WORK/dev-$dev.json"
    for item in $(m8_points "$kind"); do
      pid=${item%%:*}
      t0=$((start + margin))
      t1=$((end - margin))
      octavia_json history "$pid" --from "$(date -u -d "@$t0" +%FT%TZ)" --to "$(date -u -d "@$t1" +%FT%TZ)" \
        >"$FIELD_WORK/h-$pid.json"
      if [ "$kind" = opcua ]; then
        check "$pid 历史数据全部 Good（订阅模式只在变化时上报）" \
          fieldtool check-history "$FIELD_WORK/h-$pid.json" --interval 0 --from $((t0 * 1000)) --to $((t1 * 1000))
      else
        check "$pid 历史数据每秒一条、全部 Good" \
          fieldtool check-history "$FIELD_WORK/h-$pid.json" --interval 1 --from $((t0 * 1000)) --to $((t1 * 1000))
      fi
    done
  done
}
