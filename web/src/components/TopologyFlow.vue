<script setup lang="ts">
import { computed } from 'vue'
import type { TopologyControlPath, TopologyDevice, TopologyResponse } from '@/api/types'
import StatusTag from '@/components/StatusTag.vue'
import { ACTION_LABELS, DRIVER_LABELS } from '@/utils/catalog'
import { formatTime } from '@/utils/format'

interface FlowEdge {
  key: string
  controllerKey: string
  source: string
  channel: number | null
  actions: string[]
  actionSet: Set<string>
  targetId: string
  targetName: string
  targetStatus: string
  targetMeta: string
  unbound: boolean
}

interface FlowController {
  key: string
  kind: 'local' | 'esp32' | 'network'
  name: string
  subtitle: string
  online: boolean | null
  meta: Array<{ label: string; value: string }>
  edges: FlowEdge[]
  order: number
}

interface ControllerSeed {
  key: string
  kind: FlowController['kind']
  name: string
  subtitle: string
  online: boolean | null
  meta: Array<{ label: string; value: string }>
  order: number
}

const { topology } = defineProps<{ topology: TopologyResponse }>()

const activeInterfaces = computed(() =>
  topology.server.interfaces.filter((iface) => iface.up),
)
const onlineNodeCount = computed(
  () => topology.nodes.filter((node) => node.online).length,
)
const totalPathCount = computed(() =>
  topology.devices.reduce((total, device) => total + device.control_paths.length, 0),
)

function actionLabel(action: string) {
  return ACTION_LABELS[action] ?? action
}

function driverLabel(driver: string) {
  return DRIVER_LABELS[driver] ?? driver
}

function sourceForPath(path: TopologyControlPath): string {
  if (path.driver_type === 'esp32c3_node') {
    const node = topology.nodes.find((item) => item.id === path.node_id)
    const channel = node?.channels.find((item) => item.channel === path.channel)
    const channelNumber = path.channel ?? channel?.channel
    const gpio = channel?.gpio
    if (channelNumber === null || channelNumber === undefined) {
      return path.summary || '未绑定通道'
    }
    const parts = [`CH${channelNumber}`]
    if (gpio !== null && gpio !== undefined) parts.push(`GPIO${gpio}`)
    if (channel?.name) parts.push(channel.name)
    return parts.join(' · ')
  }
  if (path.driver_type === 'local_gpio') {
    const parts: string[] = []
    if (path.local_gpiochip && path.local_line !== null && path.local_line !== undefined) {
      parts.push(`${path.local_gpiochip} line ${path.local_line}`)
    } else if (path.gpio !== null && path.gpio !== undefined) {
      parts.push(`GPIO${path.gpio}`)
    }
    if (path.physical_pin !== null && path.physical_pin !== undefined) {
      parts.push(`排针 ${path.physical_pin}`)
    }
    return parts.join(' · ') || path.summary || '本地 GPIO'
  }
  return path.summary || driverLabel(path.driver_type)
}

function seedForPath(path: TopologyControlPath): ControllerSeed {
  if (path.driver_type === 'esp32c3_node') {
    const node = topology.nodes.find((item) => item.id === path.node_id)
    return {
      key: `node:${path.node_id ?? 'unassigned'}`,
      kind: 'esp32',
      name: node?.name ?? `未登记节点 ${path.node_id ?? ''}`.trim(),
      subtitle: node?.base_url ?? '等待节点上报地址',
      online: node?.online ?? false,
      meta: [
        { label: 'IP', value: node?.ip_address ?? '—' },
        { label: 'Wi-Fi', value: node?.rssi !== null && node?.rssi !== undefined ? `${node.rssi} dBm` : '—' },
        { label: '固件', value: node?.firmware_version ?? '—' },
        { label: '心跳', value: formatTime(node?.last_seen) },
      ],
      order: 100 + Math.max(0, topology.nodes.findIndex((item) => item.id === path.node_id)),
    }
  }
  if (path.driver_type === 'local_gpio') {
    return {
      key: 'local:local_gpio',
      kind: 'local',
      name: '鲁班猫本地 GPIO',
      subtitle: 'RV1106 gpio-cdev · 无源干接点',
      online: null,
      meta: [
        { label: '输出方式', value: 'gpio-cdev' },
        { label: '脉冲保护', value: '≤ 1000 ms' },
        { label: '接线', value: 'COM / NO 干接点' },
      ],
      order: 10,
    }
  }
  if (path.driver_type === 'local_serial_relay' || path.driver_type === 'local_hid_relay') {
    return {
      key: `local:${path.driver_type}`,
      kind: 'local',
      name: driverLabel(path.driver_type),
      subtitle: path.driver_type === 'local_serial_relay' ? 'USB 串口继电器' : 'USB HID 继电器',
      online: null,
      meta: [
        { label: '连接', value: '鲁班猫 USB' },
        { label: '输出', value: 'COM / NO 干接点' },
      ],
      order: 20,
    }
  }
  return {
    key: `network:${path.driver_type}`,
    kind: 'network',
    name: driverLabel(path.driver_type),
    subtitle: '局域网 / 系统侧执行',
    online: null,
    meta: [
      { label: '路径', value: path.summary || driverLabel(path.driver_type) },
      { label: '方式', value: '网络驱动' },
    ],
    order: 500,
  }
}

