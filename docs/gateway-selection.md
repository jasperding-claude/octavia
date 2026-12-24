# 网关选型建议

用于阶段 1 关口的 72 小时浸泡（验收文档第 4 节），也作为首批现场部署的参考。对应设计文档第 13 节的待确认问题「72 小时浸泡用哪台网关」。

## 1. 结论

**浸泡用一台 x86_64 无风扇工控机（Intel N97 / N100 一档）：8 GB 内存、256 GB 以上工业级 NVMe 固态盘、2 个网口、至少 1 个 RS-485、24 V 直流供电、Debian 或 Ubuntu。安装包用 musl 版（`x86_64-unknown-linux-musl`）。**

理由：

1. x86_64 是我们唯一完整验证过的平台：全部自动测试、本地演练、内存修复（M10-06）都在 x86_64 Linux 上跑过。arm64 安装包至今还没有在 CI 上构建验证过（GitHub Actions 因账单问题停着）。关口浸泡要排除变量，先在验证最充分的平台上通过。
2. 1 万点位全量存储每天约写 50 GB，72 小时浸泡磁盘峰值 100–150 GB。常见 ARM 网关只有 16–32 GB eMMC，装不下，写入寿命也不够；x86 工控机普遍有 M.2 NVMe 插槽。
3. 资源余量充足，浸泡结果反映的是软件本身，而不是硬件瓶颈。

ARM64 网关作为第二步：x86 浸泡通过、Actions 恢复并验证了 arm64 安装包之后，再挑一台 ARM64 网关单独跑一次浸泡（见第 4 节）。

## 2. 软件对硬件和系统的硬性要求

| 项 | 要求 | 说明 |
| --- | --- | --- |
| CPU 架构 | x86_64 或 aarch64（ARM64） | 安装包只有这两种架构。32 位 ARM（armv7，如 Cortex-A7/A8/A9 的老网关）、MIPS 不支持 |
| 操作系统 | 带 systemd 的 Linux | 服务安装、开机自启、看门狗（M10-02、M10-03）都依赖 systemd。Windows 也支持，但浸泡手册按 Linux 写 |
| glibc 版本 | glibc 版安装包需要 **glibc 2.39 及以上**（Ubuntu 24.04、Debian 13）；musl 版没有要求 | glibc 版在 Ubuntu 24.04 上构建，用到了 2.39 才有的函数（`pidfd_spawnp`）。Debian 12（2.36）、Ubuntu 22.04（2.35）和大多数厂商定制系统跑不了 glibc 版，用 musl 版即可。musl 版已通过冒烟测试和 M10-06 内存测试 |
| 内存 | 至少 2 GB，建议 4 GB 以上；用到 C# 驱动宿主时至少 4 GB | 见第 3 节实测 |
| 磁盘 | 浸泡：256 GB 以上 NVMe/SATA 固态盘；长期部署按存储量和写入寿命算 | 见第 3 节 |
| 网口 | 浸泡至少 1 个，建议 2 个 | 现场常见做法：一个接设备网，一个接上层网络 |
| 串口 | 至少 1 个 RS-485（M8-04） | 没有板载 RS-485 可用 USB 转 RS-485，但板载隔离口更可靠 |

## 3. 资源需求（实测）

以下是 2026-12-23、24 在开发环境（4 核 x86_64，Ubuntu 24.04）用浸泡配置（1 万点位、1 秒周期、Modbus + 仿真器 + SQLite + MQTT）测得的数字，内存修复（mimalloc）之后。

| 进程 | 内存 | CPU（单核百分比） |
| --- | --- | --- |
| 引擎 | 约 50–70 MB | 约 5% |
| SQLite 存储 sidecar | 约 55 MB（页缓存上限 64 MB） | 约 4% |
| Modbus、仿真器、本机监控、MQTT 等 sidecar | 每个约 10–16 MB | 每个 1% 以内 |
| C# 驱动宿主（只在用到原型 C# 驱动时启动） | 约 256–330 MB | 约 9% |
| 合计（不含 C# 宿主） | 约 200 MB | 约 12% 单核 |

