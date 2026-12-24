# 阶段 1 现场测试手册

本手册给阶段 1 的现场用例写好了逐步操作：要准备什么、敲哪些命令、看什么结果、怎样算通过。用例本身的定义在[验收文档](phase1-acceptance.md)第 3 节（现场类用例）和第 4 节（72 小时关口），这里不重复。每做完一个用例，在 `tests/field/records.md` 填一行记录（模板已在该文件里）。

| 用例 | 内容 | 设备 | 用时 |
| --- | --- | --- | --- |
| M10-02 | 服务安装、开机自启、进程被杀后自动重启 | 网关 | 30 分钟 |
| M10-03 | systemd 看门狗：引擎卡住后 30 秒内被重启 | 网关 | 15 分钟 |
| M7-08 | 第三方 MCP 客户端（Claude Code）连接 | 网关 + 一台装了 Claude Code 的电脑 | 15 分钟 |
| M8-04 | Modbus RTU：真实 RS-485 连续读 1 小时 | 网关 + RS-485 转换器 + 仪表或 PLC | 1.5 小时 |
| M8-10 | 真实 Modbus TCP PLC、真实 OPC UA 服务器各采 1 小时 | 网关 + PLC（+ OPC UA 服务器） | 2.5 小时 |
| M10-05 | 72 小时浸泡（GATE-01 至 GATE-08） | 网关 + 仿真机 + MQTT 服务器 + PLC | 3 天多 |

建议顺序：先做 M10-02、M10-03、M7-08（装好就能做），再做 M8-04、M8-10，最后做 72 小时浸泡。浸泡开始前把网关恢复成干净状态（第 7.2 节）。

本手册的配置生成、数据记录和判定工具（`cargo xtask soak-config`、`tools/modbus-sim`、`tools/soak/`）已在开发环境用全套 1 万点位做过一次缩短的演练：安装包引擎、仿真机、Mosquitto 都在同一台机器上，7 种扰动中除拔 PLC 网线和重启网关外都做了，报告脚本能给出各项结论。

## 1. 准备

### 1.1 设备清单

| 设备 | 要求 | 用于 |
| --- | --- | --- |
| 网关 | 设计文档第 13 节确定的型号；Linux（systemd）；磁盘见 1.3 节 | 全部 |
| 仿真机 | 任意一台 Linux 电脑，和网关在同一局域网；2 核、1 GB 内存足够 | 72 小时浸泡 |
| MQTT 服务器 | Mosquitto 2.x，可以和仿真机是同一台 | 72 小时浸泡 |
| 真实 PLC | 支持 Modbus TCP，能用编程软件看寄存器值 | M8-10、72 小时浸泡 |
| RS-485 转换器 + 仪表或 PLC | 支持 Modbus RTU | M8-04 |
| OPC UA 服务器 | 可选，PLC 自带的或软件服务器都行 | M8-10 |
| 电脑 | 装有 Claude Code，能 SSH 到网关 | M7-08、整理数据 |

所有机器开启 NTP 时间同步。报告脚本按时间戳把缺失数据对应到扰动，时间差几秒没关系，差几分钟会误判。

### 1.2 网络与地址

开工前填好这张表，后面的命令里用到的地址都从这里取：

| 机器 | IP | 说明 |
| --- | --- | --- |
| 网关 | | 引擎只在本机 `127.0.0.1:7420` 提供管理接口 |
| 仿真机 | | `modbus-sim` 占用 TCP 15020–15027 |
| MQTT 服务器 | | 1883 端口 |
| PLC | | Modbus TCP 502 端口，从站号 |
| OPC UA 服务器 | | `opc.tcp://地址:端口/路径` |

### 1.3 磁盘

按 1 万点位、每秒一次、全部存储估算，SQLite 每天约写 50 GB（开发环境实测每个样本约 58 字节，含索引）。72 小时约 150 GB。保留期和存储方式怎么设见 7.1 节，那里有待确认的选择。

### 1.4 安装包和工具

