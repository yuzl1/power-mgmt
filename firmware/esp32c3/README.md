# ESP32-C3 节点固件

目标板：**ESP32-C3 Super Mini（4MB Flash）**  
构建环境：PlatformIO `espressif32@6.9.0`、Arduino-ESP32 `2.0.17`、ArduinoJson `7.x`  
当前固件版本：`2.0.2`

节点只负责可靠执行底层继电器动作与返回硬件状态，不判断目标电脑的操作系统是否可用。

## 1. 硬件约定与接线

### 1.1 引脚

| 用途 | GPIO | 说明 |
|---|---|---|
| POWER SW 继电器 | GPIO4 | 默认通道 0，低电平触发 |
| RESET SW 继电器 | GPIO5 | 可在配网页配置为通道 1 |
| 备用继电器 GPIO | GPIO0–7、10、20、21 | 可按配网 JSON 选择 |
| 板载 LED | GPIO8 | 多数 Super Mini 低电平点亮；若分配给继电器则自动禁用 LED |
| BOOT / 清除配置 | GPIO9 | 上电时不要强拉；长按 5s 清除 Wi-Fi 与节点配置 |

固件与后端禁止将以下引脚分配给继电器：

- GPIO9：BOOT 启动配置与配网复位。
- GPIO11–17：ESP32-C3 内部 Flash。
- GPIO18–19：USB Serial/JTAG。

一个节点最多支持 16 路通道（编号 `0..15`），GPIO 不得重复。

### 1.2 供电与继电器

- 板上 5V 脚是 USB VBUS / 外部 5V 电源轨，**不是 GPIO**。
- 板上 3V3 脚是板载 LDO 输出，只能提供 3.3V；不要用 GPIO 给继电器线圈供电。
- GPIO 全部是 3.3V 逻辑，**禁止输入 5V**。
- 5V 光耦隔离继电器模块的线圈使用稳定 5V（可由确认余量后的板载 5V 或独立 5V 电源供电）。
- ESP32-C3 GPIO 只输出 3.3V 控制信号到继电器 IN。模块必须支持 3.3V 高/低电平触发；不支持时需要增加 NPN/MOS 管驱动，禁止直接用 GPIO 驱动 5V 线圈。
- 继电器输出端必须是无源机械干接点 COM/NO/NC。
- 建议在继电器 IN 与控制地之间按有效电平方向加 10k 上拉/下拉，保证复位或未驱动时不误动作。

### 1.3 电脑侧

- 笔记本：单路继电器 COM/NO 并联到电源微动开关两个焊盘，原按键保留。
- 台式机单路：COM/NO 并联到主板 F_PANEL 的 POWER SW / PWRBTN。
- 台式机双路：一路接 POWER SW，另一路接 RESET SW / RST。
- **禁止**向笔记本电源键焊盘或主板 POWER SW / RESET SW 输出 3.3V/5V。
- 继电器光耦输入侧与触点侧保持隔离；**禁止把 ESP32-C3 GND 与电脑主板 GND 强制相连**。
- 多路继电器建议使用独立稳定 5V，只与 ESP32-C3 输入侧共地。

## 2. 固件架构