- **CPU**：x86_64 上 1 万点位约占一个核的 12%。ARM Cortex-A53 单核性能大约是它的三分之一到四分之一，估计要占半个核左右，四核 A53 可以跑但余量小；Cortex-A55、A72、A76 更合适。这是估算，ARM 上的实际数字要在 ARM 浸泡时测。
- **内存**：不含操作系统约 200 MB，加 C# 宿主约 500 MB。2 GB 能跑，4 GB 有余量，8 GB 浸泡时可以排除内存因素。
- **磁盘写入量**：SQLite 每个样本约 58 字节（含索引），1 万点位每秒全量存储每天约 50 GB。
  - 浸泡（保留期 1 天）：峰值 100–150 GB，3 天共写入约 150 GB。
  - 长期部署：每年约 18 TB，加上写放大会更多。普通 eMMC 的写入寿命撑不住；工业级 NVMe 要看 TBW（总写入量）指标，256 GB 级别一般在 150–600 TB。实际项目里多数点位不需要每秒全量存储，用 `on-change`（带死区）或 `sample`（定期抽样）存储策略可以把写入量降一到两个数量级。

## 4. 候选机型

下面的型号来自厂商资料和公开评测，价格和具体配置会变，下单前以厂商最新规格书为准。

### 4.1 推荐：x86_64 无风扇工控机（浸泡首选）

Intel N97 / N100 是目前工业无风扇机的主流一档，四核、功耗 10 W 左右，通常有 M.2 NVMe、双网口和串口。

| 型号 | 优点 | 需要核对 |
| --- | --- | --- |
| Cincoze DA-1200（N97） | -40 至 70 °C 宽温，9–48 V 宽压，支持 DIN 导轨 | RS-485 和 NVMe 插槽要看具体配置 |
| Jetway B903DMTX（N97） | 4 个 RS-232/422/485 串口，M.2 NVMe | 供电 12–19 V，需要 24 V 转换；温度 -10 至 60 °C |
| Nexcom NIFE 106（N97） | 3 个 2.5G 网口，1 个隔离 RS-232/485，DIN 导轨 | 供电 12/24 V；NVMe 要确认 |
| Supermicro SYS-E100-14AM-L | 9–36 V 宽压，双 2.5G 网口，M.2 | 最高 50 °C，无 RS-485 |

选这一类的配置清单：N97 或 N100、8 GB 内存、256 GB 以上工业级 NVMe（看 TBW）、双网口、至少 1 个 RS-485、24 V 直流、DIN 导轨；系统装 Ubuntu 24.04 或 Debian 12/13 均可（用 musl 安装包）。

### 4.2 第二步：ARM64 工业网关

| 型号 | 规格要点 | 适合度 |
| --- | --- | --- |
| Revolution Pi Connect 5 | Cortex-A76 四核 2.4 GHz，4/8 GB，双千兆，可选 RS-485 和 CAN，24 V，DIN，-25 至 60 °C，TPM 2.0 | CPU 和内存都够，但只有 32 GB eMMC，全量存储放不下：浸泡需外接 USB 固态盘，或用抽样存储 |
| Seeed reComputer R1026-10（树莓派 CM4） | Cortex-A72 四核，4 GB，双网口，3 个隔离 RS-485，M.2 NVMe，支持 Debian/Ubuntu | 接口和存储最匹配，CPU 比 A76 弱一档 |
| CompuLab IOT-GATE-RPI5（树莓派 CM5） | Cortex-A76，可选 NVMe，双网口，DIN | 内存和 RS-485 数量要核对 |
| Siemens SIMATIC IOT2050 | TI AM6548（Cortex-A53）四核，2 GB，16 GB eMMC，Debian 系统，可配 RS-232/422/485 | 内存和存储偏小，适合点位少、不做本地全量存储的现场，不适合关口浸泡 |