- **引擎安装包**：GitHub Release 里对应网关平台的 `octavia-<版本>-<平台>.tar.gz`。GitHub Actions 因账单问题恢复之前 Release 流程跑不了，可以在开发机上用 `cargo xtask package --target <三元组>` 构建（x86_64 已验证；arm64 包还没在 CI 上验证过）。网关型号与配置见[网关选型建议](gateway-selection.md)：浸泡用 x86_64 工控机，装 **musl 版**（`x86_64-unknown-linux-musl`）。glibc 版需要 glibc 2.39 以上，Debian 12、Ubuntu 22.04 上跑不了。
- **仓库副本**：仿真机和你的电脑上各需要一份仓库，用来构建 `modbus-sim`、生成浸泡配置、跑报告脚本。需要 Rust 工具链（`rustup`，仓库根目录的 `rust-toolchain.toml` 会自动选版本）和 Python 3。
- **网关上需要的工具**：`bash`、`du`、`df`、`systemctl`（一般都自带）。把仓库里的 `tools/soak/soak.sh` 拷到网关上。

## 2. 安装（M10-02 的前半部分）

在网关上：

```bash
sudo mkdir -p /opt/octavia
```

```bash
sudo tar -xzf octavia-0.1.0-<平台>.tar.gz -C /opt/octavia --strip-components=1
```

```bash
sudo /opt/octavia/bin/octavia service install --install-dir /opt/octavia/bin
```

```bash
sudo ln -sf /opt/octavia/bin/octavia /usr/local/bin/octavia
```

检查：

```bash
systemctl status octavia --no-pager
```

```bash
sudo octavia status
```

应看到服务 `active (running)`，`octavia status` 返回引擎内存、各设备状态；默认配置只有本机监控设备 `host`，状态 `Online`。安装包用开发密钥签名，日志里会有一条警告，这是预期的。

## 3. M10-02 服务安装与自启

| 步骤 | 操作 | 预期 |
| --- | --- | --- |
| 1 | 按第 2 节安装 | 服务运行，`systemctl is-enabled octavia` 输出 `enabled` |
| 2 | `systemctl show octavia -p MainPID -p NRestarts` 记下进程号和重启次数 | |
| 3 | `sudo kill -9 <MainPID>` | 2 秒左右后服务重新运行，进程号变了，`NRestarts` 加 1 |
| 4 | `sudo octavia status` | 正常返回，`host` 设备 `Online` |
| 5 | `sudo reboot`，等网关启动后登录 | 不做任何操作，服务已在运行 |
| 6 | `sudo octavia config history` | 配置版本没有丢失 |

Windows 网关：以管理员身份运行 `octavia.exe service install --install-dir "C:\Program Files\Octavia\bin"`；用 `sc query octavia` 看状态；用 `taskkill /F /PID <进程号>` 代替 `kill -9`；服务应在几秒内被重新拉起。

通过标准：第 3、5 步服务自动恢复，没有人工干预。

## 4. M10-03 systemd 看门狗

引擎只在采集、处理、存储和输出都在推进时才向 systemd 报告存活。为了在现场演示，引擎有一个只在开发模式下生效的开关 `--test-stall-after <秒>`：运行指定秒数后让采集停住，引擎进程还在，但不再报告存活。

1. 给服务加一个临时覆盖，让引擎启动 60 秒后卡住：

```bash
sudo systemctl edit octavia
```

在打开的编辑器里写入下面三行并保存：

```ini
[Service]
ExecStart=
ExecStart=/opt/octavia/bin/octavia-engine run --data-dir /var/lib/octavia --dev-mode --test-stall-after 60
```

2. 重启服务并观察：

```bash
sudo systemctl restart octavia
```

```bash
journalctl -u octavia -f
```

3. 预期：启动约 60 秒后采集停住，再过最多 30 秒（`WatchdogSec=30`），日志出现 `Watchdog timeout`，systemd 杀掉并重启引擎。之后每隔约 90 秒循环一次。看到两次循环后按 Ctrl-C。

4. 去掉临时覆盖，恢复正常：

```bash
sudo systemctl revert octavia
```

```bash
sudo systemctl restart octavia
```

通过标准：从采集停住到被重启不超过 30 秒；`systemctl show octavia -p NRestarts` 随之增加；去掉覆盖后服务稳定运行。

## 5. M7-08 第三方 MCP 客户端

引擎默认只在网关本机提供管理接口（`127.0.0.1:7420`），所以从电脑上通过 SSH 隧道连接。

1. 在网关上创建一个只读令牌：