- 首次启动或 NVS 无有效 Wi-Fi 时进入 AP 配网模式，提供强制门户；已配网设备可由 GPIO9 短按或串口 CLI 临时进入配网 AP，不清除原配置。
- 配网 AP 为 `PowerNode-XXXXXX`（MAC 后 3 字节），默认开放且不设置密码；本地管理页 `/manage` 另需独立设备管理员密码，默认 `admin`。管理员密码可通过 PlatformIO `build_flags` 中的 `POWER_NODE_ADMIN_PASSWORD` 编译宏覆盖，不写入日志、不回显、不会因为连上 AP 就获得管理权限。
- STA 连网后启动 mDNS：`http://powernode-xxxxxx.local/manage`，同时也可以访问设备 IP 的 `/manage`；AP 模式下强制门户跳到 `http://192.168.4.1/manage`。
- 本地管理页支持扫描附近 2.4GHz Wi-Fi：显示 SSID、RSSI、信道和加密类型，点击 SSID 自动填入表单并聚焦密码框，仍可手动输入；扫描通过管理员会话调用 `GET /manage/wifi-scan`，在 AP+STA 模式下保持配网 AP 可用。
- GPIO9 短按 50ms–2s 临时打开 5 分钟配网 AP（保留原配置，超时或点击退出恢复原 Wi-Fi）；连接失败 60 秒后也会临时开启临时 AP。长按 5 秒释放继电器、清空 NVS 并重启。
- 串口 CLI（115200）：`help`、`status`、`portal`、`reconnect`、`wifi-reset`（仅清 Wi-Fi、保留节点身份/Token）、`factory-reset`（清 NVS）；不输出任何密码或 Token。
- 配置以二进制双槽 `cfg_a` / `cfg_b` 加 `cfg_active` 保存在 NVS，带 magic、格式版本和 CRC32；单槽损坏时可回退到另一槽。
- 候选 Wi-Fi 使用独立 NVS 项：远程/本地修改 Wi-Fi 时先保存候选配置，重启后优先尝试 25 秒；失败自动回滚旧正式配置，成功后提升并清除候选，不会直接覆盖唯一配置。
- 自动注册：联网并校时后，节点使用一次性 Enrollment Token 签名调用管理端 `POST /api/v1/nodes/enroll`；管理端按 MAC 幂等创建节点，返回独立 Node Token、Force Token 与心跳间隔，节点写入 NVS 并清除 Enrollment Token。
- 心跳：节点周期性签名 `POST /api/v1/nodes/announce`，上报 IP、MAC、RSSI、固件版本、通道状态与 80 端口；管理端据此更新在线状态、固件版本、拓扑和 MAC→IP 候选。
- 远程改 Wi-Fi：管理端签名 `POST /wifi`；节点只在无继电器脉冲在执行时接受，写入候选配置后约 1.5 秒重启尝试。
- OTA：管理端签名 `POST /ota`，节点从管理端一次性下载地址拉取应用镜像，校验大小与 SHA-256，写入非活动 OTA 分区并重启；`GET /ota/status` 返回进度/结果。
- 每个通道可配置 `gpio`、`active_level`、`idle_level`、`pulse_ms`、`max_pulse_ms`。
- 短脉冲 `duration_ms` 范围为 10ms 到 `min(channel.max_pulse_ms, 1000ms)`。
- 强制关机 `duration_ms` 仅允许 4000–6000ms，不做静默夹紧。
- 上电初始化时将全部通道写为 `idle_level`；脉冲由 5ms 高优先级 FreeRTOS 守护任务到期恢复，`loop()` 同时调用 `tick()` 作为兜底。
- 启用 8s `esp_task_wdt`，守护任务与 `loop()` 持续喂狗。
- 同通道忙返回 `409 CHANNEL_BUSY`，不同通道可并行；`request_id` 缓存相同请求的响应，重复请求幂等返回，内容冲突返回 `409`。
- NVS 配置也可通过 GPIO9 长按 5s 清除；启动阶段不会对 GPIO9 强拉电平。

## 3. 编译

### 3.1 推荐：项目脚本

```bash
cd firmware/esp32c3
./build.sh
```

`build.sh` 会：

1. 查找 `PIO_BIN`、项目内 `.tools/platformio/bin/pio`、PATH 中的 `pio` 或 `~/.platformio/penv/bin/pio`。
2. 执行 `pio run -e esp32c3`。
3. 收集 `bootloader.bin`、`partitions.bin`、`boot_app0.bin`、应用固件 `powernode.bin`。
4. 使用 esptool 5.x 的 `--chip esp32c3 merge-bin` 生成 `powernode-c3-4mb-<version>.bin`。
5. 生成并校验 `dist/manifest.json`。

当前 `platformio.ini`：

