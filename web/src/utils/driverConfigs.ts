import type { NodeView } from '@/api/types'

export function defaultDriverConfig(driver: string, nodes: NodeView[] = []): Record<string, any> {
  switch (driver) {
    case 'local_gpio':
      return {
        gpiochip: '/dev/gpiochip0',
        line: 4,
        active_level: 0,
        idle_level: 1,
        pulse_ms: 150,
        max_pulse_ms: 1000,
      }
    case 'local_serial_relay':
      return {
        port: '/dev/ttyUSB0',
        baud: 9600,
        protocol: 'lcus',
        channel: 1,
        active_level: 1,
        idle_level: 0,
        pulse_ms: 150,
        max_pulse_ms: 1000,
      }
    case 'local_hid_relay':
      return {
        vendor_id: '16c0',
        product_id: '05df',
        channel: 0,
        active_level: 1,
        idle_level: 0,
        pulse_ms: 150,
        max_pulse_ms: 1000,
        report_id: 0,
      }
    case 'esp32c3_node': {
      const node = nodes.find((item) => item.enabled) ?? nodes[0]
      const channel = node?.channels[0]
      return {
        node_id: node?.id ?? '',
        channel: channel?.channel ?? 0,
        active_level: channel?.active_level ?? 0,
        idle_level: channel?.idle_level ?? 1,
        pulse_ms: channel?.pulse_ms ?? 150,
        max_pulse_ms: Math.min(channel?.max_pulse_ms ?? 1000, node?.max_pulse_ms ?? 1000, 1000),
      }
    }
    case 'wol':
      return { mac: 'AA:BB:CC:DD:EE:FF', broadcast: '255.255.255.255', port: 9 }
    case 'ssh':
      return {
        host: '',
        port: 22,
        user: '',
        auth_secret_id: '',
        host_key_sha256: '',
        command: 'systemctl poweroff',
        connect_timeout_ms: 5000,
        command_timeout_ms: 10000,
      }
    case 'http_webhook':
      return {
        url: '',
        method: 'POST',
        headers: {},
        body: {},
        expect_status: [200, 204],
        verify_tls: true,
      }
    case 'mqtt':
      return {
        broker: 'mqtt://127.0.0.1',
        port: 1883,
        topic: '',
        payload: {},
        qos: 1,
        retain: false,
      }
    case 'custom_script':
      return {
        program: '',
        args: [],
        env: {},
        timeout_ms: 5000,
      }
    default:
      return {}
  }
}

export function defaultProbeConfig(kind: string): Record<string, any> {
  switch (kind) {
    case 'ping':
      return { host: '', count: 1, interval_ms: 500, timeout_ms: 3000 }
    case 'tcp':
      return { host: '', port: 22, timeout_ms: 3000 }
    case 'http':
      return {
        url: '',
        method: 'GET',
        headers: {},
        expect_status: [200],
        verify_tls: true,
        timeout_ms: 3000,
      }
    case 'ssh':
      return {
        host: '',
        port: 22,
        user: '',
        auth_secret_id: '',
        host_key_sha256: '',
        command: 'true',
        connect_timeout_ms: 5000,
        timeout_ms: 3000,
      }
    case 'script':
      return {
        program: '',
        args: [],
        env: {},
        timeout_ms: 3000,
        exit_code_map: {},
      }
    default:
      return {}
  }
}