```bash
sudo octavia token create claude-test --role viewer
```

记下输出的令牌（只显示一次）。

2. 在电脑上开 SSH 隧道（保持这个窗口不关）：

```bash
ssh -N -L 7420:127.0.0.1:7420 <用户>@<网关IP>
```

3. 在电脑上把引擎加到 Claude Code：

```bash
claude mcp add --transport http octavia http://127.0.0.1:7420/mcp --header "Authorization: Bearer <令牌>"
```

4. 启动 Claude Code，依次请它：
   - 列出 octavia 服务器的全部工具；
   - 调用 `node.health`；
   - 用 `history.query` 查 `cpu_usage` 最近 10 分钟的数据；
   - 调用一个有副作用的工具（如 `config.apply`），应被拒绝，因为令牌是只读角色。

5. 测完撤销令牌：

```bash
sudo octavia token revoke claude-test
```

通过标准：工具列表完整，两个只读工具返回正确数据，写操作被权限拒绝。

## 6. 真实设备采集

### 6.1 M8-04 Modbus RTU

1. 接好 RS-485 转换器，确认网关上的串口名（如 `/dev/ttyUSB0`），并让服务用户能访问：

```bash
sudo usermod -aG dialout octavia
```

```bash
sudo systemctl restart octavia
```

2. 在当前配置上加一个 RTU 通道。先导出当前配置：

```bash
sudo octavia config get > current.json
```

把下面这段加进 `channels`（按实际仪表改串口参数、从站号和点位地址；点位类型可用 `int16`、`uint16`、`int32`、`uint32`、`float32` 等，见设计文档第 7 节的 Modbus 地址格式）：

```yaml
- id: rtu
  driver: octavia.driver.modbus
  devices:
    - id: meter01
      params: {mode: rtu, port: /dev/ttyUSB0, baud: 9600, parity: none, dataBits: 8, stopBits: 1, unitId: 1, timeoutMs: 1000}
      scanGroups: {fast: 1s}
      points:
        - {id: meter01_v, name: voltage, address: "30001", type: float32, scan: fast}
        - {id: meter01_i, name: current, address: "30003", type: float32, scan: fast}
```

保存成 `rtu.yaml`（整份配置，带上原有内容），然后：

```bash
sudo octavia config validate -f rtu.yaml
```

```bash
sudo octavia config apply -f rtu.yaml
```

3. 运行 1 小时，期间不动设备。结束时：

```bash
sudo octavia device get meter01
```

4. 导出这 1 小时的数据并检查：

```bash
sudo octavia --json history meter01_v --from -1h --to now > meter01_v.json
```

通过标准：`device get` 里 `failures` 为 0；导出的数据每秒一条、全部 Good（`quality` 为 0）；数值和仪表面板或厂家软件一致（抽 3 次）。

### 6.2 M8-10 真实 Modbus TCP PLC 与 OPC UA 服务器

Modbus TCP PLC 通道（按实际改地址和点位）：

```yaml
- id: plc
  driver: octavia.driver.modbus
  devices:
    - id: plc01
      params: {mode: tcp, host: <PLC IP>, port: 502, unitId: 1, timeoutMs: 1000}
      scanGroups: {fast: 1s}
      points:
        - {id: plc01_d0, name: D0, address: "40001", type: int16, scan: fast}
        - {id: plc01_d2, name: D2, address: "40003", type: float32, scan: fast}
```

OPC UA 通道（安全策略可以是 `None` 或 `Basic256Sha256` 加 `Sign` / `SignAndEncrypt`；`auth` 不写就是匿名）：

```yaml
- id: opcua
  driver: octavia.driver.opcua
  devices:
    - id: ua01
      params:
        endpoint: opc.tcp://<地址>:4840
        securityPolicy: Basic256Sha256
        securityMode: SignAndEncrypt
        auth: {username: <用户名>, password: <密码>}
        mode: subscribe
      scanGroups: {fast: 1s}
      points:
        - {id: ua01_temp, name: temperature, address: "ns=2;s=Temperature", type: float, scan: fast}
```

使用加密时，第一次连接服务器证书会被拒绝，存到 `/var/lib/octavia/pki/opcua/rejected/`。核对证书指纹和服务器上显示的一致后，把它移到 `trusted/`：