function targetMeta(device: TopologyDevice, path: TopologyControlPath): string {
  const parts: string[] = []
  if (device.discovered_ip) {
    parts.push(`IP ${device.discovered_ip}`)
    if (device.ip_stale) parts.push('stale')
  } else if (path.discovered_ip) {
    parts.push(`IP ${path.discovered_ip}`)
  }
  if (device.macs.length) parts.push(`MAC ${device.macs[0]}`)
  return parts.join(' · ') || device.description || '尚未发现 IP'
}

const controllers = computed<FlowController[]>(() => {
  const controllerMap = new Map<string, FlowController>()
  const edgeMap = new Map<string, FlowEdge>()

  function ensureController(seed: ControllerSeed) {
    const existing = controllerMap.get(seed.key)
    if (existing) return existing
    const created: FlowController = { ...seed, edges: [] }
    controllerMap.set(seed.key, created)
    return created
  }

  for (const device of topology.devices) {
    for (const path of device.control_paths) {
      const seed = seedForPath(path)
      ensureController(seed)
      const source = sourceForPath(path)
      const action = actionLabel(path.action)
      const edgeKey = `${seed.key}|${source}|${device.id}`
      let edge = edgeMap.get(edgeKey)
      if (!edge) {
        edge = {
          key: edgeKey,
          controllerKey: seed.key,
          source,
          channel: path.channel ?? null,
          actions: [],
          actionSet: new Set<string>(),
          targetId: device.id,
          targetName: device.name,
          targetStatus: device.status,
          targetMeta: targetMeta(device, path),
          unbound: false,
        }
        edgeMap.set(edgeKey, edge)
      }
      edge.actionSet.add(action)
      edge.targetMeta = targetMeta(device, path)
    }
  }

  for (const node of topology.nodes) {
    const key = `node:${node.id}`
    ensureController({
      key,
      kind: 'esp32',
      name: node.name,
      subtitle: node.base_url,
      online: node.online,
      meta: [
        { label: 'IP', value: node.ip_address ?? '—' },
        {
          label: 'Wi-Fi',
          value: node.rssi !== null && node.rssi !== undefined ? `${node.rssi} dBm` : '—',
        },
        { label: '固件', value: node.firmware_version ?? '—' },
        { label: '心跳', value: formatTime(node.last_seen) },
      ],
      order: 100 + Math.max(0, topology.nodes.findIndex((item) => item.id === node.id)),
    })
  }

  for (const edge of edgeMap.values()) {
    edge.actions = [...edge.actionSet]
    controllerMap.get(edge.controllerKey)?.edges.push(edge)
  }

  for (const node of topology.nodes) {
    const controller = controllerMap.get(`node:${node.id}`)
    if (!controller) continue
    const boundChannels = new Set(
      controller.edges
        .map((edge) => edge.channel)
        .filter((channel): channel is number => channel !== null),
    )
    for (const channel of node.channels) {
      if (boundChannels.has(channel.channel)) continue
      const parts = [`CH${channel.channel}`]
      if (channel.gpio !== null && channel.gpio !== undefined) parts.push(`GPIO${channel.gpio}`)
      if (channel.name) parts.push(channel.name)
      controller.edges.push({
        key: `unbound:${node.id}:${channel.channel}`,
        controllerKey: controller.key,
        source: parts.join(' · '),
        channel: channel.channel,
        actions: [],
        actionSet: new Set<string>(),
        targetId: '',
        targetName: '未绑定设备',
        targetStatus: '',
        targetMeta: '可在设备管理中选择该节点与通道',
        unbound: true,
      })
    }
    controller.edges.sort((left, right) => (left.channel ?? 999) - (right.channel ?? 999))
  }

  return [...controllerMap.values()].sort(
    (left, right) => left.order - right.order || left.name.localeCompare(right.name),
  )
})

