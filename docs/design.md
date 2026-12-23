# 鲁班猫 RV1106 · 多设备远程电源管理系统 — 设计文档

> 版本：v0.1（设计评审稿）  
> 目标硬件：鲁班猫 RV1106（Linux）+ ESP32-C3 Super Mini + 5V 光耦隔离继电器  
> 代码仓库：`power-mgmt/`（Rust workspace + Vue 3 + ESP32-C3 固件）

---

## 0. 关键决策与前提

1. **RV1106 是 32 位 ARMv7-A（Cortex-A7），不是 ARM64。**  
   交叉编译默认目标应为 `armv7-unknown-linux-gnueabihf`（或 `armv7-unknown-linux-musleabihf` 静态链接）。  
   如果实际系统是 aarch64，再切到 `aarch64-unknown-linux-musl`。文档第 11 节给出两种命令。
2. **两种执行面统一抽象。** 本地 GPIO、本地串口/HID 继电器、ESP32-C3 节点、WOL/SSH/Webhook/MQTT/脚本全部实现同一个 `PowerDriver` trait；业务层只认 trait。
3. **设备动作配置以 `device_actions + action_steps` 为权威。**  
   `devices.power_driver_type/power_node_id/...` 是第一阶段“单步快捷配置”，用于快速建机；当某动作存在 steps 时，steps 优先。
4. **默认继电器为低电平触发（active_level=0 / idle_level=1）。**  
   市售 5V 光耦继电器板绝大多数是低电平触发。若模块是高电平触发，必须在节点/设备配置中显式改为 `active=1, idle=0`，不能靠猜。
5. **Phase 1 走 HTTP（可信局域网）+ 每节点独立 Token + HMAC 签名 + 时间戳/Nonce 防重放；HTTPS 放到 Phase 3。**  
   节点端同时保留“仅 Token”降级开关，但默认拒绝无签名请求。
6. **硬件 LED 永远不能把设备状态提升为 `online`。** 它只能区分 `sleeping` 和 `offline`，或作为辅助证据展示。
7. **管理服务不承诺“没有 bug”。** 通过单元测试、集成测试、Mock 硬件、超时/幂等/互斥/启动复位等机制降低风险；所有安全关键路径都有独立兜底。
8. **不把鲁班猫/ESP32 的 GND 与电脑主板 GND 相连。** 继电器输出只用无源干接点（COM/NO/NC），光耦输入侧与触点侧保持隔离。

---

## 1. 完整架构图

### 1.1 部署拓扑

```
┌────────────────────────────── 用户侧 ──────────────────────────────┐
│  浏览器 / 手机 PWA        Vue 3 + Vite + TypeScript + Naive UI      │
└───────────────────────────────┬────────────────────────────────────┘
                                │ HTTPS(Phase3) / HTTP(Phase1)
                                │ REST + WebSocket(JWT / 一次性 ticket)
┌───────────────────────────────▼────────────────────────────────────┐
│ 鲁班猫 RV1106 · Linux(ARMv7) · systemd                              │
│                                                                    │
│  ┌──────────────────────────────────────────────────────────────┐  │
│  │ powerd（Rust 单二进制，内嵌 web/dist）                        │  │
│  │                                                              │  │
│  │  ┌────────────┐   ┌─────────────────┐   ┌────────────────┐   │  │
│  │  │ axum       │   │ ActionExecutor  │   │ ProbeScheduler │   │  │
│  │  │ REST / WS  │──▶│ 设备锁/通道锁    │   │ 周期探测/聚合   │   │  │
│  │  │ JWT / RBAC │   │ 多步骤/超时/复位 │   │ 状态机/防抖     │   │  │
│  │  └─────┬──────┘   └────────┬────────┘   └───────┬────────┘   │  │
│  │        │                   │                    │            │  │
│  │  ┌─────▼───────────────────▼────────────────────▼─────────┐  │  │
│  │  │        DriverRegistry / ProbeRegistry（trait 对象）      │  │  │
│  │  └──┬────────┬─────────┬─────────┬─────────┬──────────────┘  │  │
│  │     │        │         │         │         │                 │  │
│  │  local    serial     HID     esp32c3    wol/ssh/http/        │  │
│  │  gpio     relay      relay   node      mqtt/script           │  │
│  │     │        │         │         │                           │  │
│  │  ┌──▼────────▼─────────▼──┐   ┌──▼───────────────┐           │  │
│  │  │ /dev/gpiochip*, tty,   │   │ reqwest HTTP(S)  │           │  │
│  │  │ hidraw（本地执行面）    │   │ 带 Token + HMAC  │           │  │
│  │  └──────────┬─────────────┘   └────────┬─────────┘           │  │
│  │             │ 干接点                    │ 局域网               │  │
│  │  ┌──────────▼─────────┐   ┌─────────────▼────────────────┐   │  │
│  │  │ SQLite(WAL)        │   │ 运行时快照 ArcSwap（热加载）  │   │  │
│  │  │ + AES-256-GCM 密钥库│   │ + 事件广播 broadcast         │   │  │
│  │  └────────────────────┘   └──────────────────────────────┘   │  │
│  └──────────────────────────────────────────────────────────────┘  │
└───────────────┬───────────────────────────────────┬────────────────┘
                │ 本地干接点                         │ Wi-Fi / 有线 LAN
      ┌─────────▼──────────┐              ┌─────────▼──────────┐
      │ 本地 5V 光耦继电器   │              │ ESP32-C3 节点 A     │
      │ 1~N 路（可选）       │              │ ch0 → POWER SW     │
      └─────────┬──────────┘              │ ch1 → RESET SW     │
                │                         └─────────┬──────────┘
      ┌─────────▼──────────┐              ┌─────────▼──────────┐
      │ 笔记本 / 台式机      │              │ 台式机 / 服务器      │
      │ 电源键焊盘并联       │              │ F_PANEL 并联        │
      └────────────────────┘              └────────────────────┘

      ┌────────────────────┐              ┌────────────────────┐
      │ ESP32-C3 节点 B     │      ...     │ ESP32-C3 节点 N     │
      │ ch0 → POWER SW     │              │ 多路继电器           │
      └─────────┬──────────┘              └─────────┬──────────┘
                │                                   │
      ┌─────────▼──────────┐              ┌─────────▼──────────┐
      │ 笔记本 2            │              │ 服务器 2            │
      └────────────────────┘              └────────────────────┘
```

### 1.2 一次“短按开机”的时序

```
Web/API          ActionExecutor        PowerDriver           ESP32-C3          继电器/主板
  │                    │                    │                    │                 │
  │ POST execute       │                    │                    │                 │
  │───────────────────▶│ 1. 设备锁 try_lock  │                    │                 │
  │ 202 {log_id}       │ 2. 写 running 日志  │                    │                 │
  │◀───────────────────│ 3. 状态→transitioning│                   │                 │
  │                    │ 4. 计算 effective_ms│                    │                 │
  │                    │    = min(req, cfg,  │                    │                 │
  │                    │      global, 1000)  │                    │                 │
  │                    │───────────────────▶│ 5. 通道锁           │                 │
  │                    │                    │ 6. POST /power/pulse│                 │
  │                    │                    │───────────────────▶│ 7. 再夹紧 duration│
  │                    │                    │                    │ 8. 输出 active   │
  │                    │                    │                    │────────────────▶│
  │                    │                    │                    │ 9. 到期回 idle   │
  │                    │                    │◀───────────────────│ 200 {applied_ms} │
  │                    │                    │ 10. sleep + 校验    │                 │
  │                    │◀───────────────────│ 11. release(幂等)   │                 │
  │                    │ 12. 写日志/释放锁   │                    │                 │
  │ WS: action success │ 13. 触发一次探测    │                    │                 │
  │◀───────────────────│                    │                    │                 │
```

关键点：

- 请求立即返回 `202` + `log_id`，长按 5 秒不会阻塞 HTTP。
- 设备级 `try_lock`：连点第二次直接 `409 busy`，不排队、不叠加脉冲。
- 通道级锁：同一节点同一 channel 只能有一个动作，即使两个设备误配到同一通道。
- `effective_ms` 在管理端和节点端**各夹紧一次**；节点端永远不相信管理端。
- 无论成功、失败、超时、进程重启、SIGTERM，继电器最终回到 `idle_level`。

### 1.3 状态探测与推送

```
每台设备多个 Probe（ping/tcp/ssh/http/script/esp_led/gpio_input）
        │  各自 interval / timeout / retry
        ▼
ProbeRunner ── 并发执行，单探测超时隔离 ──▶ 结果写 probes.last_*
        │
        ▼
StatusAggregator（any_online / all_online / priority / weighted）
        │  输入：各 probe 的 ObservedState + 硬件 LED 证据 + 最近一次动作
        ▼
DeviceStatus：unknown / offline / reachable / online / sleeping / error / transitioning
        │  状态变化才广播
        ▼
WebSocket：device.status / device.action / node.status / log.appended
```

状态含义：

| 状态 | 含义 |
|---|---|
| `unknown` | 还没探测过，或配置刚变 |
| `offline` | 所有探测失败，且无电源证据 |
| `reachable` | 网络/TCP 可达，但系统服务未确认（如只开了端口） |
| `online` | SSH/HTTP 等系统级探测确认可用 |
| `sleeping` | 系统级探测失败，但硬件 LED 表明主板有电（如睡眠/待机） |
| `error` | 探测本身配置错误、认证失败、脚本异常等 |
| `transitioning` | 刚执行电源动作，等待探测结果稳定的窗口期 |

