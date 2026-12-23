# power-mgmt — 鲁班猫多设备远程电源管理

面向 **鲁班猫 RV1106（32 位 ARMv7 Linux）** 的轻量远程电源管理系统。中心服务用 Rust + Axum + SQLx/SQLite，前端用 Vue 3 + Vite + TypeScript + Naive UI，ESP32-C3 Super Mini 节点使用 Arduino 框架。

当前代码已实现设备与节点管理、混合驱动、动态动作/探测器编排、实时状态、操作日志、鉴权、节点自动注册、远程 Wi-Fi 切换、双槽 OTA、端口/GPIO/拓扑/MAC→IP 发现，以及本地/节点/固件与 GitHub Release 构建工具。**中心服务与 Linux 软件路径在真实 Luckfox Pico RV1106 上验证**；真实 ESP32-C3、光耦继电器、主板/笔记本按键、串口/HID 继电器仍需按硬件台架步骤完成最终联调。自动测试使用 SQLite 内存数据库与 Mock，不代表真实硬件无故障。

## 已实现范围

- **本地执行面**：`local_gpio`（Linux `gpio-cdev`，可配置 gpiochip/line/电平/脉冲）、USB LCUS 串口继电器、USB HID 继电器。
- **分布式执行面**：`esp32c3_node`，一个节点支持最多 16 路通道；管理端 HMAC-SHA256 签名、时间戳窗口、Nonce 防重放、`request_id` 去重、独立 Force Token。
- **其他驱动**：WOL、SSH 系统侧关机/重启、HTTP Webhook、MQTT、结构化参数自定义脚本（默认禁用，开启需确认风险）。
- **状态探测**：Ping、TCP、SSH、HTTP、自定义脚本，以及预留的 `esp_led`/`gpio_input`；支持 `any_online`、`all_online`、`priority`、`weighted` 聚合。
- **安全与运行时**：Argon2id 密码、JWT + 轮换刷新令牌、RBAC、AES-256-GCM 机密库、设备级互斥锁、1000ms 短脉冲上限、4000–6000ms 强制关机长按、配置热加载、状态变化 WebSocket 推送。
- **Web 面板**：设备列表/编辑、动态动作与探测器编辑、节点管理/通道测试/配网信息、实时仪表盘、日志、设置、用户与机密管理。
- **ESP32-C3 固件 2.0.2**：开放配网 AP（无密码）、本地管理员默认密码 `admin`、本地配网页扫描 2.4GHz Wi-Fi 并点选自动填入 SSID、强制门户、mDNS、串口 CLI、GPIO9 短按临时配网/长按 5s 恢复出厂、候选 Wi-Fi 失败自动回滚、Enrollment Token 自动注册、心跳、双槽 NVS（CRC32）、签名远程改 Wi-Fi、SHA-256 校验 OTA、5ms 高优先级继电器守护任务、8s task watchdog、GPIO8 状态 LED、多路继电器。
- **发现与拓扑**：展示服务端与节点被占用端口、rv1106 引脚与 PWM/GPIO 映射、每台设备由哪路继电器/GPIO 控制、Wi-Fi 接口及候选节点；MAC→IP 按静态映射、节点心跳、DHCP lease、ARP、neighbor、手工关联依次解析。
- **部署与升级**：Rust 单二进制内嵌 Vue 并通过 `embed-web` 发布，内嵌 mDNS responder（默认发布 `http://powerd.local`，监听端口默认 `80` 可配置），自带 HTTPS 自更新（SHA-256、重启健康检查、失败回滚）；提供 systemd、Buildroot SysV init、udev、nginx TLS 示例、ARMv7 交叉构建、ESP32-C3 固件与 RV1106 SD 卡镜像的 GitHub Actions 构建。

## 目录

