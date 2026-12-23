export type Role = 'admin' | 'operator' | 'viewer'

export interface User {
  id: number
  username: string
  role: Role
  disabled: boolean
  created_at: string
  updated_at: string
  last_login_at?: string | null
}

export interface AuthResponse {
  access_token: string
  token_type: string
  expires_in: number
  user: User
}

export interface NodeChannel {
  channel: number
  name: string
  gpio: number | null
  idle_level: number
  active_level: number
  pulse_ms: number
  max_pulse_ms: number
}

export interface NodePort {
  port: number
  transport: string
  address?: string
  state?: string
  occupied?: boolean
  pid?: number | null
  process?: string | null
  service?: string
  managed?: boolean
  inferred?: boolean
}

export interface NodeView {
  id: string
  name: string
  type: string
  base_url: string
  allow_cidrs: string[]
  online: boolean
  last_seen: string | null
  firmware_version: string | null
  ip_address: string | null
  mac_address: string | null
  rssi: number | null
  ip_source: string
  ip_updated_at: string | null
  ports: NodePort[]
  gpios?: NodeGpio[]
  channel_count: number
  max_pulse_ms: number
  heartbeat_interval_ms: number
  tls_verify: boolean
  tls_fingerprint: string | null
  enabled: boolean
  token_hint: string | null
  force_token_hint: string | null
  channels: NodeChannel[]
  created_at: string
  updated_at: string
}

export interface NodeGpio {
  gpio: number
  usable: boolean
  reserved: boolean
  note: string
  channel: number | null
}

export interface NodeCreated extends NodeView {
  token: string
  force_token: string
}

export interface NodeRuntimeChannel {
  channel: number
  gpio?: number | null
  name?: string | null
  idle_level: number
  active_level: number
  level: number
  busy: boolean
  busy_until_ms?: number | null
  pulses: number
  last_pulse_ms: number
  fault: boolean
}

export interface NodeRuntimeStatus {
  ok: boolean
  node_id?: string
  name?: string
  firmware: string
  ip: string
  mac: string
  rssi?: number | null
  wifi_ssid?: string
  portal_active?: boolean
  uptime_ms: number
  max_pulse_ms: number
  wdt?: { enabled: boolean; timeout_ms: number }
  ports?: NodePort[]
  channels: NodeRuntimeChannel[]
}

export interface EnrollmentToken {
  id: string
  name: string
  allowed_cidrs: string[]
  expires_at: string | null
  max_uses: number
  use_count: number
  revoked_at: string | null
  secret_hint: string | null
  created_at: string
  updated_at?: string
}

export interface EnrollmentTokenCreated extends EnrollmentToken {
  token: string
  warning?: string
}

export interface FirmwareImage {
  id: string
  version: string
  filename: string
  sha256: string
  size_bytes: number
  notes: string
  created_at: string
}

export interface OtaJob {
  id: string
  node_id: string
  firmware_id: string
  state: string
  message: string
  created_at: string
  updated_at: string
}

export interface OtaStatusResponse {
  node_id: string
  supported: boolean
  job: OtaJob | null
  node_status: Record<string, unknown> | null
}

export interface TopologyAssignment {
  device_id: string | null
  device_name: string
  action: string
  slot?: string
  channel?: number
  step?: number
  bound?: boolean
}

export interface ServerGpioAssignment {
  device_id?: string | null
  device_name: string
  action: string
  slot?: string
  step?: number
}

export interface ServerGpioPin {
  pin: number | null
  label: string
  kind: string
  function: string
  gpiochip: string | null
  line: number | null
  chip_label: string | null
  line_verified: boolean
  selectable: boolean
  status: string
  assignments: ServerGpioAssignment[]
}

export interface ServerGpioPins {
  board: string
  pin_template_note: string
  logic_note: string
  gpio_chips: unknown[]
  pins: ServerGpioPin[]
  unmapped_local_gpios: Array<Record<string, unknown>>
}

export interface TopologyUnmappedLocalGpio {
  gpiochip: string
  line: number
  device_id: string | null
  device_name: string
  action: string
}

export interface TopologyPin {
  pin: number | null
  label: string
  kind: string
  function: string
  gpiochip?: string | null
  line?: number | null
  gpio?: number | null
  chip_label?: string | null
  line_verified?: boolean
  status: string
  assignments: TopologyAssignment[]
}

export interface TopologyServerPort extends NodePort {
  occupied: boolean
  pid: number | null
  process: string | null
  service: string
  managed: boolean
  inferred: boolean
}

export interface TopologyControlPath {
  action: string
  step: number
  driver_type: string
  summary: string
  node_id?: string | null
  channel?: number | null
  gpio?: number | null
  local_gpiochip?: string | null
  local_line?: number | null
  physical_pin?: number | null
  discovered_ip?: string | null
}