聚合规则：

- `any_online`：任一 `online` → online；否则任一 `reachable` → reachable；否则 LED 亮 → sleeping；否则 offline。
- `all_online`：所有启用探测 `online` → online；全部成功但部分仅 reachable → reachable；否则按 offline/sleeping/error 归类。
- `priority`：按 priority 数值从小到大，取第一个非 `unknown` 的结果；`error` 跳过并记录。
- `weighted`：`online=1.0, reachable=0.6, sleeping=0.3, offline=0`，加权平均 ≥ threshold → online，≥0.4 → reachable，否则 sleeping/offline。
- `transitioning` 期间不覆盖动作结果；超时（默认 30s）后恢复正常聚合。

---

## 2. 数据库表结构

完整可执行 DDL 见 [`docs/schema.sql`](schema.sql)。SQLite 开启 WAL、外键、5s busy timeout。所有敏感值只存 `secrets` 表（AES-256-GCM），业务表只引用 `secret_id`。

| 表 | 作用 | 关键字段 |
|---|---|---|
| `users` | 本地账号 | `username`、`password_hash`（Argon2id）、`role` |
| `refresh_tokens` | 刷新令牌轮换 | `token_hash`、`expires_at`、`revoked_at` |
| `secrets` | 加密机密库 | `kind`、`ciphertext`、`nonce`、`hint` |
| `nodes` | ESP32-C3 节点 | `base_url`、`token_secret_id`、`force_token_secret_id`、`online`、`last_seen`、`firmware_version`、`max_pulse_ms` |
| `node_channels` | 节点通道/继电器 | `channel`、`gpio`、`idle_level`、`active_level`、`pulse_ms`、`max_pulse_ms` |
| `devices` | 设备 | `form_factor`、`power_driver_type`、`power_node_id`、`power_channel`、`reset_*`、`pulse_ms`、`active_level`、`status`、`status_aggregation` |
| `device_actions` | 每设备每动作独立配置 | `action`、`enabled`、`confirm_required`、`timeout_ms` |
| `action_steps` | 动作的多步骤编排 | `seq`、`driver_type`、`config`(JSON)、`wait_after_ms`、`continue_on_error` |
| `probes` | 多探测器 | `kind`、`config`、`expect`、`interval_ms`、`priority`、`weight`、`last_state` |
| `operation_logs` | 操作审计 | `device_id`、`node_id`、`action`、`trigger_source`、`status`、`output`、`error` |
| `settings` | 系统设置 | `key`、`value` |
| `schedules` | 定时动作（Phase 3） | `cron`、`next_run_at` |

设计要点：

1. **每台设备的四个动作独立配置。** `device_actions(device_id, action)` 唯一；每个动作下挂任意数量 `action_steps`。
2. **第一阶段兼容字段。** 新建设备时写入 `devices.power_*`，同时生成一条单步 `power_on` action。后端解析顺序：
   - 有 `action_steps` → 用 steps；
   - 没有 → 用 `devices.power_*` 合成单步；
   - `reset_*` 字段用于 `hard_reset` 的回退配置。
3. **节点删除保护。** `devices.power_node_id/reset_node_id` 使用 `ON DELETE RESTRICT`；同时应用层扫描 `action_steps.config` 中的 `node_id`，被引用则拒绝删除。
4. **日志幂等。** `operation_logs.idempotency_key` 部分唯一索引，重复请求返回第一次的 `log_id`。
5. **JSON 校验。** 所有 JSON 列加 `json_valid()`，避免脏配置进入运行时。
6. **时间。** 统一 UTC ISO-8601 文本，前端按本地时区展示。

### 2.1 驱动配置 JSON（action_steps.config / probes.config）

`local_gpio`

```json
{
  "gpiochip": "/dev/gpiochip0",
  "line": 17,
  "active_level": 1,
  "idle_level": 0,
  "pulse_ms": 150,
  "max_pulse_ms": 1000
}
```

`local_serial_relay`（LCUS 协议）

```json
{
  "port": "/dev/ttyUSB0",
  "baud": 9600,
  "protocol": "lcus",
  "channel": 1,
  "active_level": 1,
  "idle_level": 0,
  "pulse_ms": 150
}
```

`local_hid_relay`

```json
{
  "vendor_id": "0x16c0",
  "product_id": "0x05df",
  "serial": null,
  "channel": 1,
  "active_level": 1,
  "idle_level": 0,
  "pulse_ms": 150
}
```

`esp32c3_node`

```json
{
  "node_id": "8f14e45f-...",
  "channel": 0,
  "active_level": 0,
  "idle_level": 1,
  "pulse_ms": 150,
  "max_pulse_ms": 1000,
  "verify_tls": true
}
```

`wol`

```json
{ "mac": "AA:BB:CC:DD:EE:FF", "broadcast": "192.168.1.255", "port": 9, "secure_on": false }
```

`ssh`

```json
{
  "host": "192.168.1.20",
  "port": 22,
  "user": "power",
  "auth_secret_id": "0d6b...",
  "host_key_sha256": "SHA256:...",
  "command": "sudo -n shutdown -h now",
  "connect_timeout_ms": 5000,
  "command_timeout_ms": 10000
}
```

`http_webhook`

```json
{
  "url": "http://192.168.1.30/relay/1",
  "method": "POST",
  "headers": { "X-Token": "secret-ref-..." },
  "body": { "state": "on" },
  "auth_secret_id": null,
  "expect_status": [200, 204],
  "verify_tls": true
}
```

`mqtt`

```json
{
  "broker": "mqtt://192.168.1.10:1883",
  "topic": "home/pc1/power",
  "payload": { "action": "on" },
  "qos": 1,
  "username": "power",
  "password_secret_id": "a1b2..."
}
```

`custom_script`

```json
{
  "program": "/opt/powerd/scripts/pc1_power.sh",
  "args": ["--action", "on", "--device", "pc1"],
  "cwd": "/opt/powerd",
  "env": { "POWERD_MODE": "production" },
  "timeout_ms": 5000
}
```

探测器配置示例：

```json
// ping
{ "host": "192.168.1.20", "count": 3, "interval_ms": 200, "timeout_ms": 3000 }

// tcp
{ "host": "192.168.1.20", "port": 22, "timeout_ms": 2000 }

// ssh
{ "host": "192.168.1.20", "port": 22, "user": "power",
  "auth_secret_id": "...", "command": "true", "timeout_ms": 5000 }

// http
{ "url": "http://192.168.1.20:8080/health", "method": "GET",
  "expect_status": [200], "expect_body_contains": "\"ok\":true",
  "verify_tls": true, "timeout_ms": 3000 }

// script
{ "program": "/opt/powerd/scripts/probe_pc1.sh", "args": [], "timeout_ms": 5000,
  "exit_code_map": { "0": "online", "2": "offline", "3": "sleeping" } }

// esp_led（Phase 3）
{ "node_id": "...", "channel": 2, "expect": "on" }

// gpio_input（Phase 3）
{ "gpiochip": "/dev/gpiochip0", "line": 27, "active_level": 1 }
```

---

## 3. Rust 模块划分

### 3.1 Workspace 结构

```
power-mgmt/
├── Cargo.toml                     # workspace
├── crates/
│   ├── power-core/                # 纯领域层：模型、trait、策略、错误（无 IO）
│   │   ├── src/lib.rs
│   │   ├── src/action.rs          # PowerAction / PowerCommand / ActionContext
│   │   ├── src/driver.rs          # PowerDriver / DriverKind / DriverCaps / 工厂
│   │   ├── src/probe.rs           # StatusProbe / ProbeKind / ProbeResult
│   │   ├── src/status.rs          # DeviceStatus / 聚合策略 / 状态机
│   │   ├── src/config.rs          # 各驱动/探测的结构化配置（serde）
│   │   ├── src/secret.rs          # SecretRef / SecretResolver trait
│   │   ├── src/policy.rs          # 脉冲夹紧、force-off 校验、权限矩阵
│   │   └── src/error.rs
│   ├── power-store/               # SQLx + 迁移 + 仓储 + AES-GCM
│   │   ├── src/lib.rs
│   │   ├── src/db.rs              # 连接池、迁移、WAL
│   │   ├── src/crypto.rs          # AES-256-GCM SecretStore
│   │   ├── src/models.rs
│   │   └── src/repos/{devices,nodes,actions,probes,logs,users,settings,secrets,refresh}.rs
│   ├── power-drivers/             # PowerDriver 实现
│   │   ├── src/lib.rs
│   │   ├── src/registry.rs        # DriverFactory / 构建与校验
│   │   ├── src/local_gpio.rs      # gpio-cdev（GPIO character device，等价 libgpiod v2）
│   │   ├── src/local_serial_relay.rs
│   │   ├── src/local_hid_relay.rs
│   │   ├── src/esp32c3.rs         # HTTP 客户端 + HMAC + 重试/校验
│   │   ├── src/wol.rs
│   │   ├── src/ssh.rs
│   │   ├── src/webhook.rs
│   │   ├── src/mqtt.rs
│   │   └── src/script.rs
│   ├── power-probes/              # StatusProbe 实现
│   │   ├── src/lib.rs
│   │   ├── src/registry.rs
│   │   ├── src/ping.rs
│   │   ├── src/tcp.rs
│   │   ├── src/ssh.rs
│   │   ├── src/http.rs
│   │   ├── src/script.rs
│   │   ├── src/esp_led.rs         # Phase 3
│   │   └── src/gpio_input.rs      # Phase 3
│   ├── power-service/             # 用例编排（不依赖 axum）
│   │   ├── src/lib.rs
│   │   ├── src/executor.rs        # 动作执行：锁、步骤、超时、幂等
│   │   ├── src/probe_runner.rs    # 周期探测、单探测隔离
│   │   ├── src/status.rs          # 聚合、防抖、transitioning
│   │   ├── src/node_client.rs     # 节点协议客户端
│   │   ├── src/presence.rs        # 节点心跳/离线判定
│   │   ├── src/snapshot.rs        # ArcSwap 运行时快照/热加载
│   │   ├── src/locks.rs           # 设备锁 + (node, channel) 锁
│   │   └── src/events.rs          # 领域事件
│   ├── power-api/                 # axum 路由、DTO、JWT、WS、静态资源
│   │   ├── src/lib.rs
│   │   ├── src/router.rs
│   │   ├── src/auth.rs
│   │   ├── src/error.rs
│   │   ├── src/handlers/{auth,devices,actions,probes,nodes,logs,settings,system}.rs
│   │   ├── src/ws.rs
│   │   ├── src/dto/
│   │   └── src/openapi.rs         # utoipa
│   └── powerd/                    # 二进制入口/组合根
│       ├── src/main.rs
│       ├── src/config.rs          # 环境变量、路径、密钥加载
│       ├── src/bootstrap.rs       # 首次管理员、启动复位、崩溃日志修复
│       ├── src/static_assets.rs   # include_dir! 内嵌 web/dist
│       └── src/shutdown.rs        # SIGTERM：停探测、继电器复位
├── tools/
│   └── powerd-mock-node/          # 模拟 ESP32-C3 协议，用于集成测试/无硬件开发
├── web/                           # Vue 3 + Vite + TS + Naive UI
├── firmware/esp32c3/              # Arduino 固件 + 分区表 + 构建/刷写脚本
├── deploy/                        # systemd、env 示例、交叉编译脚本
└── docs/
    ├── design.md
    ├── schema.sql
    └── api.md
```