```ini
[platformio]
default_envs = esp32c3

[env:esp32c3]
platform = espressif32@6.9.0
board = esp32-c3-devkitm-1
framework = arduino
board_build.flash_mode = dio
board_upload.flash_size = 4MB
board_build.partitions = partitions_powernode.csv
monitor_speed = 115200
monitor_filters = esp32_exception_decoder
lib_deps =
    bblanchon/ArduinoJson@^7.2.0
build_flags =
    -DCORE_DEBUG_LEVEL=2
    -DARDUINO_USB_MODE=1
    -DARDUINO_USB_CDC_ON_BOOT=1
```

### 3.2 构建产物（`dist/`）

| 文件 | Flash 偏移 | 说明 |
|---|---:|---|
| `bootloader.bin` | `0x0` | ESP32-C3 二级引导 |
| `partitions.bin` | `0x8000` | 分区表 |
| `boot_app0.bin` | `0xE000` | Arduino OTA 启动选择数据 |
| `powernode.bin` | `0x10000` | 应用固件 |
| `powernode-c3-4mb-2.0.2.bin` | `0x0` | 合并镜像，约 1.04MB；仅首次刷写 |
| `manifest.json` | — | 角色、偏移、大小、SHA-256、版本、构建时间与 `ota_supported` |

精确大小与 SHA-256 以 `dist/manifest.json` 为准。当前 `manifest.json` 的 `ota_supported` 为 `true`。

当前 2.0.2 真实构建记录（Flash 74.4%）：

- 应用 `powernode.bin`：1,024,608 bytes。
- 合并镜像 `powernode-c3-4mb-2.0.2.bin`：1,090,144 bytes。

## 4. 分区表

`partitions_powernode.csv` 使用 4MB Flash，启用双 OTA 槽：

```csv
# Name,   Type, SubType, Offset,   Size,     Flags
nvs,      data, nvs,     0x9000,   0x5000,
otadata,  data, ota,     0xE000,   0x2000,
app0,     app,  ota_0,   0x10000,  0x140000,
app1,     app,  ota_1,   0x150000, 0x140000,
spiffs,   data, spiffs,  0x290000, 0x160000,
coredump, data, coredump,0x3F0000, 0x10000,
```

- NVS：`0x9000`，20KB，保存 Wi-Fi/候选 Wi-Fi、节点 ID、Token、Force Token、Enrollment Token、允许来源 CIDR 与通道配置。
- `app0` / `app1`：各 1.25MB；串口默认写入 `app0`，OTA 由 `Update` 写入非活动槽并通过 `otadata` 切换。
- OTA 应用镜像 `powernode.bin` 约 1.0MB，小于单槽 1.25MB；`blob` 上传接口限制为 1,310,720 bytes。
- 2MB Flash 板卡不能使用此分区表。

## 5. 刷写

需要 esptool 5.x。首先确认芯片与 Flash：

```bash
python3 -m esptool --chip esp32c3 --port /dev/ttyACM0 flash-id
```

### 5.1 推荐：脚本

```bash
cd firmware/esp32c3
./flash.sh full /dev/ttyACM0      # 合并镜像写 0x0，覆盖 NVS
./flash.sh app  /dev/ttyACM0      # 应用写 0x10000，保留 NVS
```

`flash.sh` 会先执行 `manifest.py verify`，校验全部产物的存在性、大小与 SHA-256。也可设置 `DIST`、`ESPTOOL_BIN`、`PORT`、`BAUD`。

### 5.2 手动 esptool 5.x 命令

首次刷写合并镜像（会覆盖 NVS）：

```bash
python3 -m esptool --chip esp32c3 --port /dev/ttyACM0 --baud 460800 \
  --before default-reset --after hard-reset \
  write-flash --flash-mode dio --flash-freq 80m --flash-size 4MB \
  0x0 dist/powernode-c3-4mb-2.0.2.bin
```

分项刷写（首次安装或需要重建分区表时）：