export interface TopologyDevice {
  id: string
  name: string
  description: string
  form_factor: string
  enabled: boolean
  status: string
  last_status_at: string | null
  macs: string[]
  discovered_ip: string | null
  ip_source: string | null
  ip_confidence: number | null
  ip_last_seen: string | null
  ip_stale: boolean
  control_paths: TopologyControlPath[]
  probes: Array<{
    id: string
    name: string
    kind: string
    enabled: boolean
    target: string
    state: string
    checked_at: string | null
  }>
}

export interface TopologyNode {
  id: string
  name: string
  type: string
  base_url: string
  online: boolean
  enabled: boolean
  ip_address: string | null
  mac_address: string | null
  rssi: number | null
  firmware_version: string | null
  last_seen: string | null
  heartbeat_interval_ms: number
  ports: TopologyServerPort[]
  pins: TopologyPin[]
  channels: NodeChannel[]
  board: string
  pin_note: string
}

export interface TopologyPeerCandidate {
  mac: string
  ip: string | null
  hostname: string | null
  source: string
  confidence: number
  last_seen: string | null
  expires_at: string | null
  stale: boolean
}

export interface TopologyPeer extends TopologyPeerCandidate {
  candidates: TopologyPeerCandidate[]
}

export interface NetworkInterface {
  name: string
  mac: string
  state: string
  type: string
  up: boolean
}

export interface TopologyResponse {
  generated_at: string
  server: {
    hostname: string
    board: string
    powerd_port: number
    ports: TopologyServerPort[]
    interfaces: NetworkInterface[]
    pins: TopologyPin[]
    pin_template_note: string
    logic_note?: string
    unmapped_local_gpios: TopologyUnmappedLocalGpio[]
  }
  nodes: TopologyNode[]
  devices: TopologyDevice[]
  peers: TopologyPeer[]
  ip_resolution: {
    strategy: Array<{ source: string; priority: number; description: string }>
    hint: string
  }
}

export interface Device {
  id: string
  name: string
  description: string
  form_factor: 'laptop' | 'desktop' | 'server' | 'other'
  enabled: boolean
  sort_order: number
  tags: string[]
  power_driver_type: string
  power_node_id: string | null
  power_channel: number | null
  reset_driver_type: string | null
  reset_node_id: string | null
  reset_channel: number | null
  power_local_gpiochip: string | null
  power_local_line: number | null
  reset_local_gpiochip: string | null
  reset_local_line: number | null
  pulse_ms: number
  active_level: number
  force_off_ms: number
  status: string
  status_aggregation: string
  status_aggregation_config: { threshold?: number }
  status_detail: Record<string, unknown>
  last_status_at: string | null
  last_online_at: string | null
  created_at: string
  updated_at: string
}

export interface ActionStep {
  id?: string
  action_id?: string
  seq?: number
  driver_type: string
  config: string | Record<string, unknown>
  wait_after_ms: number
  timeout_ms: number
  continue_on_error: boolean
}

export interface DeviceAction {
  id: string
  device_id: string
  action: string
  enabled: boolean
  confirm_required: boolean
  timeout_ms: number
  steps: ActionStep[]
  created_at: string
  updated_at: string
}

export interface Probe {
  id: string
  device_id: string
  name: string
  kind: string
  enabled: boolean
  config: string | Record<string, unknown>
  expect: string | Record<string, unknown>
  interval_ms: number
  timeout_ms: number
  retry: number
  priority: number
  weight: number
  last_state: string
  last_checked_at: string | null
  last_latency_ms: number | null
  last_detail: string | Record<string, unknown>
  last_error: string | null
  created_at: string
  updated_at: string
}

export interface OperationLog {
  id: number
  device_id: string | null
  node_id: string | null
  action: string
  trigger_source: string
  actor_user_id: number | null
  request_id: string | null
  idempotency_key: string | null
  client_ip: string | null
  start_time: string
  end_time: string | null
  status: string
  output: string
  error: string | null
  detail: string
  created_at: string
}

export interface DeviceDetail {
  device: Device
  actions: DeviceAction[]
  probes: Probe[]
  recent_logs: OperationLog[]
}

export interface SecretMeta {
  id: string
  name: string
  kind: string
  hint: string | null
  created_at: string
  updated_at: string
}

export interface SystemFeatures {
  web_embedded: boolean
  ota: boolean
  https_server: boolean
}

export interface SystemInfo {
  service: string
  version: string
  hostname: string
  uptime_seconds: number
  database_bytes: number
  device_count: number
  node_count: number
  online_node_count: number
  drivers: string[]
  scripts_enabled: boolean
  features: SystemFeatures
}