```
power-mgmt/
├── crates/
│   ├── power-core/       # 驱动/探测器 trait、策略、协议
│   ├── power-store/      # SQLite、迁移、加密、密码
│   ├── power-drivers/    # 本地 GPIO/串口/HID、ESP32、WOL/SSH/Webhook/MQTT/脚本
│   ├── power-probes/     # Ping/TCP/SSH/HTTP/脚本探测器
│   ├── power-service/    # 动作执行、锁、调度、状态聚合、事件
│   ├── power-api/        # Axum REST/WebSocket、JWT/RBAC
│   └── powerd/           # 可执行文件与内嵌 Web 服务
├── web/                  # Vue 3 前端
├── firmware/esp32c3/     # ESP32-C3 固件、分区表、build.sh、flash.sh、dist/
├── tools/powerd-mock-node/ # ESP32 节点协议模拟器
├── deploy/               # systemd、env、udev、nginx、安装脚本
├── scripts/              # check.sh、build-armv7.sh
└── docs/                 # 设计文档、开发计划、SQLite DDL
```

## 本地构建与验证

要求：Rust（stable）、Node.js/npm；构建固件还需要 PlatformIO 与 esptool 5.x。项目内 `.tools/platformio/bin/pio` 会被自动发现。

```bash
# Rust 格式、Clippy、测试与前端构建
./scripts/check.sh

# 同时强制真实编译 ESP32-C3 固件并重新生成 dist/
CHECK_FIRMWARE=1 ./scripts/check.sh
```

单独构建前端或内嵌 Web 的可执行文件：

```bash
cd web
npm ci
npm run build
cd ..
cargo build --locked -p powerd --features embed-web
```

本地运行（示例使用项目内临时目录；首次启动会自动创建管理员，密码至少 8 位）：

```bash
mkdir -p .local-data
POWERD_BIND=127.0.0.1:8080 \
POWERD_DB="$PWD/.local-data/powerd.db" \
POWERD_MASTER_KEY_FILE="$PWD/.local-data/master.key" \
POWERD_JWT_KEY_FILE="$PWD/.local-data/jwt.key" \
POWERD_COOKIE_SECURE=false \
POWERD_ADMIN_USERNAME=admin \
POWERD_ADMIN_PASSWORD='replace-with-a-long-password' \
cargo run --locked -p powerd --features embed-web -- serve
```

开发前端时可在 `web/` 执行 `npm run dev`，Vite 会把 `/api` 代理到 `127.0.0.1:8080`。

## ARMv7 交叉编译与部署

目标板是 32 位 ARMv7，不是 ARM64。`scripts/build-armv7.sh` 默认构建 `armv7-unknown-linux-musleabihf`，并生成 `dist/powerd-<version>-armv7-musleabihf` 与 `.sha256`。

`dist/` 中会生成 `powerd-0.1.0-armv7-musleabihf` 与对应 `.sha256`。GitHub Release 将其固定命名为 `powerd-armv7-musleabihf`，并附 `VERSION` 与 `SHA256SUMS`；`powerd self-update` 从 Release 的 `VERSION`、二进制与 `.sha256` 完成 HTTPS 升级。

```bash
rustup target add armv7-unknown-linux-musleabihf
# 推荐在 PATH 中提供 Zig（本产物使用 Zig 0.17.1 + Rust 自带 rust-lld 编译）
# 也支持已安装的 cargo-zigbuild、cross 或系统配置的交叉链接器
./scripts/build-armv7.sh
```

在板端安装（`install.sh` 会自动识别 systemd 与 Buildroot/BusyBox SysV init）：

```bash
# systemd 发行版
sudo POWERD_BIN=/path/to/powerd-<version>-armv7-musleabihf ./deploy/install.sh
sudo editor /etc/powerd/powerd.env   # 替换占位管理员密码；按需调整监听地址
sudo systemctl enable --now powerd
journalctl -u powerd -f

# Buildroot / BusyBox SysV init
sudo POWERD_BIN=/path/to/powerd-<version>-armv7-musleabihf ./deploy/install.sh
sudo editor /etc/powerd/powerd.env   # 替换占位管理员密码；按需调整监听地址
sudo /etc/init.d/powerd start
tail -f /var/log/powerd.log
```