function kindLabel(kind: FlowController['kind']) {
  if (kind === 'local') return '本地直连'
  if (kind === 'esp32') return '分布式节点'
  return '网络驱动'
}
</script>

<template>
  <section class="topology-flow-section">
    <div class="flow-heading">
      <div>
        <h2 class="section-title">端到端控制流程图</h2>
        <p class="section-subtitle">
          从中心服务出发，沿网络/本地总线追踪到每个 GPIO、继电器通道和目标电脑
        </p>
      </div>
      <div class="row">
        <span class="flow-legend"><i class="legend-dot local" />本地</span>
        <span class="flow-legend"><i class="legend-dot esp32" />ESP32-C3</span>
        <span class="flow-legend"><i class="legend-dot network" />网络驱动</span>
      </div>
    </div>

    <div class="flow-chart">
      <article class="flow-root-card">
        <div class="flow-root-icon">RV</div>
        <div class="flow-root-copy">
          <span class="flow-eyebrow">中心管理服务</span>
          <strong>{{ topology.server.hostname }}</strong>
          <span class="muted small-text">{{ topology.server.board }} · powerd :{{ topology.server.powerd_port }}</span>
        </div>
        <div class="flow-root-stats">
          <span><b>{{ topology.devices.length }}</b> 设备</span>
          <span><b>{{ onlineNodeCount }}/{{ topology.nodes.length }}</b> 节点在线</span>
          <span><b>{{ totalPathCount }}</b> 控制路径</span>
        </div>
      </article>

      <div class="flow-stem" aria-hidden="true">
        <span class="flow-line" />
        <span class="flow-arrow-down">▼</span>
      </div>

      <article class="flow-bus">
        <div class="flow-bus-copy">
          <span class="flow-eyebrow">网络 / 控制总线</span>
          <strong>局域网与板载接口</strong>
          <span class="muted small-text">
            {{ activeInterfaces.length }} 个活跃接口 · {{ topology.peers.length }} 个已发现邻居
          </span>
        </div>
        <div class="flow-interface-list">
          <span
            v-for="iface in topology.server.interfaces"
            :key="iface.name"
            class="flow-interface-pill"
            :class="{ active: iface.up }"
          >
            <i class="legend-dot" :class="iface.type === 'wifi' ? 'esp32' : 'local'" />
            {{ iface.name }} · {{ iface.up ? iface.state : 'down' }}
          </span>
        </div>
      </article>

      <div class="flow-stem" aria-hidden="true">
        <span class="flow-line" />
        <span class="flow-split-label">分发到执行面</span>
        <span class="flow-arrow-down">▼</span>
      </div>

      <div v-if="controllers.length" class="flow-controller-grid">
        <article
          v-for="controller in controllers"
          :key="controller.key"
          class="flow-controller"
          :class="`kind-${controller.kind}`"
        >
          <div class="flow-controller-head">
            <div class="flow-controller-title">
              <span class="controller-kind">{{ kindLabel(controller.kind) }}</span>
              <strong>{{ controller.name }}</strong>
              <span class="muted small-text">{{ controller.subtitle }}</span>
            </div>
            <span v-if="controller.online !== null" class="controller-state" :class="{ online: controller.online }">
              <i class="online-dot" :class="{ online: controller.online }" />
              {{ controller.online ? '在线' : '离线' }}
            </span>
            <span v-else class="controller-state">{{ controller.kind === 'local' ? '本地直连' : '网络可用' }}</span>
          </div>

          <div class="flow-meta">
            <div v-for="item in controller.meta" :key="item.label">
              <span>{{ item.label }}</span>
              <strong class="mono">{{ item.value }}</strong>
            </div>
          </div>

          <div class="flow-edge-list">
            <div
              v-for="edge in controller.edges"
              :key="edge.key"
              class="flow-edge"
              :class="{ unbound: edge.unbound }"
            >
              <div class="flow-source">
                <span class="flow-pin mono">{{ edge.source }}</span>
                <span v-if="edge.actions.length" class="flow-action">
                  {{ edge.actions.join(' / ') }}
                </span>
                <span v-else class="muted small-text">空闲通道</span>
              </div>
              <span class="flow-arrow" aria-hidden="true">→</span>
              <div v-if="!edge.unbound" class="flow-target">
                <div class="flow-target-head">
                  <strong>{{ edge.targetName }}</strong>
                  <StatusTag :status="edge.targetStatus" />
                </div>
                <span class="muted small-text">{{ edge.targetMeta }}</span>
              </div>
              <div v-else class="flow-target flow-target-empty">
                <strong>{{ edge.targetName }}</strong>
                <span class="muted small-text">{{ edge.targetMeta }}</span>
              </div>
            </div>
          </div>
        </article>
      </div>
      <div v-else class="empty-state">
        尚无控制路径。先在“设备管理”中添加设备并配置本地 GPIO、ESP32-C3 或网络动作。
      </div>
    </div>
  </section>