```bash
sudo mv /var/lib/octavia/pki/opcua/rejected/<证书文件> /var/lib/octavia/pki/opcua/trusted/
```

同时要在 OPC UA 服务器上信任引擎的客户端证书（在 `/var/lib/octavia/pki/opcua/own/` 下）。

各运行 1 小时，期间在第 10、30、50 分钟各抽一次：同一时刻用 `sudo octavia point read <点位>` 和 PLC 编程软件（或 OPC UA 客户端如 UaExpert）读同一个值，记入记录表。

通过标准：两个设备 1 小时内 `failures` 为 0，3 次抽查数值一致（浮点数允许最后一位差异）。

## 7. M10-05 72 小时浸泡

### 7.1 待确认的设置（开始前定下来）

以下几处验收文档写得不够具体，或者和现场条件冲突，做法如下（第 1 条已于 2026-12-23 确认，并已同步修改验收文档）：

1. **SQLite 保留期与磁盘（已确认）。** 原先写的是保留 7 天，但 72 小时内看不到按保留期删表，GATE-06 无法验证；而且 72 小时全量存储要约 150 GB。现改为**保留期 1 天**（`soak-config` 的默认值，即 `--retention 1d`），第 2、3 天能看到旧日表被删、磁盘停止增长，峰值约 100 至 150 GB。如果网关磁盘小于 256 GB，再加 `--store-every 10s`，把 1 万个仿真点改成每 10 秒存一次（每天约 5 GB），采集压力不变、存储压力降为十分之一；真实 PLC 和本机监控点位仍然全量存储。
2. **GATE-04 内存的评估区间。** 验收文档要求看第 24 至 72 小时的内存增长，但第 60 小时要计划重启网关，重启后内存从头开始。报告脚本改为评估**第 24 小时到计划重启前**（36 小时），把这段分前后两半比较增长。
3. **GATE-03 延迟的量法。** 引擎目前没有直接输出「读到入库」的端到端延迟。报告脚本用两个量代替：各设备读周期的 p99（`octavia status` 里的 `p99`），以及存储积压（已发出批次与已入库批次之差，扰动窗口外应不超过 2 批）。x86_64 网关的目标值为 60 毫秒（`--p99-ms 60`）。
4. **引擎内存（已修复）。** 开发环境演练中引擎内存曾到 122 MB、164 MB，超过验收文档第 2 节「≤ 80 MB」的基线。2026-12-24 的对照实验查明原因是 glibc 默认按线程开多个内存分区（arena），反复的大块临时分配（应用 1 万点位配置、`status` 查询）释放后不还给系统：全新启动并应用浸泡配置后稳定在约 80 MB（其中约 21 MB 是程序代码）；同一配置再应用 6 次升到 152 MB，`status` 查询 12 轮升到约 110 MB；存储暂停 1 分钟再补写只多 3 MB。设置 `MALLOC_ARENA_MAX=1` 后，三种情况分别为 66→76 MB、66→70 MB、65 MB 不变，说明不是代码泄漏。已于同日修复：引擎、命令行和全部 Rust sidecar 改用 mimalloc 分配器，新增自动长测 M10-06。修复后同样的浸泡配置首次应用约 62 MB，再应用 6 次 70 MB，`status` 查询 12 轮 63→65 MB。浸泡时仍以 GATE-04 的实测为准。

### 7.2 准备

**仿真机：** 构建并启动 Modbus 仿真器。8 台设备、每台 1000 个 float32 点位，第 7 台每分钟有 5 秒返回故障：

```bash
cargo build --release -p octavia-modbus-sim
```

```bash
nohup target/release/modbus-sim --bind 0.0.0.0 --fault-device 7 > modbus-sim.log 2>&1 &
```

```bash
head -9 modbus-sim.log
```

最后一行 `modbus-sim started at unix <数字>` 里的数字记下来，报告要用（`--sim-start`）。仿真器在浸泡期间不能重启；如果意外重启了，记下新的数字并在记录表里注明。

**MQTT 服务器：** 安装 Mosquitto，允许局域网连接（`/etc/mosquitto/conf.d/soak.conf` 写 `listener 1883` 和 `allow_anonymous true`），重启 Mosquitto。再开一个订阅端，把仿真设备 `sim00` 的消息全部记下来，用于检查补发不丢不重：