```bash
python3 -m esptool --chip esp32c3 --port /dev/ttyACM0 --baud 460800 \
  --before default-reset --after hard-reset \
  write-flash --flash-mode dio --flash-freq 80m --flash-size 4MB \
  0x0     dist/bootloader.bin \
  0x8000  dist/partitions.bin \
  0xE000  dist/boot_app0.bin \
  0x10000 dist/powernode.bin
```

仅更新应用（保留 NVS）：

```bash
python3 -m esptool --chip esp32c3 --port /dev/ttyACM0 --baud 460800 \
  --before default-reset --after hard-reset \
  write-flash --flash-mode dio --flash-freq 80m --flash-size 4MB \
  0x10000 dist/powernode.bin
```

擦除整片：

```bash
python3 -m esptool --chip esp32c3 --port /dev/ttyACM0 erase-flash
```

合并镜像手动生成命令（esptool 5.x）：

```bash
python3 -m esptool --chip esp32c3 merge-bin \
  --flash-mode dio --flash-freq 80m --flash-size 4MB \
  -o dist/powernode-c3-4mb-2.0.2.bin \
  0x0 dist/bootloader.bin \
  0x8000 dist/partitions.bin \
  0xE000 dist/boot_app0.bin \
  0x10000 dist/powernode.bin
```

进入下载模式：多数 Super Mini 可自动复位；失败时按住 BOOT（GPIO9）再插 USB 或按 RST，然后松开。Linux 串口权限：`sudo usermod -aG dialout "$USER"`；macOS 设备通常是 `/dev/cu.usbmodem*`。

## 6. 首次配网

1. 先在管理端“节点管理 → 自动注册”创建一个 Enrollment Token（设置名称、有效期、最大使用次数、来源 CIDR）；ID 与 Token 只在创建时显示一次，妥善保存，勿写入公开仓库。
2. 刷写并重启节点。未配置时 LED 快闪，启动开放 AP `PowerNode-XXXXXX`（无密码）；手机/电脑连接该 AP，强制门户会跳到 `http://192.168.4.1/manage`。
3. 在本地管理页输入设备管理员密码（默认 `admin`），进入首次配网表单并填写：
   - Wi-Fi SSID / 密码（仅 2.4GHz；可点击“扫描附近 2.4GHz Wi-Fi”后在结果中点击 SSID 自动填入，密码仍需手动输入，也支持手动填写；开放网络密码可留空）。
   - 中心服务地址（仅 HTTP origin，默认已填 `http://powerd.local`；也可填写 `http://<管理端IP>:<端口>`，不带路径）。
   - Enrollment Token ID 与 Enrollment Token。
   - 节点名称（留空时使用 `PowerNode-XXXXXX`）、允许来源 IPv4 CIDR、继电器通道 JSON。
4. 保存后配置写入 NVS，约 1.5 秒后自动重启并连接 Wi-Fi。
5. 节点通过管理端 `/api/v1/time` 或 SNTP 校时，签名调用 `POST /api/v1/nodes/enroll` 自动注册；管理端按 MAC 幂等创建节点，返回 `node_id`、独立普通 Token、Force Token 与心跳间隔。节点将这些凭据写入 NVS，并清除 Enrollment Token；无需在管理端手动创建节点或抄写 Token。
6. 注册成功后节点启动心跳 `POST /api/v1/nodes/announce`；管理端节点页会显示 IP、MAC、RSSI、固件版本、心跳、通道状态与端口。
7. 已有节点的本地管理入口：STA 连网后访问 `http://powernode-xxxxxx.local/manage` 或 `http://<节点IP>/manage`，仍用设备管理员密码登录。AP 模式下访问 `http://192.168.4.1/manage`。
8. 临时配网与恢复：
   - GPIO9 短按 50ms–2s：临时打开配网 AP 5 分钟，**不清除原配置**；超时或点击“退出配网 AP 并恢复 Wi-Fi”后重新连接原 Wi-Fi。
   - Wi-Fi 连续失败 60 秒：自动临时打开配网 AP，保留原配置。
   - 串口 115200 CLI：`portal` 开临时 AP，`reconnect` 恢复 Wi-Fi，`wifi-reset` 只清 Wi-Fi 并保留节点身份/Token，`factory-reset` 清空全部 NVS。
   - 长按 GPIO9 5 秒：释放全部继电器、清空 NVS 并重启。