</template>

<style scoped>
.topology-flow-section {
  display: flex;
  flex-direction: column;
  gap: 18px;
}
.flow-heading {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 14px;
  flex-wrap: wrap;
}
.flow-legend {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  color: var(--pd-muted);
  font-size: 11px;
  white-space: nowrap;
}
.legend-dot {
  width: 8px;
  height: 8px;
  display: inline-block;
  border-radius: 50%;
  background: #94a3b8;
}
.legend-dot.local {
  background: #0f766e;
}
.legend-dot.esp32 {
  background: #2563eb;
}
.legend-dot.network {
  background: #d97706;
}
.flow-chart {
  display: flex;
  flex-direction: column;
  align-items: stretch;
  padding: 18px;
  border: 1px solid var(--pd-border);
  border-radius: 16px;
  background:
    radial-gradient(circle at 50% 0%, rgba(15, 118, 110, 0.08), transparent 28rem),
    color-mix(in srgb, var(--pd-bg) 58%, transparent);
}
.flow-root-card {
  width: min(650px, 100%);
  margin: 0 auto;
  padding: 15px 18px;
  display: flex;
  align-items: center;
  gap: 14px;
  flex-wrap: wrap;
  border: 1px solid color-mix(in srgb, var(--pd-accent) 35%, var(--pd-border));
  border-radius: 14px;
  background: var(--pd-panel-solid);
  box-shadow: 0 8px 22px rgba(15, 118, 110, 0.08);
}
.flow-root-icon {
  width: 42px;
  height: 42px;
  flex: 0 0 42px;
  display: grid;
  place-items: center;
  border-radius: 12px;
  color: white;
  background: linear-gradient(135deg, #0f766e, #0d9488);
  font-size: 13px;
  font-weight: 800;
}
.flow-root-copy {
  min-width: 190px;
  flex: 1;
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.flow-root-copy strong {
  font-size: 17px;
}
.flow-eyebrow {
  color: var(--pd-accent);
  font-size: 10px;
  font-weight: 800;
  letter-spacing: 0.08em;
  text-transform: uppercase;
}
.flow-root-stats {
  display: flex;
  gap: 12px;
  flex-wrap: wrap;
}
.flow-root-stats span {
  color: var(--pd-muted);
  font-size: 11px;
}
.flow-root-stats b {
  color: var(--pd-text);
  font-size: 14px;
}
.flow-stem {
  min-height: 38px;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 3px;
}
.flow-line {
  width: 2px;
  height: 20px;
  background: linear-gradient(var(--pd-accent), color-mix(in srgb, var(--pd-accent) 35%, transparent));
}
.flow-arrow-down {
  color: var(--pd-accent);
  font-size: 9px;
  line-height: 1;
}
.flow-split-label {
  padding: 2px 9px;
  border-radius: 999px;
  color: var(--pd-muted);
  background: var(--pd-panel-solid);
  border: 1px solid var(--pd-border);
  font-size: 10px;
  font-weight: 700;
}
.flow-bus {
  width: min(860px, 100%);
  margin: 0 auto;
  padding: 13px 16px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 14px;
  flex-wrap: wrap;
  border: 1px dashed color-mix(in srgb, var(--pd-accent) 48%, var(--pd-border));
  border-radius: 13px;
  background: color-mix(in srgb, var(--pd-panel-solid) 82%, transparent);
}
.flow-bus-copy {
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.flow-interface-list {
  display: flex;
  gap: 7px;
  flex-wrap: wrap;
  justify-content: flex-end;
}
.flow-interface-pill {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 4px 8px;
  border: 1px solid var(--pd-border);
  border-radius: 999px;
  color: var(--pd-muted);
  font-size: 11px;
}
.flow-interface-pill.active {
  color: var(--pd-text);
  background: var(--pd-accent-soft);
  border-color: color-mix(in srgb, var(--pd-accent) 28%, var(--pd-border));
}
.flow-controller-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(330px, 1fr));
  gap: 14px;
}
.flow-controller {
  position: relative;
  padding: 15px;
  display: flex;
  flex-direction: column;
  gap: 12px;
  border: 1px solid var(--pd-border);
  border-top: 3px solid #94a3b8;
  border-radius: 13px;
  background: var(--pd-panel-solid);
  box-shadow: 0 5px 18px rgba(15, 23, 42, 0.04);
}
.flow-controller::before {
  content: '';
  position: absolute;
  top: -15px;
  left: 50%;
  width: 1px;
  height: 12px;
  background: var(--pd-border);
}
.flow-controller.kind-local {
  border-top-color: #0f766e;
}
.flow-controller.kind-esp32 {
  border-top-color: #2563eb;
}
.flow-controller.kind-network {
  border-top-color: #d97706;
}
.flow-controller-head {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 10px;
}
.flow-controller-title {
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.flow-controller-title strong {
  font-size: 14px;
}
.controller-kind {
  width: fit-content;
  padding: 2px 6px;
  border-radius: 5px;
  color: var(--pd-muted);
  background: color-mix(in srgb, var(--pd-bg) 65%, transparent);
  font-size: 9px;
  font-weight: 800;
  letter-spacing: 0.04em;
}
.controller-state {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  color: var(--pd-muted);
  font-size: 11px;
  white-space: nowrap;
}
.online-dot {
  width: 8px;
  height: 8px;
  border-radius: 50%;
  background: #94a3b8;
}
.online-dot.online {
  background: #10b981;
  box-shadow: 0 0 0 3px rgba(16, 185, 129, 0.14);
}
.flow-meta {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 7px;
}
.flow-meta > div {
  min-width: 0;
  padding: 7px 9px;
  border-radius: 8px;
  background: color-mix(in srgb, var(--pd-bg) 55%, transparent);
}
.flow-meta span,
.flow-meta strong {
  display: block;
}
.flow-meta span {
  margin-bottom: 2px;
  color: var(--pd-muted);
  font-size: 9px;
  font-weight: 700;
}
.flow-meta strong {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 11px;
}
.flow-edge-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.flow-edge {
  display: grid;
  grid-template-columns: minmax(0, 1fr) auto minmax(0, 1.05fr);
  align-items: center;
  gap: 8px;
  padding: 9px 10px;
  border: 1px solid var(--pd-border);
  border-radius: 10px;
  background: color-mix(in srgb, var(--pd-bg) 48%, transparent);
}
.flow-edge.unbound {
  border-style: dashed;
  opacity: 0.72;
}
.flow-source,
.flow-target {
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 3px;
}
.flow-pin {
  color: var(--pd-accent);
  font-weight: 750;
  word-break: break-word;
}
.flow-action {
  color: var(--pd-muted);
  font-size: 10px;
  line-height: 1.45;
}
.flow-arrow {
  color: var(--pd-accent);
  font-size: 17px;
  font-weight: 700;
}
.flow-target-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 6px;
  flex-wrap: wrap;
}
.flow-target-head strong,
.flow-target-empty strong {
  font-size: 12px;
}
.flow-target-empty {
  color: var(--pd-muted);
}
@media (max-width: 760px) {
  .flow-chart {
    padding: 12px;
  }
  .flow-controller-grid {
    grid-template-columns: 1fr;
  }
  .flow-controller::before {
    display: none;
  }
  .flow-edge {
    grid-template-columns: 1fr;
  }
  .flow-arrow {
    transform: rotate(90deg);
    width: fit-content;
  }
  .flow-meta {
    grid-template-columns: 1fr;
  }
  .flow-interface-list {
    justify-content: flex-start;
  }
}
</style>