```bash
nohup mosquitto_sub -h 127.0.0.1 -c -i soak-check -q 1 -t 'octavia/soak-gw/sim00' > mqtt-sim00.log 2>&1 &
```

**网关：** 恢复成干净状态（会删掉之前测试的数据），重新安装：

```bash
sudo /opt/octavia/bin/octavia service uninstall --purge
```

```bash
sudo /opt/octavia/bin/octavia service install --install-dir /opt/octavia/bin
```

**生成浸泡配置**（在有仓库的电脑上，按 7.1 节的决定选参数；有 PLC 就加 `--plc-host` 和若干 `--plc-point`，格式是 `[id:]地址:类型`）：

```bash
cargo xtask soak-config --sim-host <仿真机IP> --mqtt tcp://<MQTT服务器IP>:1883 --retention 1d --plc-host <PLC IP> --plc-point plc_d0:40001:int16 --plc-point plc_d2:40003:float32 --out soak.yaml
```

再生成一份多一台设备的配置，给第 24 小时的扰动用：

```bash
cargo xtask soak-config --sim-host <仿真机IP> --mqtt tcp://<MQTT服务器IP>:1883 --retention 1d --plc-host <PLC IP> --plc-point plc_d0:40001:int16 --plc-point plc_d2:40003:float32 --extra-device --out soak-extra.yaml
```

两个参数必须和上一条完全一致，只多 `--extra-device`。把 `soak.yaml`、`soak-extra.yaml`、`tools/soak/soak.sh` 拷到网关。

**应用配置并开始记录**（网关上）：

```bash
sudo octavia config validate -f soak.yaml
```

```bash
sudo octavia config apply -f soak.yaml
```

```bash
sudo octavia status
```

确认 `mb00`–`mb07`、`sim00`、`sim01`、`plc01`、`host` 都是 `Online`。然后在后台开始记录，每 10 秒一次：

```bash
sudo nohup ./soak.sh monitor /root/soak 10 > /dev/null 2>&1 &
```

```bash
date +%s
```

这个时间就是浸泡起点（报告的 `--start`），记入记录表。之后各扰动的时刻都从这里算。

### 7.3 扰动时间表

每个扰动前后用 `soak.sh mark` 打标记，报告据此判断缺失数据能否解释、恢复用了多久。下面的命令都在网关上执行（加 `sudo`），除非另有说明。

| 时间 | 操作 | 命令 |
| --- | --- | --- |
| 第 6 小时 | 强杀 Modbus sidecar | `./soak.sh mark /root/soak kill-modbus point` 然后 `pkill -9 -f plugins/octavia.driver.modbus/` |
| 第 12 小时 | 停 Mosquitto 10 分钟 | 网关：`./soak.sh mark /root/soak mqtt-stop start`；MQTT 服务器：`sudo systemctl stop mosquitto`，10 分钟后 `sudo systemctl start mosquitto`；网关：`./soak.sh mark /root/soak mqtt-stop end` |
| 第 24 小时 | 新增设备再回滚 | 见下方 |
| 第 30 小时 | 热替换算子 | `./soak.sh mark /root/soak processor-reload point` 然后 `octavia processor reload octavia.processor.scale /opt/octavia/plugins/octavia.processor.scale/0.1.0` |
| 第 36 小时 | 停存储 sidecar 5 分钟 | 见下方 |
| 第 48 小时 | 拔 PLC 网线 5 分钟 | `./soak.sh mark /root/soak plc-unplug start`，拔线，5 分钟后插回，`./soak.sh mark /root/soak plc-unplug end` |
| 第 60 小时 | 重启网关 | 见下方 |

第 24 小时，新增设备再回滚：

```bash
octavia config history
```

记下当前最新版本号 N，然后：

```bash
./soak.sh mark /root/soak config-apply-rollback start
```

```bash
octavia config apply -f soak-extra.yaml --base-version N
```

确认 `octavia device list` 里出现 `sim-extra` 且为 `Online`，1 分钟后回滚到 N：

```bash
octavia config rollback N
```

```bash
./soak.sh mark /root/soak config-apply-rollback end
```

第 30 小时的热替换用的是安装包里同一版本的算子目录，验证的是运行中替换模块、迁移状态、不丢样本。