节点签名请求依赖正确时间；未校时返回 `503 CLOCK_NOT_SYNCED`。节点应能访问管理端 `server_url` 与 `<server_url>/api/v1/time`（管理端默认 `http://powerd.local`）。

### 6.1 管理端远程改 Wi-Fi

1. 在管理端节点页点击“修改 Wi-Fi”，填写新 SSID/密码并确认。
2. 管理端以节点普通 Token 签名调用 `POST /wifi`，请求体包含 `ssid`、`password`（开放网络为空串）、`request_id`。
3. 节点检查当前无继电器脉冲执行，然后把候选配置保存到独立 NVS 项，约 1.5 秒后重启；原正式配置保持不变。
4. 节点启动后先尝试候选配置，最多等待 25 秒；连接成功则提升为正式配置并清除候选，连接失败则回滚旧正式配置并重新连接。
5. 如果新 Wi-Fi 连续失败导致后续 60 秒无法联网，节点自动开启临时配网 AP，保留原配置供本地恢复。

### 6.2 管理端 OTA

1. 在节点管理页上传 `powernode.bin`（不是合并镜像；首字节须为 ESP32 应用魔数 `0xE9`，最大 1,310,720 bytes），填写版本号。
2. 选择固件并点击触发 OTA；管理端为本次下载生成 10 分钟有效、一次性 capability URL，签名调用 `POST /ota`。
3. 节点下载镜像，校验 Content-Length、总大小与 SHA-256；成功后写入非活动 OTA 槽并重启，失败则中止更新且保留当前槽。
4. 管理端轮询 `GET /ota/status` 展示 `queued/downloading/verifying/success/failed` 与已下载字节数。
5. OTA 下载地址由 `server.public_url` 或请求 Host 生成，默认是 `http://...`；节点当前使用 HTTP 下载，HTTPS 管理反代场景需确保节点能访问对应 HTTP 下载地址，否则 OTA 会失败。新镜像完成初始化后会调用 `esp_ota_mark_app_valid_cancel_rollback()` 确认启动；若 bootloader 启用 rollback，确认前掉电或重启会回滚旧槽。该回滚路径仍需在真实 ESP32-C3 上验证。

## 7. 固件 HTTP 接口

节点 API 与本地管理页共用 80 端口。除 `/health` 外，节点 API 均使用 HMAC 签名鉴权。

| 方法 | 路径 | Token | 说明 |
|---|---|---|---|
| GET | `/health` | 无 | 存活探针 |
| GET | `/status` | 普通 Token | 固件版本、IP/MAC/RSSI、Wi-Fi SSID、运行时长、看门狗、端口、通道状态 |
| POST | `/power/pulse` | 普通 Token | 短按 POWER SW，校验 `active_level` |
| POST | `/reset/pulse` | 普通 Token | RESET 脉冲 |
| POST | `/force-off` | **Force Token** | 4000–6000ms 长按，独立权限 |
| POST | `/relay/release` | 普通 Token | 立即恢复到 `idle_level`，幂等 |
| POST | `/wifi` | 普通 Token | 保存候选 Wi-Fi、重启尝试并自动回滚 |
| POST | `/ota` | 普通 Token | 开始 OTA 下载与校验 |
| GET | `/ota/status` | 普通 Token | OTA 进度/状态 |

本地配网页（设备管理员密码会话 Cookie，非节点 Token）：