`deploy/powerd.service` 使用 `powerd serve`、`/etc/powerd/powerd.env` 与 `/var/lib/powerd` 保存数据库、master key 与 JWT key。RV1106/Buildroot 首次安装默认监听 `0.0.0.0:80`，启用内嵌 mDNS 并发布 `http://powerd.local`；systemd 通过 `CAP_NET_BIND_SERVICE` 允许非 root 服务绑定 80，Buildroot init 会在启动期间临时降低 `net.ipv4.ip_unprivileged_port_start` 并在监听成功后恢复。初始管理员凭据只写入 root 可读的 `/root/powerd-admin-password.txt`，服务启动后从 `powerd.env` 移除 bootstrap 密码。udev 规则授予 `powerd` 组访问 GPIO、串口与 HID 设备的权限。

### 服务端 mDNS 与端口配置

`powerd` 内嵌 mDNS responder，不依赖板端 Avahi，也不会因为 DHCP 地址变化而需要手动改 IP；地址记录会随本机网络接口变化自动更新。

```dotenv
POWERD_BIND=0.0.0.0:80          # 默认 80，可改成例如 0.0.0.0:18080
POWERD_MDNS_ENABLED=true        # 非 loopback 监听默认开启；反向代理 HTTPS 模式可关闭
POWERD_MDNS_HOSTNAME=powerd     # 发布为 powerd.local，同局域网多实例请用不同名称
# POWERD_MDNS_PORT=80           # 可选；不设置时使用 POWERD_BIND 的实际端口
```

默认访问地址为 `http://powerd.local`，不需要输入 IP 或 `:80`。如果绑定改为 `18080` 且未设置 `POWERD_MDNS_PORT`，启动日志会给出实际地址 `http://powerd.local:18080`。已有 `/etc/powerd/powerd.env` 会在升级时保留；把其中 `POWERD_BIND` 改为 `0.0.0.0:80` 并重启服务即可去掉端口。建议同时在管理端系统设置把 `server.public_url` 设为 `http://powerd.local`，这样节点 OTA 下载地址也会使用 mDNS 域名。

如果修改了监听端口，请同步调整 `/etc/powerd/upgrade.env` 的 `POWERD_UPDATE_HEALTH_URL`（默认 `http://127.0.0.1/api/v1/health`，对应 80 端口），并重启 `powerd-upgrade`，避免自动更新后的健康检查仍访问旧端口。

限制：mDNS 只适用于同一二层局域网/VLAN，路由器开启 AP 隔离或客户端隔离时会失效；`.local` 在 macOS/iOS/Windows 和当前 ESP32-C3 Arduino/lwIP 配置下可用，部分 Android 浏览器或未安装 mDNS resolver 的 Linux 可能仍需使用 IP 兜底。内置服务记录为 `_http._tcp.local.`，不适合直接宣告 HTTPS 反向代理；TLS 模式请关闭 mDNS 或让反向代理单独提供 mDNS。

Buildroot 环境使用 `/etc/init.d/powerd`（并链接为 `/etc/init.d/S99powerd`）及 `/etc/udev/rules.d/99-powerd-buildroot.rules`；服务日志写入 `/var/log/powerd.log`（该板 `/var/log` 指向 tmpfs，重启后清空）。SD 镜像中自动更新由 `/etc/init.d/S99powerd-upgrade` 调用 `/usr/local/sbin/powerd-upgrade loop`；`/etc/powerd/upgrade.env` 默认启用每日检查，板端无 curl/openssl 也能通过内置 rustls 访问 GitHub HTTPS。

### GitHub 构建与自动升级

推送 `v*` tag 后，[`.github/workflows/release.yml`](.github/workflows/release.yml) 自动构建并发布：

- ARMv7 `powerd-armv7-musleabihf` 与 SHA-256；
- ESP32-C3 首次刷写合并镜像、OTA 应用镜像与 `manifest.json`；
- 基于 `yuzl1/RV06_03_Linux_SDK` 的 RV1106 SD 卡镜像（独立耗时任务，完成后追加到同一个 Release）。

