export const DRIVER_OPTIONS = [
  { label: '鲁班猫本地 GPIO', value: 'local_gpio' },
  { label: 'USB LCUS 串口继电器', value: 'local_serial_relay' },
  { label: 'USB HID 继电器', value: 'local_hid_relay' },
  { label: 'ESP32-C3 节点', value: 'esp32c3_node' },
  { label: 'WOL 网络唤醒', value: 'wol' },
  { label: 'SSH 远程命令', value: 'ssh' },
  { label: 'HTTP Webhook', value: 'http_webhook' },
  { label: 'MQTT', value: 'mqtt' },
  { label: '自定义脚本（高风险）', value: 'custom_script' },
]

export const DRIVER_LABELS: Record<string, string> = Object.fromEntries(
  DRIVER_OPTIONS.map((item) => [item.value, item.label]),
)

export const ACTION_OPTIONS = [
  { value: 'power_on', label: '开机', description: '短按 POWER SW，默认 100～300 ms' },
  { value: 'power_off', label: '正常关机', description: '优先通过 SSH / 系统命令执行' },
  { value: 'restart', label: '正常重启', description: '优先通过 SSH / 系统命令执行' },
  { value: 'force_power_off', label: '强制关机', description: '长按 POWER SW 4～6 秒，独立权限' },
  { value: 'hard_reset', label: '硬件复位', description: '短按 RESET SW' },
]

export const ACTION_LABELS: Record<string, string> = Object.fromEntries(
  ACTION_OPTIONS.map((item) => [item.value, item.label]),
)

export const STATUS_LABELS: Record<string, string> = {
  unknown: '未知',
  offline: '离线',
  reachable: '网络可达',
  online: '在线',
  sleeping: '休眠',
  error: '异常',
  transitioning: '切换中',
  queued: '排队中',
  running: '执行中',
  success: '成功',
  failed: '失败',
  pending: '待处理',
}

export const PROBE_OPTIONS = [
  { label: 'Ping', value: 'ping' },
  { label: 'TCP 端口', value: 'tcp' },
  { label: 'SSH', value: 'ssh' },
  { label: 'HTTP', value: 'http' },
  { label: '自定义脚本', value: 'script' },
  { label: 'ESP32 POWER LED（预留）', value: 'esp_led', disabled: true },
  { label: '鲁班猫 GPIO 输入（预留）', value: 'gpio_input', disabled: true },
]

export const PROBE_LABELS: Record<string, string> = Object.fromEntries(
  PROBE_OPTIONS.map((item) => [item.value, item.label]),
)

export const FORM_FACTOR_OPTIONS = [
  { label: '笔记本', value: 'laptop' },
  { label: '台式机', value: 'desktop' },
  { label: '服务器', value: 'server' },
  { label: '其他', value: 'other' },
]

export const FORM_FACTOR_LABELS: Record<string, string> = Object.fromEntries(
  FORM_FACTOR_OPTIONS.map((item) => [item.value, item.label]),
)

export const AGGREGATION_OPTIONS = [
  { label: '任一探测器在线', value: 'any_online' },
  { label: '全部探测器在线', value: 'all_online' },
  { label: '按优先级', value: 'priority' },
  { label: '加权阈值', value: 'weighted' },
]