依赖方向：`power-core` ← 所有其他 crate；`power-service` → core/store/drivers/probes；`power-api` → service/core/store；`powerd` → 全部。**没有反向依赖，驱动层不依赖 axum/sqlx。**

### 3.2 运行时对象

```rust
pub struct AppState {
    pub store: Arc<Store>,                    // SQLx 连接池 + 仓储
    pub snapshot: Arc<ArcSwap<RuntimeSnapshot>>, // 热加载配置（设备/动作/探测/节点/设置）
    pub drivers: Arc<DriverRegistry>,
    pub probes: Arc<ProbeRegistry>,
    pub executor: Arc<ActionExecutor>,
    pub events: broadcast::Sender<DomainEvent>,
    pub node_client: Arc<NodeClient>,
    pub locks: DeviceLocks,
    pub ws_tickets: DashMap<String, WsTicket>,
}
```

`RuntimeSnapshot` 是只读快照：所有设备、动作、步骤、探测器、节点、设置。任何配置写入 → 重新构建快照 → `ArcSwap::store` → 通知探测调度器和心跳监管器重建任务。正在执行的动作继续使用它启动时拿到的快照，避免半途配置变化造成不一致。

### 3.3 幂等、互斥与启动恢复

- 设备锁：`DashMap<DeviceId, Arc<tokio::sync::Mutex<()>>>`，用 `try_lock()`，失败返回 `409 busy`。
- 通道锁：`DashMap<(NodeId, u8), Arc<Mutex<()>>>`，防止两个设备误绑同一通道。
- 请求幂等：`Idempotency-Key` + `operation_logs.idempotency_key` 唯一索引；24h 内重复返回原 `log_id`。
- 节点端防重放：`X-Timestamp` ±300s、`X-Nonce` 10 分钟环形缓存、`request_id` 60s 去重。
- 启动恢复：
  1. 把所有 `running` 日志标记为 `failed: interrupted by restart`；
  2. 按当前配置把本地 GPIO/串口/HID 全部置为 `idle_level`；
  3. 所有设备状态置 `unknown`（除已确认在线的节点）；
  4. 启动节点心跳与探测调度。
- 退出：SIGTERM → 停止接受新动作 → 等待在途动作（≤10s）→ 强制 `release()` 所有本地驱动 → 关闭连接池。

### 3.4 热加载

- 配置写接口成功后调用 `snapshot.reload()`。
- 探测任务按“设备 + 探测器 ID”比对：新增/删除/参数变化只重建受影响的任务。
- 节点心跳任务按节点 ID 比对；删除节点时 abort 对应任务。
- 驱动实例按步骤配置即时构建（脉冲频率低，避免长期占用 gpio line）；本地 GPIO 的 `release()` 保证 line 及时归还。

---

## 4. 核心 trait

```rust
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{sync::Arc, time::{Duration, Instant}};
use thiserror::Error;

// ---------------------------------------------------------------------------
// 驱动
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriverKind {
    LocalGpio,
    LocalSerialRelay,
    LocalHidRelay,
    Esp32c3Node,
    Wol,
    Ssh,
    HttpWebhook,
    Mqtt,
    CustomScript,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerAction {
    PowerOn,
    PowerOff,
    Restart,
    ForcePowerOff,
    HardReset,
}

#[derive(Debug, Clone)]
pub enum PowerCommand {
    /// 短按：POWER SW，开机；也可用于正常关机的硬件兜底
    Pulse { duration_ms: u32 },
    /// 长按：强制关机，必须与 force_power_off 权限绑定
    Hold { duration_ms: u32 },
    /// RESET SW 脉冲
    Reset { duration_ms: u32 },
}

#[derive(Debug, Clone, Copy)]
pub struct DriverCaps {
    pub channels: u16,
    pub max_pulse_ms: u32,
    pub supports_hold: bool,
    pub supports_reset: bool,
    pub supports_read_state: bool,
}

pub struct PowerContext {
    pub device_id: String,
    pub action: PowerAction,
    pub request_id: String,
    pub deadline: Instant,
    pub secrets: Arc<dyn SecretResolver>,
}

#[derive(Debug, Serialize)]
pub struct PowerOutcome {
    pub driver: DriverKind,
    pub channel: Option<u16>,
    pub effective_ms: u32,
    pub detail: Value,
}

#[derive(Debug, Error)]
pub enum DriverError {
    #[error("invalid configuration: {0}")]
    Config(String),
    #[error("hardware unavailable: {0}")]
    Unavailable(String),
    #[error("channel busy: {0}")]
    Busy(String),
    #[error("operation timed out after {0:?}")]
    Timeout(Duration),
    #[error("pulse rejected: requested {requested}ms exceeds max {max}ms")]
    PulseTooLong { requested: u32, max: u32 },
    #[error("not supported: {0}")]
    Unsupported(String),
    #[error("secret error: {0}")]
    Secret(String),
    #[error("remote node error: {0}")]
    Remote(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// 所有执行面统一接口。
///
/// 实现契约：
/// 1. execute() 必须在成功、失败、超时、panic 展开等所有路径上把输出恢复为 idle_level；
/// 2. 不允许把持续时间超过 caps().max_pulse_ms 的请求直接发出；
/// 3. 对同一 channel 的并发调用必须返回 Busy，而不是排队叠加；
/// 4. release() 必须幂等，可被看门狗/退出流程重复调用。
#[async_trait]
pub trait PowerDriver: Send + Sync + 'static {
    fn kind(&self) -> DriverKind;
    fn caps(&self) -> DriverCaps;

    async fn execute(
        &self,
        cmd: PowerCommand,
        ctx: &PowerContext,
    ) -> Result<PowerOutcome, DriverError>;

    /// 无条件恢复无效电平；用于超时、取消、进程退出、启动复位。
    async fn release(&self) -> Result<(), DriverError>;

    /// 只做配置/连通性/硬件自检，不产生长脉冲；供“测试”按钮使用。
    async fn self_test(&self, ctx: &PowerContext) -> Result<SelfTestReport, DriverError>;
}

#[derive(Debug, Serialize)]
pub struct SelfTestReport {
    pub ok: bool,
    pub detail: Value,
}

// ---------------------------------------------------------------------------
// 探测
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeKind {
    Ping,
    Tcp,
    Ssh,
    Http,
    Script,
    EspLed,
    GpioInput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservedState {
    Online,
    Reachable,
    Offline,
    Sleeping,
    Error,
    Unknown,
}

pub struct ProbeContext {
    pub device_id: String,
    pub probe_id: String,
    pub deadline: Instant,
    pub secrets: Arc<dyn SecretResolver>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProbeResult {
    pub observed: ObservedState,
    pub latency_ms: Option<u32>,
    pub checked_at: DateTime<Utc>,
    pub detail: Value,
    pub error: Option<String>,
}

/// 探测本身不返回 Err：失败归类为 ObservedState::Error，便于统一聚合与展示。
#[async_trait]
pub trait StatusProbe: Send + Sync + 'static {
    fn kind(&self) -> ProbeKind;
    async fn probe(&self, ctx: &ProbeContext) -> ProbeResult;
}

// ---------------------------------------------------------------------------
// 机密解析（由 power-store 的 AES-GCM 实现）
// ---------------------------------------------------------------------------
#[derive(Clone)]
pub enum SecretValue {
    Text(String),
    Bytes(Vec<u8>),
}

#[async_trait]
pub trait SecretResolver: Send + Sync {
    async fn resolve(&self, secret_id: &str) -> Result<SecretValue, DriverError>;
}

// ---------------------------------------------------------------------------
// 工厂：新增驱动只实现 trait + 注册工厂，业务层不改
// ---------------------------------------------------------------------------
pub trait DriverFactory: Send + Sync {
    fn kind(&self) -> DriverKind;
    fn validate(&self, config: &Value) -> Result<(), DriverError>;
    fn build(
        &self,
        config: &Value,
        deps: &DriverDeps,
    ) -> Result<Arc<dyn PowerDriver>, DriverError>;
}

pub struct DriverDeps {
    pub secrets: Arc<dyn SecretResolver>,
    pub node_client: Arc<dyn NodeTransport>,
    pub http: reqwest::Client,
    pub settings: Arc<RuntimeSettings>,
}
```