板端手动检查/应用：

```bash
/usr/local/sbin/powerd-upgrade check
/usr/local/sbin/powerd-upgrade apply
/usr/local/bin/powerd self-update check
```

`powerd self-update` 会读取 `/etc/powerd/upgrade.env` 中的 `POWERD_UPDATE_*`，经 HTTPS 下载 `VERSION`、二进制与 `.sha256`，校验哈希和 `--version` 后原子替换并保留 `.prev`，重启 `powerd` 并轮询健康接口；失败自动回滚旧二进制。rootfs/内核升级仍通过重新刷写 SD 镜像完成。

### RV1106 实机台架记录

以下记录来自 Luckfox Pico RV1106（Buildroot 2024.02.10、Linux 5.10.160、ARMv7 hard-float）的真实板端测试，测试网络地址为 `10.10.10.115`：

- 已安装 `/usr/local/bin/powerd`、`/etc/powerd/powerd.env` 与 `/etc/init.d/powerd`（`S99powerd`），数据位于 `/var/lib/powerd`；因板端 `8080` 被 `one-kvm` 占用，服务监听 `0.0.0.0:18080`。
- Web 首页、`/api/v1/health`、本地账号 JWT 登录、`/api/v1/auth/ws-ticket` 与板端 WebSocket 握手均验证通过；管理员 bootstrap 环境变量已从 `powerd.env` 移除，初次凭据保存在 root-only 文件 `/root/powerd-admin-password.txt`。
- 原生 Ping 使用 Linux `SOCK_DGRAM` + `IPPROTO_ICMP`（结果标记 `linux_icmp_dgram`），不再依赖 BusyBox `ping`；初始化脚本会把 `powerd` 的 gid 合并进 `net.ipv4.ping_group_range`。已验证本地 Ping、TCP 开放/关闭端口、状态聚合与后台定时刷新。
- `local_gpio` 对 `/dev/gpiochip0` 的 line 17 完成 150ms 短脉冲、150ms 复位脉冲和 5000ms 强制关机长按；同时验证了缺少确认、设备名不匹配、超过最大脉冲时长、并发请求冲突与 idle 电平恢复。
- 每次本地 GPIO 脉冲由独立 `powerd __gpio-pulse` 助手进程执行，主服务退出后助手继续完成剩余时长并释放 GPIO。已实测主 `powerd` 在 5s 长按期间收到 `SIGTERM` 和 `SIGKILL` 时，助手仍坚持到脉冲结束，随后 `gpioinfo` 显示 line 17 回到 `unused output`。
- **测试边界**：上述 GPIO 验证只覆盖 Linux `gpio-cdev` 占用/释放与软件状态机，没有连接光耦隔离继电器、台式机 POWER SW/RESET SW 或笔记本电源微动开关，也没有用示波器/万用表测量真实电平或机械动作；ESP32-C3、USB 串口继电器和 USB HID 继电器未做实物联调。

## 电脑 IP 发现与拓扑

管理端不依赖某个品牌路由器的私有 API。推荐给受控电脑分配 **DHCP 静态租约（按 MAC 固定 IP）**，并让管理端从标准网络事实中自动发现：

1. `/api/v1/topology` 汇总服务端网络接口、监听/占用端口、rv1106 GPIO/PWM 引脚模板、节点通道、设备动作探测与 Wi-Fi 信息。
2. `/api/v1/network/peers?mac=...` 与拓扑页的 `peers` 展示 MAC 到 IP 的候选与置信度，优先级为：静态映射 `100` → ESP32 心跳上报 `96` → dnsmasq/Kea DHCP lease `90` → `/proc/net/arp` `80` → `ip neigh` `76/68` → 手工设备关联 `70`。
3. 节点自动注册时按 MAC 幂等创建，并保存 IP、RSSI、固件版本、心跳和端口；后续心跳 IP 变化会自动更新节点地址与候选关系。
4. 如果现有 rv1106/OpenWrt 路由器提供 DHCP lease 文件或标准服务，可把它挂载为 `/var/lib/misc/dnsmasq.leases` 或配置 Kea lease 路径供服务端读取。厂商路由器 API、SSH 抓取 ARP 或 SNMP 只适合作为后续可选适配器，不应成为主链路。
5. 对没有心跳/租约的设备，可用设备编辑中的 WOL MAC 关联或手动选择 peer；拓扑页会同时保留候选来源和置信度，避免把猜测当成事实。