### 4.3 不适合

- 32 位 ARM（armv7）网关：没有对应安装包。
- 只有 eMMC 且不能加固态盘、又要本地全量存储的机型：容量和寿命都不够。
- 没有 systemd 的精简系统（部分 Buildroot、OpenWrt 固件）：服务安装和看门狗用不了。

## 5. 浸泡用的延迟目标值（GATE-03）

GATE-03 要求读周期 p99 不超过网关目标值。开发环境（服务器级 x86 核）实测每台设备读周期 p99 为 10–36 毫秒（Modbus 设备一次周期要发十几个请求）。N97 单核性能比服务器核低一些，建议目标值：

- **x86_64（N97/N100）：读周期 p99 ≤ 60 毫秒，扰动窗口外存储积压 ≤ 2 批。**
- ARM64（A72/A76）：读周期 p99 ≤ 100 毫秒；A53 等 ARM 浸泡时按实测再定。

确认后写进验收文档第 4 节和浸泡命令（`report.py --p99-ms 60`）。

## 6. 决定（2026-12-24 已确认）

1. 浸泡用一台按 4.1 节配置的 x86_64 N97 / N100 无风扇工控机，安装 musl 版安装包。具体型号下单前按 4.1 节清单核对规格书。
2. GATE-03 目标值：x86_64 读周期 p99 ≤ 60 毫秒，扰动窗口外存储积压 ≤ 2 批。已写入验收文档第 4 节。
3. x86 浸泡通过、arm64 安装包在 CI 上验证后，再做一次 ARM64 浸泡（Seeed R1026-10 一类带 NVMe 的 CM4/CM5 网关，或 Revolution Pi Connect 5 加外接固态盘），机型届时再定。

## 7. 选定之后的后续工作

- glibc 版安装包改为在较老的系统上构建（例如 glibc 2.31 或 2.35），让它也能在 Debian 12、Ubuntu 22.04 上运行。在此之前现场统一用 musl 版。这是发布流程的改动，交给 Codex，在 GitHub Actions 恢复后验证。
- Actions 恢复后在 CI 上构建并冒烟验证 arm64 安装包，再做 ARM64 浸泡。

## 参考资料

- [Revolution Pi Connect 5 规格书](https://au.mouser.com/datasheet/3/5999/1/Datasheet_RevPi_Connect_5.pdf)
- [Seeed reComputer R1026-10](https://openelab.io/a/s/products/seeed-studio-recomputer-r1026-10-iot-gateway-controller-4gb-ram-64gb-emmc)、[R1025-10 评测](https://www.cnx-software.com/2024/05/20/seeed-studio-recomputer-r1025-10-industrial-iot-gateway-ethernet-rs485-4g-lte-lora-zigbee-wi-fi-ble/)
- [CompuLab IOT-GATE-RPI5](https://linuxgizmos.com/iot-gate-rpi5-is-a-fanless-raspberry-pi-cm5-gateway-with-rs485-and-can-fd/)
- [Siemens IOT2050 操作说明](https://cache.industry.siemens.com/dl/files/259/109963259/att_1275665/v1/iot2050_operating_instructions_en_en-US.pdf)、[IOT2050 Advanced 商品页](https://au.rs-online.com/web/p/iot-gateways/2017732)
- [Cincoze DA-1200](https://www.cnx-software.com/2024/04/01/cincoze-da-1200-fanless-industrial-embedded-computer-intel-n97-cpu-40-to-70c-temperature-range/)
- [Jetway B903DMTX](https://www.cnx-software.com/2025/12/26/jetway-b903dmtx-intel-n97-fanless-industrial-box-pc-features-10-usb-ports-four-db9-serial-interfaces/)
- [Nexcom NIFE 106](https://www.newegg.com/nexcom-106-a01-nife-industrial-computer/p/2NR-02K9-00004/questions)
- [Supermicro SYS-E100-14AM-L](https://supermicro.com/en/products/system/datasheet/sys-e100-14am-l)