`NodeTransport` 抽象节点 HTTP 客户端，便于用 Mock 节点做集成测试：

```rust
#[async_trait]
pub trait NodeTransport: Send + Sync {
    async fn status(&self, node: &NodeRef) -> Result<NodeStatus, DriverError>;
    async fn pulse(&self, node: &NodeRef, ch: u8, ms: u32, level: u8) -> Result<NodeAck, DriverError>;
    async fn reset(&self, node: &NodeRef, ch: u8, ms: u32) -> Result<NodeAck, DriverError>;
    async fn force_off(&self, node: &NodeRef, ch: u8, ms: u32) -> Result<NodeAck, DriverError>;
    async fn release(&self, node: &NodeRef, ch: u8) -> Result<(), DriverError>;
}
```

脉冲策略（`power-core::policy`）：

```rust
pub fn effective_pulse_ms(
    requested: Option<u32>,
    step_max: u32,
    device_default: u32,
    global_max: u32,
    node_max: Option<u32>,
) -> Result<u32, PolicyError> {
    let requested = requested.unwrap_or(device_default);
    let max = step_max.min(global_max).min(node_max.unwrap_or(u32::MAX));
    if requested == 0 { return Err(PolicyError::Zero); }
    // 短按：超过上限时夹紧（并记录），而不是拒绝，避免“开机失败”
    Ok(requested.min(max))
}
```

强制关机单独校验：`duration_ms` 必须在 `[4000, 6000]`（可配置），且调用者具备 `force_power_off` 权限；**不做静默夹紧**，不满足直接拒绝。

---

## 5. REST API 列表

统一前缀 `/api/v1`。鉴权：`Authorization: Bearer <JWT>`；刷新令牌走 HttpOnly Cookie。角色：`admin` > `operator` > `viewer`。所有动作接口都写 `operation_logs`。

### 5.1 认证与系统

| 方法 | 路径 | 权限 | 说明 |
|---|---|---|---|
| POST | `/auth/login` | 公开 | 用户名密码 → access(15m) + refresh(30d, 轮换) |
| POST | `/auth/refresh` | Cookie | 轮换 refresh，返回新 access |
| POST | `/auth/logout` | 已登录 | 撤销当前 refresh |
| GET | `/auth/me` | 已登录 | 当前用户/角色 |
| POST | `/auth/change-password` | 已登录 | 修改密码 |
| POST | `/auth/ws-ticket` | 已登录 | 60s 一次性 WebSocket ticket |
| GET | `/health` | 公开 | 进程存活 + DB 可读 |
| GET | `/time` | 公开 | 节点校时（Unix 时间与 ISO） |
| GET | `/system/info` | viewer | 版本、主机、运行时长、DB 大小、驱动可用性 |
| GET | `/topology` | viewer | 服务端/节点端口、GPIO/PWM 引脚、设备控制链路、Wi-Fi 与 peer 拓扑 |
| GET | `/network/peers` | viewer | 按 MAC 查询 IP 候选、来源与置信度 |
| GET | `/openapi.json` | admin | OpenAPI 3.1 |

### 5.2 设备

| 方法 | 路径 | 权限 | 说明 |
|---|---|---|---|
| GET | `/devices` | viewer | 列表；`q/tag/enabled/status` 过滤 |
| POST | `/devices` | admin | 创建（可同时创建单步动作） |
| GET | `/devices/{id}` | viewer | 详情（含动作、探测、状态摘要） |
| PATCH | `/devices/{id}` | admin | 局部更新 |
| DELETE | `/devices/{id}` | admin | 删除（级联动作/探测，日志保留） |
| POST | `/devices/{id}/enable` | admin | 启用 |
| POST | `/devices/{id}/disable` | admin | 禁用 |
| GET | `/devices/{id}/status` | viewer | 聚合状态 + 各探测详情 |
| POST | `/devices/{id}/status/refresh` | operator | 立即触发一轮探测 |
| GET | `/devices/{id}/actions` | viewer | 四个动作配置 |
| PUT | `/devices/{id}/actions/{action}` | admin | 覆盖动作 + 步骤（事务） |
| DELETE | `/devices/{id}/actions/{action}` | admin | 删除动作 |
| POST | `/devices/{id}/actions/{action}/execute` | operator¹ | 执行，`202` + `log_id` |
| POST | `/devices/{id}/actions/{action}/dry-run` | admin | 校验配置 + `self_test()` |
| GET | `/devices/{id}/probes` | viewer | 探测器列表 |
| POST | `/devices/{id}/probes` | admin | 新增探测器 |
| PUT | `/devices/{id}/probes/{probe_id}` | admin | 更新 |
| DELETE | `/devices/{id}/probes/{probe_id}` | admin | 删除 |
| POST | `/devices/{id}/probes/{probe_id}/test` | operator | 单探测立即执行 |
| GET | `/devices/{id}/logs` | viewer | 该设备日志（分页） |

¹ `force_power_off` 仅 `admin`；含 `custom_script` 步骤的动作也要求 `admin`。

执行请求体：

```json
{
  "confirm": true,
  "reason": "更换系统后重新开机",
  "idempotency_key": "01J...ULID"
}
```

`force_power_off` 额外要求：

- `confirm: true`；
- 角色 `admin`；
- 设置项 `security.require_confirm_force_off=true` 时，前端必须让用户输入设备名；
- 可选 `security.force_off_require_reauth=true` 时，要求 5 分钟内重新登录（`recent_auth_at`）。

### 5.3 节点

| 方法 | 路径 | 权限 | 说明 |
|---|---|---|---|
| GET | `/nodes` | viewer | 节点列表 + 在线/固件/通道摘要 |
| POST | `/nodes` | admin | 创建；生成 Token，**仅本次返回明文** |
| GET | `/nodes/enrollment-tokens` | admin | 自动注册 Token 列表（不返回明文） |
| POST | `/nodes/enrollment-tokens` | admin | 创建一次性 Enrollment Token（明文仅本次返回） |
| DELETE | `/nodes/enrollment-tokens/{id}` | admin | 撤销 Enrollment Token |
| POST | `/nodes/enroll` | Enrollment Token 签名 | 节点按 MAC 幂等自动注册，返回独立 Node/Force Token |
| POST | `/nodes/announce` | Node Token 签名 | 心跳：IP/MAC/RSSI/固件/通道/端口 |
| GET | `/nodes/{id}` | viewer | 详情（Token 只返回掩码） |
| PATCH | `/nodes/{id}` | admin | 名称、URL、超时、心跳间隔等 |
| DELETE | `/nodes/{id}` | admin | 被设备/动作引用时 `409` |
| POST | `/nodes/{id}/test` | operator | 调节点 `/status`，更新在线信息 |
| POST | `/nodes/{id}/sync` | operator | 拉取通道/固件版本并落库 |
| POST | `/nodes/{id}/token/rotate` | admin | 轮换 Token（明文仅返回一次） |
| GET | `/nodes/{id}/provisioning` | admin | 配网 JSON（含 Token 明文，一次性） |
| PUT | `/nodes/{id}/channels` | admin | 覆盖通道配置（GPIO/电平/脉冲上限） |
| POST | `/nodes/{id}/channels/{ch}/test` | admin | 测试继电器（默认 100ms，需 `confirm`） |
| POST | `/nodes/{id}/wifi` | admin | 签名下发候选 Wi-Fi，节点重启试用并在失败时回滚 |
| POST | `/nodes/{id}/ota` | admin | 创建下载 capability 并签名触发节点 OTA |
| GET | `/nodes/{id}/ota/status` | viewer | 最近 OTA 任务与节点实时进度 |

固件镜像管理：

| 方法 | 路径 | 权限 | 说明 |
|---|---|---|---|
| GET | `/firmware` | viewer | 已上传 ESP32 应用镜像 |
| POST | `/firmware` | admin | multipart 上传 `powernode.bin`，校验 0xE9 魔数/大小/重复 SHA-256 |
| DELETE | `/firmware/{id}` | admin | 删除镜像 |
| GET | `/firmware/download/{token}` | capability | 10 分钟有效一次性 OTA 下载，校验大小与 SHA-256 |

### 5.4 日志、设置、机密

| 方法 | 路径 | 权限 | 说明 |
|---|---|---|---|
| GET | `/logs` | viewer | `device_id/node_id/action/status/from/to/cursor` |
| GET | `/logs/{id}` | viewer | 详情（步骤级输出） |
| GET | `/settings` | admin | 系统设置 |
| PUT | `/settings` | admin | 批量更新（白名单键） |
| GET | `/secrets` | admin | 仅元数据 + 掩码 |
| POST | `/secrets` | admin | 创建（返回 id，不回显明文） |
| DELETE | `/secrets/{id}` | admin | 被引用时 `409` |