第 36 小时，停存储 sidecar 5 分钟。sidecar 被杀会自动重启，所以这里用暂停（SIGSTOP）模拟存储卡住：

```bash
./soak.sh mark /root/soak storage-stop start
```

```bash
kill -STOP $(pgrep -f plugins/octavia.storage.sqlite/)
```

5 分钟后：

```bash
kill -CONT $(pgrep -f plugins/octavia.storage.sqlite/)
```

```bash
./soak.sh mark /root/soak storage-stop end
```

期间引擎把数据写到内存和磁盘缓冲里，恢复后按顺序补写。

第 60 小时，重启网关：

```bash
./soak.sh mark /root/soak reboot start
```

```bash
reboot
```

网关起来后，不要手动启动引擎，先确认它已经自己在运行（`systemctl status octavia`），然后重新开始记录（写到同一个目录，接着往后记）：

```bash
sudo nohup ./soak.sh monitor /root/soak 10 > /dev/null 2>&1 &
```

```bash
./soak.sh mark /root/soak reboot end
```

扰动之外的时间不要操作网关。每天看一次 `sudo octavia status` 和 `df -h` 即可。

### 7.4 结束与出报告

第 72 小时：

```bash
date +%s
```

这是终点（`--end`）。停止记录：

```bash
sudo pkill -f "soak.sh monitor"
```

导出抽查点位的历史数据和全部事件（每台设备一个点位，加上 PLC 点位；`<起点>`、`<终点>` 填 Unix 秒数）：

```bash
sudo ./soak.sh collect /root/soak <起点> <终点> mb00_r0 mb03_r500 mb07_r0 sim00_s0 sim01_s999 plc_d0 plc_d2 cpu_usage
```

把网关上的 `/root/soak` 目录和 MQTT 服务器上的 `mqtt-sim00.log` 拷到有仓库的电脑上，生成报告：

```bash
python3 tools/soak/report.py soak --start <起点> --end <终点> --sim-start <仿真器启动时间> --p99-ms 60 --mqtt-log mqtt-sim00.log > soak-report.md
```

报告开头是 GATE-01 至 GATE-08 的结论表，后面是每一项的明细。

| 项 | 脚本怎么判 | 还需要你做什么 |
| --- | --- | --- |
| GATE-01 | systemd 进程号除计划重启外没变过，扰动窗口外状态查询没失败过 | 无 |
| GATE-02 | 抽查点位按扫描周期逐个计数，缺失或 Bad 只能出现在扰动窗口内或 `mb07` 的故障秒内，完整率 ≥ 99.99% | 无 |
| GATE-03 | 读周期 p99 不超过目标值，扰动窗口外存储积压 ≤ 2 批 | 网关确定后给出目标值 |
| GATE-04 | 第 24 小时到计划重启前内存增长 < 5 MB，后半段增长不超过前半段 | 无 |
| GATE-05 | 每个扰动结束后 120 秒内全部设备在线、存储追平、MQTT 队列清空；订阅端记录无丢失、重复、乱序 | 无 |
| GATE-06 | 列出每天数据目录最大值 | 对照保留期判断：保留期 1 天时第 3 天不应比第 2 天明显变大 |
| GATE-07 | 扰动窗口外 PLC 点位没有 Bad | 浸泡期间每天抽查 2 次 PLC 数值，记入记录表 |
| GATE-08 | 统计事件，列出扰动窗口外的非 Info 事件 | 逐条解释列出的事件 |

全部 GATE 通过，阶段 1 关口（M10-05）就算通过。报告 `soak-report.md`、原始数据目录的位置和记录表一起提交到 `tests/field/records.md`（原始数据很大，不进仓库，写明存放位置即可）。

## 8. 出问题时

- 引擎起不来：`journalctl -u octavia -n 200 --no-pager` 看最后的日志。
- 设备一直不在线：`sudo octavia device get <设备>` 看 `last_error`；Modbus 先用 `nc -vz <IP> <端口>` 确认网络通。
- 浸泡中途出现计划外的问题（崩溃、数据长时间缺失），不要重启或改配置，先记下时间和现象，保留 `/var/lib/octavia` 和 `/root/soak`，把 `journalctl -u octavia --since "<时间>"` 的输出存下来，再联系我分析。浸泡是否需要从头再来，看问题性质再定。