需要显式指定租约文件或静态映射时，在 `/etc/powerd/powerd.env` 中设置（示例见 [`deploy/powerd.env.example`](deploy/powerd.env.example)）：

```dotenv
# dnsmasq 与 Kea CSV 路径可用冒号分隔；默认会检查常见路径
POWERD_DHCP_LEASES=/var/lib/misc/dnsmasq.leases:/var/lib/kea/kea-leases4.csv
# MAC=IP,主机名；多条用分号分隔
POWERD_STATIC_PEERS=aa:bb:cc:dd:ee:ff=10.0.0.10,office-pc;11:22:33:44:55:66=10.0.0.11
```

服务端读取的是本机实际网络命名空间；如果电脑和 RV1106 在不同 VLAN/网段，路由器上的 ARP/租约不会出现在板端，此时应优先使用 DHCP 静态租约配合静态映射，或在后续接入路由器适配器。

## ESP32-C3 固件

固件目录为 [`firmware/esp32c3`](firmware/esp32c3)。当前使用 PlatformIO `espressif32@6.9.0`（Arduino-ESP32 2.0.17）和 ArduinoJson 7。

```bash
cd firmware/esp32c3
./build.sh                         # 编译并生成 dist/ 与 manifest.json
./flash.sh full /dev/ttyACM0       # 首次刷写合并镜像（覆盖 NVS）
./flash.sh app  /dev/ttyACM0       # 仅更新应用，保留 NVS/配网
```

`dist/` 中已包含真实编译的 4MB ESP32-C3 2.0.2 镜像及 `manifest.json`（`ota_supported: true`）：

- `powernode-c3-4mb-2.0.2.bin`：从 `0x0` 开始的合并镜像，适合首次刷写。
- `powernode.bin`：应用固件，刷到 `0x10000`，也用于 OTA 上传与写 `app0`。
- `bootloader.bin`、`partitions.bin`、`boot_app0.bin`：分项刷写产物。
- 精确大小与 SHA-256 以 `manifest.json` 为准；`flash.sh` 刷写前会校验。

### 自动注册、本地管理与远程 Wi-Fi

- **本地配网与管理员密码**：配网 AP 默认开放（无密码）；本地管理页仍需设备管理员密码，默认 `admin`，可通过 PlatformIO 宏 `POWER_NODE_ADMIN_PASSWORD` 在编译时覆盖。连接 AP 本身不能修改配置，必须先在本地管理页登录管理员密码。默认密码仅适合可信实验环境，生产使用前应覆盖。
- **本地入口**：首次未配置时进入 AP `PowerNode-XXXXXX`，强制门户跳转 `http://192.168.4.1/manage`；连上 Wi-Fi 后支持 `http://powernode-xxxxxx.local/manage` 与设备 IP。GPIO9 短按 50ms–2s 临时进入配网 AP（保留原配置，5 分钟超时或点击退出后恢复）；连接失败 60 秒后也会临时开启；长按 5 秒清除 NVS。串口 115200 支持 `help/status/portal/reconnect/wifi-reset/factory-reset`，不输出密码或 Token。
- **本地 Wi-Fi 扫描**：`/manage` 页面可扫描附近 2.4GHz Wi-Fi，显示 SSID、RSSI、信道和加密类型；点击任意结果自动填入 SSID 并聚焦密码框，密码仍需手动输入，也保留手动填写。扫描通过 `GET /manage/wifi-scan` 执行，需要设备管理员会话，期间保持配网 AP 可用。
- **自动注册**：管理员在节点管理页创建一次性 Enrollment Token，将其 ID 和 Token 填入节点本地配网页面；节点联网并通过管理端校时后，签名调用 `POST /api/v1/nodes/enroll`，管理端按 MAC 幂等创建节点并返回独立的 Node Token、Force Token 与心跳间隔，节点写入 NVS 后清除 Enrollment Token，无需手工创建二十台节点或抄写 Token。
- **远程改 Wi-Fi**：节点在线时在节点管理页填写新 SSID/密码；管理端签名下发 `POST /wifi`，节点只写候选 NVS 并重启尝试，25 秒内失败自动回滚旧 Wi-Fi，成功后提升为正式配置，不覆盖唯一配置。
- **OTA**：节点管理页上传 `powernode.bin`、选择固件并触发 OTA；管理端生成 10 分钟有效的下载 capability，节点经签名接口下载、校验大小和 SHA-256、写入非活动槽并重启。可从节点页查看进度；失败下载或校验不会切换槽位。Bootloader 上电自动回滚依赖 Arduino-ESP32 配置，当前未在真实 C3 上验证。