### 5.5 WebSocket

`GET /api/v1/ws?ticket=<one-time>`，事件：

```json
{ "type": "device.status", "data": { "device_id": "...", "status": "online",
  "previous": "offline", "probes": [...], "at": "2026-12-22T10:00:00.000Z" } }

{ "type": "device.action", "data": { "log_id": 42, "device_id": "...",
  "action": "power_on", "status": "success", "started_at": "...", "ended_at": "..." } }

{ "type": "node.status", "data": { "node_id": "...", "online": true,
  "firmware_version": "2.0.2", "last_seen": "..." } }

{ "type": "log.appended", "data": { "id": 42, "device_id": "...", "status": "success" } }
```

状态码约定：`400` 参数、`401` 未登录、`403` 权限、`404` 不存在、`409` 忙/冲突/被引用、`422` 配置校验失败、`429` 限流、`502` 节点不可达、`503` 驱动不可用。

---

## 6. Vue 页面结构

实际实现位于 `web/src/`（Vue 3 + TypeScript + Naive UI）：

```
web/src/
├── App.vue / main.ts / router/index.ts
├── components/
│   ├── AppShell.vue                # 侧边栏、顶栏、WebSocket 连接状态
│   ├── DriverFields.vue            # 驱动动态表单
│   ├── ActionConfigModal.vue       # 动作步骤编辑/测试
│   ├── ExecuteActionModal.vue      # 关机/重启/强制关机二次确认
│   ├── ProbeEditorModal.vue        # 多探测器编辑/测试
│   └── StatusTag.vue / JsonField.vue
├── stores/{auth,realtime,ui}.ts
├── utils/{catalog,driverConfigs,format}.ts
└── views/
    ├── LoginView.vue
    ├── DashboardView.vue            # 实时状态卡片与快捷动作
    ├── DevicesView.vue / DeviceEditView.vue
    ├── NodesView.vue                # 节点、自动注册 Token、Wi-Fi、OTA、心跳/端口
    ├── TopologyView.vue             # 端口、引脚、控制链路、Wi-Fi、MAC→IP peers
    ├── LogsView.vue
    ├── SecretsView.vue
    ├── SettingsView.vue
    └── UsersView.vue
```

页面行为要点：

- **仪表盘**：设备卡片显示名称、类型、状态、最后检测时间、快捷“开机/正常关机/重启”；强制关机收进“更多”，红色危险样式。
- **设备编辑**：基本信息系统；动作 Tab 用 `StepListEditor`，步骤可选 `local_gpio / local_serial_relay / local_hid_relay / esp32c3_node / wol / ssh / http_webhook / mqtt / custom_script`；选中 `esp32c3_node` 时下拉节点、再下拉通道（显示 GPIO/电平/脉冲上限）；选中本地 GPIO 时填写 gpiochip/line/电平；每个动作独立“测试”。
- **状态探测**：多探测列表，启用/禁用、优先级/权重、单独测试、最近结果。
- **节点管理**：列表与详情显示在线、IP、MAC、RSSI、固件版本、最后心跳、端口、通道状态；通道表可测试单路继电器；支持创建/撤销 Enrollment Token 自动注册、远程修改 Wi-Fi、上传固件与触发 OTA、查看节点实时状态。
- **网络与引脚拓扑**：对应参考图展示板端端口占用、rv1106 引脚复用、每台电脑对应哪个驱动/节点/通道/GPIO/经 Wi-Fi 还是本地、MAC→IP 发现来源与置信度。
- **二次确认**：关机、重启、强制关机均弹窗；强制关机需输入设备名并填写原因，按钮 3 秒防误触倒计时。
- **实时**：WS 断线自动重连（指数退避），页面隐藏时暂停渲染刷新；状态变化用颜色过渡，不整页刷新。
- **移动端**：卡片单列，操作按钮触控 ≥ 44px；危险操作固定在底部抽屉。

---

## 7. ESP32-C3 固件接口

固件只做底层执行，不判断操作系统是否可用。第一版 Arduino 框架，后续可评估 esp-rs。

### 7.1 硬件约定

- 5V 脚 = USB VBUS / 外部 5V 电源轨，不是 GPIO。
- 3V3 脚 = 板载 LDO 输出，仅 3.3V。
- 所有 GPIO 为 3.3V 逻辑，**禁止输入 5V**。
- 优先使用普通空闲 GPIO；GPIO8 常为板载 LED，GPIO9 为 BOOT/启动配置相关，上电时不要强拉。
- 每个通道可配置：GPIO、有效电平、常态电平、脉冲宽度、最大脉冲。
- 5V 光耦继电器线圈由外部稳定 5V 供电（或确认 5V 轨余量后由板子 5V 供），GPIO 只送 3.3V 触发信号；不支持 3.3V 触发的模块必须加 NPN/MOS 驱动。
- 输出端只用无源干接点 COM/NO/NC；禁止把 3.3V/5V 送进笔记本电源微动开关或主板 POWER SW/RESET SW。
- 光耦输入侧与触点侧保持隔离；**禁止 ESP32 GND 与主板 GND 相连**。

### 7.2 GPIO 默认分配建议

| 通道 | GPIO | 用途 | 备注 |
|---|---|---|---|
| ch0 | GPIO4 | POWER SW | 避开 8/9 |
| ch1 | GPIO5 | RESET SW | 双路机型 |
| ch2 | GPIO6 | 备用 | |
| ch3 | GPIO7 | 备用 | |
| LED | GPIO8 | 板载 LED | 低电平点亮，可关闭 |
| BOOT | GPIO9 | 配网复位按键 | 长按 5s 清 Wi-Fi |

### 7.3 HTTP 接口

节点 API 返回 `application/json`；本地管理页 `/manage*` 返回 HTML 并使用设备管理员会话 Cookie。节点 API 除 `/health` 外均需 HMAC 签名鉴权。

#### 鉴权头

```
X-Node-Id:   <node_id>
X-Timestamp: <unix_ms>
X-Nonce:     <1..128 个可见 ASCII 字符，推荐 32 位随机 hex>
X-Signature: <hex(HMAC-SHA256(token, canonical))>
```

```
canonical = METHOD + "\n" + PATH + "\n" + timestamp_ms + "\n" + nonce + "\n" + hex(sha256(body))
```

- 普通命令用节点 Token；`/force-off` 用独立的 force Token。
- 时间戳允许 ±300s；节点通过 SNTP 或管理端 `/api/v1/time` 校时，未校时返回 `503 CLOCK_NOT_SYNCED`。
- Nonce 与 `request_id` 在 10 分钟窗口内去重；相同 `request_id` 且请求内容相同时返回缓存响应，内容不同返回 `409 REQUEST_ID_REUSED`。
- 可选 `allowed_cidrs`（最多 4 条 IPv4 CIDR），在 HTTP 层校验来源 IP。
- 请求体最大 4096 字节。

#### GET `/health`（无鉴权）

```json
{ "ok": true, "firmware": "2.0.2", "uptime_ms": 123456 }
```

#### GET `/status`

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

#### POST `/power/pulse`

```json
{ "channel": 0, "duration_ms": 150, "active_level": 0, "request_id": "01J..." }
```

响应：

```json
{ "ok": true, "request_id": "01J...", "channel": 0,
  "applied_ms": 150, "scheduled": true, "busy_until_ms": 12345678 }
```

语义：**接收并调度**，HTTP 立即返回；5ms 高优先级守护任务在到期时把继电器恢复 `idle_level`，`loop()` 再调用 `tick()` 兜底。`duration_ms` 必须在 `10..min(channel.max_pulse_ms, 1000)` 内，越界直接返回 `400 PULSE_OUT_OF_RANGE`，不会静默夹紧。`active_level` 必须与 NVS 配置一致，否则返回 `400 ACTIVE_LEVEL_MISMATCH`（防止误触发）；通道忙返回 `409 CHANNEL_BUSY`。

#### POST `/reset/pulse`

```json
{ "channel": 1, "duration_ms": 150, "request_id": "01J..." }
```

与短脉冲使用同一套范围和通道锁，范围为 `10..min(channel.max_pulse_ms, 1000)`；不读取 `active_level`，适用于任意已配置通道。

#### POST `/force-off`

```json
{ "channel": 0, "duration_ms": 5000, "request_id": "01J..." }
```

- 必须用 force Token 签名；
- `duration_ms ∈ [4000, 6000]`，越界直接返回 `400 HOLD_OUT_OF_RANGE`，不做静默夹紧；
- 节点只校验 Token、签名、防重放和目标通道状态；管理员权限、二次确认与设备级串行锁由管理端负责，节点不解析 `confirm` 字段；
- 当前固件未额外实现节点侧“30 秒一次”限流，依赖管理端设备锁、`request_id` 幂等与同通道忙保护。

#### POST `/relay/release`

```json
{ "channel": 0, "request_id": "01J..." }
```

立即恢复到 `idle_level`，幂等；供管理端超时/退出兜底。

#### POST `/wifi`

```json
{ "ssid": "Lab-2.4G", "password": "********", "request_id": "01J..." }
```