| 方法 | 路径 | 说明 |
|---|---|---|
| GET/POST | `/manage`、`/manage/login`、`/manage/logout` | 管理页与管理员登录 |
| GET | `/manage/status` | 读取本地状态 |
| GET | `/manage/wifi-scan` | 扫描附近 2.4GHz Wi-Fi（需管理员会话） |
| POST | `/manage/config` | 首次配网或保存候选 Wi-Fi |
| POST | `/manage/wifi-reset` | 清除 Wi-Fi、保留节点身份 |
| POST | `/manage/portal/exit` | 退出临时 AP 并恢复 Wi-Fi |

尚未提供 `/config/channels` 和 `/reboot`，也不支持节点 HTTPS 服务端。

### 鉴权与防重放

请求头：

```text
X-Node-Id:  节点 ID
X-Timestamp: Unix 毫秒时间戳
X-Nonce:     随机串（最长 128 个可见 ASCII 字符）
X-Signature: HMAC-SHA256 十六进制
```

签名规范：

```text
canonical = METHOD + "\n" + PATH + "\n" + X-Timestamp + "\n" + X-Nonce + "\n" + sha256_hex(body)
signature = hmac_sha256(token, canonical)
```

- 时间戳允许偏差 ±300 秒。
- Nonce 与 `request_id` 在 10 分钟窗口内去重；相同 `request_id` 与相同请求返回缓存响应，不同请求内容返回 `409 REQUEST_ID_REUSED`。
- `allow_cidrs` 按请求源 IPv4 地址过滤。
- 普通操作使用普通 Token，`/force-off` 必须使用独立 Force Token。
- 请求体最大 4096 字节。

### `/status` 响应示例

```json
{
  "ok": true,
  "node_id": "pc-desk-1",
  "name": "书房台式机节点",
  "firmware": "2.0.2",
  "ip": "192.168.1.42",
  "mac": "AA:BB:CC:DD:EE:FF",
  "rssi": -61,
  "wifi_ssid": "Lab-2.4G",
  "portal_active": false,
  "uptime_ms": 3820000,
  "max_pulse_ms": 1000,
  "wdt": { "enabled": true, "timeout_ms": 8000 },
  "ports": [
    { "port": 80, "transport": "tcp", "service": "http", "state": "listening" }
  ],
  "channels": [
    {
      "channel": 0,
      "gpio": 4,
      "name": "POWER",
      "idle_level": 1,
      "active_level": 0,
      "level": 1,
      "busy": false,
      "busy_until_ms": null,
      "pulses": 37,
      "last_pulse_ms": 150,
      "fault": false
    }
  ]
}
```

### `/power/pulse` 请求

```json
{
  "channel": 0,
  "duration_ms": 150,
  "active_level": 0,
  "request_id": "01J..."
}
```

响应（HTTP 立即返回并调度，实际由守护任务到期恢复）：

```json
{
  "ok": true,
  "request_id": "01J...",
  "channel": 0,
  "applied_ms": 150,
  "scheduled": true,
  "busy_until_ms": 12345678
}
```

短脉冲超出通道/节点上限会被夹紧到允许的最大值，超时、错通道、忙、电平不匹配会返回错误。`/force-off` 的 `duration_ms` 超出 4000–6000ms 则直接拒绝。

## 8. 安全限制与后续

- 已启用 8s task watchdog、5ms 守护任务、上电 idle、请求限长、HMAC/时间戳/Nonce/request_id 防重放、来源 CIDR、独立 Force Token。
- NVS 配置通过双槽与 CRC32 降低掉电写入损坏风险。
- 已实现开放配网 AP、独立管理员密码、本地 Wi-Fi 扫描与点选自动填入 SSID、强制门户、mDNS、串口 CLI、候选 Wi-Fi 回滚、自动注册、心跳、OTA 和远程改 Wi-Fi。
- 尚未实现节点 HTTPS 服务端、POWER LED 光耦探测；OTA 启动确认/自动回滚需要在真实 ESP32-C3 上进一步验证。
- 配网 AP 默认无密码，管理员默认密码 `admin` 位于公开源码中，仅适合可信实验环境；生产使用前应通过编译宏更改管理员密码或为设备单独构建。