接线、引脚限制、分区表、esptool 命令和首次配网步骤见 [`firmware/esp32c3/README.md`](firmware/esp32c3/README.md)。

## 文档

| 文档 | 内容 |
|---|---|
| [`docs/design.md`](docs/design.md) | 架构、数据库、模块、trait、REST/WS、Vue 页面、固件协议、部署与安全 |
| [`docs/development-plan.md`](docs/development-plan.md) | 整体开发计划、里程碑、验收与风险 |
| [`docs/schema.sql`](docs/schema.sql) | SQLite DDL |
| [`firmware/esp32c3/README.md`](firmware/esp32c3/README.md) | 固件接线、构建、分区、刷写与配网 |

## 安全与硬件约束

- ESP32-C3 GPIO 为 3.3V 逻辑，禁止输入 5V；GPIO9 不分配给继电器，GPIO11–17（内部 Flash）与 GPIO18–19（USB）不可用。
- 继电器输出端必须是无源干接点（COM/NO/NC）；禁止向笔记本电源微动开关或台式机主板 POWER SW/RESET SW 注入 3.3V/5V。
- 禁止把鲁班猫/ESP32 的 GND 与电脑主板 GND 强制相连；多路 5V 继电器建议独立供电并确认余量。
- 短按默认 100–300ms，最大不超过 1000ms；强制关机为独立的 4–6s 长按，需 admin、二次确认和节点 Force Token。
- 正常关机/重启优先通过 SSH 等系统侧命令执行，不直接使用硬件按键。
- 硬件 LED 只表示主板/EC 电源状态，不能等同于操作系统已启动。

## 已知限制

- ESP32-C3 固件只提供 HTTP Server（LAN 内受 Token/HMAC/时间窗/Nonce/来源 CIDR 保护），未实现节点 HTTPS 服务端；节点 OTA 下载使用 HTTP，部署时应限制在可信局域网。
- `powerd` 自动升级只替换 `/usr/local/bin/powerd` 并保留 `.prev` 回滚；内核、Bootloader、rootfs 与 init 脚本变化仍需重新刷写 SD 镜像。
- TLS 证书指纹 pin 尚未实现；配置 `tls_fingerprint` 的节点驱动会明确拒绝执行。
- `esp_led`、`gpio_input` 探测器为预留类型，当前未实现硬件读取。
- `LocalGpioDriver` 使用纯 Rust `gpio-cdev` 直接操作 `/dev/gpiochip*`，未链接 `libgpiod`；如环境强制要求 libgpiod，需要封装或替换该驱动。
- 真实 RV1106 中心服务、原生 Ping/TCP 探测和 `local_gpio` 软件动作已实测；真实光耦继电器、主板/笔记本按键、ESP32-C3、串口/HID 继电器及长稳测试尚未完成。
- 本地 GPIO 独立助手可抵御管理服务退出，但整个系统掉电、内核崩溃或助手自身被强杀时，软件无法保证继电器自动复位；实际部署仍需硬件端故障安全设计。