- 有继电器脉冲执行中时拒绝（`409 RELAY_BUSY`）。
- 先将新凭据写入独立候选 NVS，不覆盖唯一正式配置；约 1.5 秒后重启尝试。
- 启动后优先尝试候选配置，最多等待 25 秒；失败自动回滚旧正式配置，成功后才提升为正式配置并清除候选。

#### POST `/ota`

```json
{
  "version": "2.0.2",
  "size_bytes": 1012345,
  "sha256": "<64 位小写 hex>",
  "url": "http://<powerd>/api/v1/firmware/download/<capability>",
  "request_id": "01J..."
}
```

响应立即返回 `state: "downloading"`。节点后台下载到非活动 OTA 槽，校验 Content-Length、总大小与 SHA-256，成功后重启。`size_bytes` 必须在 `1024..1310720`；`url` 必须指向管理端 `/api/v1/firmware/download/` capability 地址。

#### GET `/ota/status`

```json
{
  "ok": true,
  "state": "downloading",
  "message": "OTA download scheduled",
  "version": "2.0.2",
  "request_id": "01J...",
  "downloaded_bytes": 524288,
  "total_bytes": 1012345
}
```

`state` 包括 `idle`、`downloading`、`verifying`、`success`、`failed`。

#### POST `/config/channels`（规划，当前固件未提供）

签名后下发通道配置（GPIO、电平、pulse_ms、max_pulse_ms），校验后写 NVS，不重启生效。

#### POST `/reboot`（规划，当前固件未提供）

签名 + `confirm:true`，返回后重启。

### 7.4 配网流程

1. 首次启动或 NVS 无 Wi-Fi 配置时进入开放 AP 模式：SSID `PowerNode-XXXXXX`（MAC 后 3 字节），默认不设置密码。
2. 手机/电脑连接 AP 后，强制门户跳转 `http://192.168.4.1/manage`；本地管理页另需独立设备管理员密码，默认 `admin`，可通过编译宏 `POWER_NODE_ADMIN_PASSWORD` 覆盖，不因连上 AP 直接获得配置权限。
3. 管理员登录后，可在本地管理页点击“扫描附近 2.4GHz Wi-Fi”，通过 `GET /manage/wifi-scan` 获取附近网络并点击 SSID 自动填入表单（仍可手动输入，密码需手动填写）；随后填写：Wi-Fi SSID/密码（2.4GHz）、中心服务 HTTP origin、Enrollment Token ID/Token、节点名称、允许来源 CIDR、通道 JSON。节点普通 Token 与 Force Token 不再手工填写。
4. 保存到独立 NVS，约 1.5 秒后重启并连接 Wi-Fi；新配置失败时保留/回退旧正式配置。连续失败 60 秒会临时打开配网 AP。
5. 节点经 SNTP 或管理端 `/api/v1/time` 校时后，用 Enrollment Token 签名调用 `POST /api/v1/nodes/enroll`；管理端按 MAC 幂等创建节点并返回独立的 `node_id`、普通 Token、Force Token 与心跳间隔，节点写入 NVS 并清除 Enrollment Token。无需手工创建大量节点或抄写 Token。
6. STA 连网后提供 mDNS 本地管理入口 `http://powernode-xxxxxx.local/manage`（也可用节点 IP 的 `/manage`）。节点随后周期签名调用 `/api/v1/nodes/announce` 上报 IP、MAC、RSSI、固件版本、端口与通道状态。
7. 恢复入口：GPIO9 短按 50ms–2s 临时打开配网 AP 5 分钟（不清除原配置，超时或点击退出恢复原 Wi-Fi）；长按 5 秒释放全部继电器、清除 NVS 并重启；串口 115200 CLI 支持 `help/status/portal/reconnect/wifi-reset/factory-reset`，其中 `wifi-reset` 保留节点身份与 Token，仅清除 Wi-Fi。

### 7.5 LED 状态（GPIO8，低电平点亮）

| 表现 | 含义 |
|---|---|
| 350ms 闪烁 | AP 配网模式 |
| 150ms 闪烁 | STA 正在连接或等待 Wi-Fi 恢复 |
| 100ms 快闪 | OTA 下载中 |
| 常亮 | STA 已联网且未在下载 OTA |
| 自动禁用 | GPIO8 被配置为继电器通道 |

当前固件没有实现“双闪/三闪”故障码；具体错误以串口日志和 `/ota/status`、`/manage/status` 为准。

### 7.6 固件内部安全

- `esp_task_wdt` 8s 看门狗，高优先级继电器守护任务与 `loop()` 均持续喂狗；任何 HTTP 处理不得阻塞。
- 每个通道一个运行时脉冲截止时间；5ms 高优先级守护任务检查并强制回 idle，`loop()` 作为兜底再次调用 `tick()`。
- 上电第一件事：所有通道输出 `idle_level`，再初始化 Wi-Fi。
- NVS 保存 Wi-Fi、节点 ID、Token/Force Token、通道配置；Token 不以明文出现在日志。
- 命令并发：同通道忙返回 `409 CHANNEL_BUSY`；不同通道可并行（注意 5V 电源余量）。
- 请求体限制 4KB；JSON 解析失败返回 400；未知字段忽略。
- 命令类响应带 `request_id`，便于管理端对账；`/health` 不要求 `request_id`。
- OTA 下载使用一次性 capability URL，校验长度与 SHA-256 后写入非活动槽；新镜像完成初始化后调用 `esp_ota_mark_app_valid_cancel_rollback()` 确认启动。若 bootloader 启用 `CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE`，确认前掉电或重启会回滚旧槽；该回滚路径仍需在真实 ESP32-C3 上验证。

---

## 8. 固件编译产物、分区表与 esptool 刷写

### 8.1 构建产物

`firmware/esp32c3/` 构建后输出到 `dist/`：

| 文件 | 偏移 | 说明 |
|---|---|---|
| `bootloader.bin` | `0x0` | ESP32-C3 二级引导（注意 C3 是 0x0，不是 ESP32 的 0x1000） |
| `partitions.bin` | `0x8000` | 分区表 |
| `boot_app0.bin` | `0xE000` | Arduino OTA 启动选择数据（首次刷写需要） |
| `powernode.bin` | `0x10000` | 应用固件 |
| `powernode-c3-4mb-2.0.2.bin` | `0x0` | 合并镜像，**仅首次刷写**（会覆盖 NVS，清空配网） |
| `manifest.json` | — | 版本、角色偏移、SHA-256、大小、构建时间与 `ota_supported: true` |

升级时只刷 `powernode.bin` 到 `0x10000`，不要刷合并镜像，否则会清掉配网与 Token。

### 8.2 分区表（4MB Flash，带 OTA）

`firmware/esp32c3/partitions_powernode.csv`：

```csv
# Name,   Type, SubType, Offset,   Size,     Flags
nvs,      data, nvs,     0x9000,   0x5000,
otadata,  data, ota,     0xE000,   0x2000,
app0,     app,  ota_0,   0x10000,  0x140000,
app1,     app,  ota_1,   0x150000, 0x140000,
spiffs,   data, spiffs,  0x290000, 0x160000,
coredump, data, coredump,0x3F0000, 0x10000,
```

- 每个 app 分区 1.25MB；Wi-Fi + HTTP + OTA 固件通常在 900KB～1.1MB。
- 若固件逼近上限，可缩 `spiffs` 为 `0x80000`，把两个 app 扩到 `0x1B0000`（需同步改 `upload.maximum_size`）。
- 2MB Flash 的板子不能使用此表，需要无 OTA 的 2MB 分区方案（Phase 1 不使用 OTA，可另给 `partitions_2mb.csv`）。

### 8.3 编译

方式 A：PlatformIO（推荐，分区表最省事）

```bash
cd firmware/esp32c3
pio run -e esp32c3                 # 产物在 .pio/build/esp32c3/
./build.sh                         # 复制/改名/合并/生成 manifest → dist/
```

`platformio.ini`：

```ini
[env:esp32c3]
platform = espressif32
board = esp32-c3-devkitm-1
framework = arduino
board_build.flash_mode = dio
board_build.partitions = partitions_powernode.csv
monitor_speed = 115200
build_flags = -DCORE_DEBUG_LEVEL=2
```

方式 B：arduino-cli

```bash
arduino-cli core install esp32:esp32
# 将 partitions_powernode.csv 复制到 esp32 core 的 tools/partitions/ 下
arduino-cli compile \
  --fqbn esp32:esp32:esp32c3:CDCOnBoot=cdc,FlashSize=4M \
  --build-property build.partitions=powernode \
  --output-dir build powernode
```

### 8.4 esptool 刷写命令

以下命令使用 esptool 5.x（`flash-id`、`write-flash`、`merge-bin`、`erase-flash`）。

安装：

```bash
python3 -m pip install --user "esptool>=5,<6"
```

查看芯片与 Flash：

```bash
python3 -m esptool --chip esp32c3 --port /dev/ttyACM0 flash-id
```

首次刷写（分开写）：

```bash
python3 -m esptool --chip esp32c3 --port /dev/ttyACM0 --baud 460800 \
  --before default-reset --after hard-reset \
  write-flash --flash-mode dio --flash-freq 80m --flash-size 4MB \
  0x0     dist/bootloader.bin \
  0x8000  dist/partitions.bin \
  0xE000  dist/boot_app0.bin \
  0x10000 dist/powernode.bin
```

首次刷写（合并镜像，最省事）：

```bash
python3 -m esptool --chip esp32c3 --port /dev/ttyACM0 --baud 460800 \
  --before default-reset --after hard-reset \
  write-flash --flash-mode dio --flash-freq 80m --flash-size 4MB \
  0x0 dist/powernode-c3-4mb-2.0.2.bin
```

生成合并镜像：

```bash
python3 -m esptool --chip esp32c3 merge-bin \
  --flash-mode dio --flash-freq 80m --flash-size 4MB \
  -o dist/powernode-c3-4mb-2.0.2.bin \
  0x0 dist/bootloader.bin \
  0x8000 dist/partitions.bin \
  0xE000 dist/boot_app0.bin \
  0x10000 dist/powernode.bin
```

仅升级应用（保留 NVS/配网）：

```bash
python3 -m esptool --chip esp32c3 --port /dev/ttyACM0 --baud 460800 \
  --before default-reset --after hard-reset \
  write-flash --flash-mode dio --flash-freq 80m --flash-size 4MB \
  0x10000 dist/powernode.bin
```

擦除整片（谨慎）：

```bash
python3 -m esptool --chip esp32c3 --port /dev/ttyACM0 erase-flash
```

进入下载模式：多数 Super Mini 可自动复位；若失败，按住 BOOT（GPIO9）再插 USB/按 RST，然后松开。Linux 串口权限：`sudo usermod -aG dialout $USER`。macOS 设备名通常是 `/dev/cu.usbmodem*`。

### 8.5 首次配网与验收

1. 刷写合并镜像 → 重启。
2. LED 快闪，出现 AP `PowerNode-XXXXXX`。
3. 连接开放 AP（无密码），打开强制门户 `http://192.168.4.1/manage`，先输入设备管理员密码登录（默认 `admin`）。
4. 管理员先在管理端“节点管理 → 自动注册”创建 Enrollment Token；在节点本地页填写 Wi-Fi、服务地址、Enrollment Token ID/Token、名称、来源 CIDR 与通道 JSON（不再手工填写 Node/Force Token）。
5. 保存重启，节点连接 Wi-Fi、校时并自动注册，随后在节点列表出现并开始心跳；mDNS 管理入口为 `http://powernode-xxxxxx.local/manage`。
6. 浏览器/curl 验证：

```bash
curl -s http://192.168.1.42/health
curl -s -H "X-Node-Id: pc-desk-1" ... http://192.168.1.42/status
```

7. 管理端“测试节点连接” → 拉取固件版本与通道 → “测试继电器”只发 100ms 脉冲。
8. 接线验收：万用表测 COM/NO 通断；**先不接电脑主板**，用 LED/蜂鸣器验证；确认无电压串入后再并联到 POWER SW。

---

## 9. 安全设计

### 9.1 账号与 API

- Argon2id 密码哈希；登录限流（IP+用户名，5 次/分钟，指数退避）。
- JWT HS256，密钥文件 `/var/lib/powerd/jwt.key`（0600）；access 15 分钟；refresh 30 天、轮换、可撤销。
- RBAC：`viewer` 只读；`operator` 可执行普通动作/测试；`admin` 可改配置、强制关机、脚本、Token 轮换。
- 强制关机：单独权限 + 二次确认 + 独立节点 Force Token + 审计日志。
- 所有写操作记录 `actor_user_id`、`client_ip`、`request_id`。
- 响应不返回任何明文机密；日志脱敏（Token/密码/私钥字段替换为 `***`）。

### 9.2 机密存储

- AES-256-GCM；master key 32 字节，`/var/lib/powerd/master.key`，权限 0600，支持 `POWERD_MASTER_KEY_FILE` 覆盖。
- 每条机密独立 nonce（12 字节），AAD = `secret_id || kind`。
- 密钥轮换：Phase 3 提供 `powerd rekey`（先解密再加密，事务写入）。
- 数据库备份不包含 master key；两者分开存放。

### 9.3 节点通信

- 每节点独立 Token；Force Token 与普通 Token 分离。
- HMAC-SHA256 签名 + 时间戳 + Nonce + request_id 去重。
- 节点侧 `allowed_cidrs` 限制来源；默认只允许管理网段。
- Phase 1 HTTP 仅限可信 VLAN；Phase 3 HTTPS + 证书指纹 pin。
- 节点拒绝 `active_level` 与配置不一致的请求；拒绝超长脉冲；拒绝非配置通道。
- 管理端对节点响应做严格校验（`ok=true`、request_id 匹配、applied_ms ≤ 请求值）。

### 9.4 脚本

- 默认 `security.scripts_enabled=false`；开启需 admin 并在 UI 显示红色风险提示。
- 只允许绝对路径程序，必须位于 `/opt/powerd/scripts/`（可配置白名单目录），启动时 canonicalize 校验。
- 参数为 JSON 数组，逐项传给 `Command::new(program).args(...)`；**禁止 shell 拼接、禁止 `sh -c`**。
- `env_clear()` 后只注入白名单环境变量；超时 10s；`kill_on_drop(true)`；stdout/stderr 各截断 16KB。
- 可配置降权 UID/GID；工作目录固定；禁止继承敏感环境变量。
- 动作含脚本步骤时，仅 admin 可执行。

### 9.5 硬件侧

- 服务端、节点端、驱动端三层脉冲上限：全局 1000ms、通道/设备/步骤各自上限，取最小值。
- 上电、启动、异常、超时、SIGTERM 全部回 idle。
- 继电器板若为高电平触发，必须配置 `active_level=1`；否则会“上电即按下电源键”，这是最危险的配置错误，UI 需显著提示。
- 建议在继电器 IN 与 GND 之间加 10k 下拉/上拉（按模块有效电平），保证 SoC 未驱动时继电器不动作。
- 干接点并联到原按键两端，原按键保留；笔记本电源键焊盘不分极性。
- 台式机接 F_PANEL 的 POWER SW / RESET SW，不要接电源灯针脚。
- 禁止共地；禁止向主板注入 3.3V/5V。

---

## 10. 测试策略

### 10.1 单元测试（`power-core` / `power-store`）

- 脉冲夹紧：请求 0、50、150、9999、节点上限 500、全局 1000 的组合。
- 强制关机：3.999s 拒绝、4s 通过、6s 通过、6.001s 拒绝。
- 状态聚合：四种策略、LED 不能产生 online、全 error、部分 unknown。
- HMAC 规范串、时间戳窗口、nonce 重放、request_id 幂等。
- AES-GCM 往返、AAD 错误、密文篡改。
- 配置 JSON 校验：未知字段、非法电平、GPIO 冲突。

### 10.2 集成测试（`power-api`）

- `sqlite::memory:` + `tower::ServiceExt::oneshot`。
- 登录 → 建节点 → 建设备 → 执行动作 → 查日志 → WS 收到事件。
- 设备锁：并发两次执行，第二次 409。
- 节点不可达：502 + 日志 failed。
- 删除被引用节点：409。
- 权限矩阵：viewer 不能执行、operator 不能强制关机、admin 可以。

### 10.3 硬件 Mock

- `tools/powerd-mock-node`：实现 ESP32 协议（状态、脉冲、忙、超时、签名校验），可注入故障（延迟、500、错误签名）。
- `MockPowerDriver` / `MockStatusProbe`：内存状态，可断言调用次数与最终电平。
- 本地 GPIO 驱动在 CI 跳过；用 feature `mock` 替换 registry。
- 固件侧提供串口命令/自检接口，台架测试用 LED + 万用表，不接真实主板。

### 10.4 验收清单

- 断电重启后继电器不动作（上电默认 idle）。
- 连续快速点击 10 次，只产生一次脉冲，其余 409。
- 执行中断网/杀进程，继电器在 1.5s 内回 idle。
- 强制关机 5s 长按，日志完整，普通账号被拒。
- 节点 Token 错误/重放请求被拒。
- 状态探测：拔网线 → offline；睡眠 → sleeping（有 LED 时）；SSH 恢复 → online。
- 移动端完成开机/关机/强制关机全流程。

---

## 11. 部署

### 11.1 交叉编译（RV1106 ARMv7）

RV1106 是 32 位 ARMv7。项目默认使用 `armv7-unknown-linux-musleabihf` 静态目标，避免 Buildroot glibc/uclibc 版本差异；交叉构建脚本优先使用 `cargo-zigbuild` / `cross`，本地也支持 Zig C 编译器 + `rust-lld`：

```bash
rustup target add armv7-unknown-linux-musleabihf
./scripts/build-armv7.sh
# 输出：dist/powerd-<version>-armv7-musleabihf 及 .sha256
```

若板子实际是 aarch64，可显式覆盖目标：

```bash
TARGET=aarch64-unknown-linux-musl ./scripts/build-armv7.sh
```

内存只有 256MB 左右，建议：

```toml
[profile.release]
opt-level = "s"
lto = true
codegen-units = 1
strip = true
panic = "abort"
```

Tokio worker 线程默认 CPU 数（RV1106 单核）即可；SQLx 连接池 `max_connections=4`；探测并发限制为 8。

`scripts/build-armv7.sh` 会先构建 `web/dist`，再通过 `embed-web` feature 将 Vue 静态资源内嵌进单二进制。

### 11.2 systemd 与 Buildroot SysV init

`/etc/systemd/system/powerd.service`：

```ini
[Unit]
Description=LubanCat Remote Power Manager
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=powerd
Group=powerd
SupplementaryGroups=gpio
EnvironmentFile=/etc/powerd/powerd.env
ExecStart=/usr/local/bin/powerd serve
Restart=always
RestartSec=2
TimeoutStopSec=15
KillSignal=SIGTERM
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=/var/lib/powerd /etc/powerd
DeviceAllow=/dev/gpiochip0 rw
DeviceAllow=/dev/ttyUSB0 rw
# 按需：
# DeviceAllow=/dev/hidraw0 rw

[Install]
WantedBy=multi-user.target
```

目录：

```
/etc/powerd/powerd.env          # POWERD_MASTER_KEY_FILE / POWERD_JWT_KEY_FILE / RUST_LOG
/etc/powerd/upgrade.env         # powerd 自更新配置，0600 root:root
/var/lib/powerd/master.key      # 32 bytes, 0600
/var/lib/powerd/jwt.key         # 32+ bytes, 0600
/var/lib/powerd/powerd.db       # SQLite WAL
/var/lib/powerd/powerd.db-wal
/opt/powerd/scripts/            # 自定义脚本（默认禁用）
```

首次启动：

```bash
sudo powerd init
sudo POWERD_ADMIN_USERNAME=admin POWERD_ADMIN_PASSWORD='...' powerd serve
```

`powerd serve` 仅在 users 表为空时使用 `POWERD_ADMIN_*` 创建首个管理员，之后应移除这两项并重启。部署脚本 `deploy/install.sh` 会自动区分 systemd 与 Buildroot/BusyBox init；RV1106 首次启动默认监听 `0.0.0.0:80`，随机初始管理员密码只写入 root-only 文件 `/root/powerd-admin-password.txt`，服务启动成功后 init 会从 `/etc/powerd/powerd.env` 移除 bootstrap 密码。

服务端内嵌 mDNS responder，不依赖 Avahi：默认 `POWERD_MDNS_ENABLED=true`（非 loopback 监听时）、`POWERD_MDNS_HOSTNAME=powerd`，发布 `_http._tcp.local.` 服务、`powerd.local` 主机记录与 TXT `service=powerd&path=/&version=<version>`。`POWERD_MDNS_PORT` 省略时使用 `POWERD_BIND` 的实际监听端口，端口为 80 时对外 URL 省略 `:80`，最终地址为 `http://powerd.local`，监听 18080 时为 `http://powerd.local:18080`。lib 的 automatic address discovery 会在 DHCP/网卡地址变化时更新 A/AAAA 记录，因此局域网客户端无需跟踪板端 IP。mDNS 启动失败记录 warning 但不阻断 HTTP 服务；受限网络（AP 隔离、跨 VLAN）或 HTTPS 反向代理模式应关闭 mDNS。systemd 通过 `CAP_NET_BIND_SERVICE` 允许 `powerd` 绑定 80；Buildroot init 在启动期间临时降低 `net.ipv4.ip_unprivileged_port_start`，确认监听后恢复。

权限：`gpio` 组 + udev 规则（`/dev/gpiochip*` 0660 root:gpio）；串口用户加入 `dialout`。若不用 systemd 的 `DeviceAllow`，确保 `powerd` 用户对设备文件有读写权限。

### 11.3 备份与升级

- 备份：至少备份 SQLite（推荐 `sqlite3 /var/lib/powerd/powerd.db ".backup '/backup/powerd-$(date +%F).db'"`，保留 30 天）、`/var/lib/powerd/master.key`、`/var/lib/powerd/jwt.key`、`/etc/powerd/powerd.env` 与 `/etc/powerd/upgrade.env`；备份目录权限设为 `0700`，不要提交到 Git。
- `powerd` 二进制升级：`powerd self-update check` / `apply`（Buildroot 上可由 `/etc/init.d/S99powerd-upgrade` 调用 `powerd-upgrade loop`，systemd 使用常驻的 `powerd-upgrade.service`（`powerd-upgrade loop`））。从 GitHub Release 读取 `VERSION`、`powerd-armv7-musleabihf` 与 `.sha256`，校验 SHA-256 与 `--version` 后原子替换、保留 `.prev`、重启并轮询 `/api/v1/health`，失败自动回滚。该 loop 同时处理管理面板通过 `update/request.json` 提交的检查、升级、回退和重启请求。板端无 curl/openssl 也可用内置 rustls 通过 HTTPS 下载。
- 内核、Bootloader、rootfs 与 init 脚本升级：重新构建并刷写由 `yuzl1/RV06_03_Linux_SDK` 生成的 SD 卡镜像；该流程不走 `powerd self-update`。
- ESP32-C3 节点：首次刷写合并镜像；后续通过管理端节点页 OTA（只上传 `powernode.bin`，保留 NVS），节点校验 SHA-256 后切槽，并在初始化完成后确认启动镜像。自动回滚依赖 bootloader rollback 配置，需在真实 C3 上验收。
- 日志：systemd 使用 `journalctl -u powerd -f`；Buildroot 使用 `/var/log/powerd.log`（tmpfs，重启清空）。应用日志 JSON 格式包含 `request_id`。

---

## 12. 实施计划

详细任务、依赖、人日、验收和风险见 [`development-plan.md`](development-plan.md)。

该计划不再按「第一阶段 / 第二阶段 / 第三阶段」切交付边界，而是把全部需求作为一个整体，按硬件风险、技术依赖和可演示价值排序：

| 里程碑 | 主题 | 版本 |
|---|---|---|
| M0 | 工程基座与硬件可行性 | — |
| M1 | 核心域与执行内核 | — |
| M2 | 本地控制闭环 | v0.1.0 |
| M3 | ESP32-C3 节点闭环 | v0.2.0 |
| M4 | 状态、实时、多节点 | v0.3.0 |
| M5 | 完整电源动作 | v0.4.0 |
| M6 | 扩展执行面 | v0.5.0 |
| M7 | 平台能力（LED/OTA/HTTPS/多用户） | v0.6.0 |
| M8 | 硬化与 v1.0 | v1.0.0 |

原则：

- 固件从第一天按 `channels[]` 多通道实现，UI 先只暴露 1 路；
- 动作引擎从第一天支持多步骤，UI 先只编辑单步；
- 机密库、RBAC 字段、OTA 分区、节点协议版本号提前预留；
- 每个里程碑都必须能端到端演示，不做只有后端没有界面的半成品。

---

## 13. 风险与取舍

| 风险 | 处理 |
|---|---|
| RV1106 实际是 32 位 ARMv7，按 ARM64 编译会无法运行 | 默认 armv7 目标；部署前 `uname -m` 确认 |
| 继电器高/低电平配反，上电即触发 | 默认低电平；UI 强制显示有效电平；首次接线用 LED/蜂鸣器验收 |
| 5V 继电器模块不支持 3.3V 触发 | 配置中标记 `trigger_3v3`；不支持时要求加 NPN/MOS，UI 阻止直接使用 |
| GPIO8/9 被 LED/BOOT 占用 | 默认避开；GPIO9 长按仅用于配网复位，上电不强拉 |
| 网络中断导致继电器长期吸合 | 节点本地 `loop()` 守护 + 看门狗 + 管理端 `release` 三重兜底 |
| 连续点击导致重复脉冲 | 设备锁 + 通道锁 + 幂等键 + 节点 request_id 去重 |
| 状态误判（电源灯亮 ≠ 系统启动） | LED 仅作辅助；online 只由 SSH/HTTP 等系统级探测决定 |
| 自定义脚本命令注入 | 关闭 by default、argv 结构化、白名单目录、无 shell、admin only |
| SQLite 并发写 | WAL + busy_timeout + 单写者；日志异步批量写；Phase 3 可迁 PostgreSQL |
| 内存/Flash 受限 | release 体积优化、连接池 4、前端 gzip/内嵌、固件 app 1.25MB 预算 |
| 交叉编译依赖 libgpiod | 使用纯 Rust `gpio-cdev` 直接操作 `/dev/gpiochip*`，无需 C 库；保留 libgpiod feature |

---

## 附录 A：动作与驱动矩阵

| 动作 | 默认实现 | 可选实现 | 安全要求 |
|---|---|---|---|
| `power_on` | ESP32/本地 GPIO 脉冲 150ms | WOL、串口/HID 继电器、Webhook | 脉冲上限 1000ms |
| `power_off` | SSH `shutdown -h now` | 硬件短按（仅当系统无 SSH）、Webhook | 优先系统侧 |
| `restart` | SSH `reboot` | 硬件 RESET 脉冲（Phase 2） | 优先系统侧 |
| `force_power_off` | 硬件长按 5s | 智能插座 Webhook | admin + Force Token + 二次确认 |
| `hard_reset` | RESET SW 脉冲 150ms | — | 仅台式机/服务器；单独确认 |

## 附录 B：状态机

```
                 ┌──────────┐
   启动/配置变更  │ unknown  │
                 └────┬─────┘
        探测成功      │      探测失败
     ┌───────────────┼────────────────┐
     ▼               ▼                ▼
┌──────────┐   ┌──────────┐    ┌──────────┐
│ reachable│◀──│  online  │    │ offline  │
└────┬─────┘   └────┬─────┘    └────┬─────┘
     │              │               │ LED 亮
     │              │               ▼
     │              │          ┌──────────┐
     │              │          │ sleeping │
     │              │          └──────────┘
     └──────┬───────┴───────────────┘
            │ 执行动作
            ▼
      ┌──────────────┐  30s 后重新聚合
      │ transitioning│──────────────────▶ 上述状态
      └──────────────┘
```

`error` 为探测自身异常（认证失败、脚本错误、配置非法），优先于 offline 展示，但不参与“设备是否在线”的自动决策。
