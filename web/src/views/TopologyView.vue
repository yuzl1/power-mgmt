<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { NAlert, NButton, NSkeleton, NTag, useMessage } from 'naive-ui'
import { api } from '@/api/client'
import type {
  NetworkInterface,
  TopologyAssignment,
  TopologyDevice,
  TopologyPin,
  TopologyResponse,
  TopologyServerPort,
} from '@/api/types'
import TopologyFlow from '@/components/TopologyFlow.vue'
import { useRealtimeStore } from '@/stores/realtime'
import { formatTime, prettyJson } from '@/utils/format'

const message = useMessage()
const realtime = useRealtimeStore()

const loading = ref(true)
const refreshing = ref(false)
const topology = ref<TopologyResponse | null>(null)
let refreshTimer: number | null = null

const upInterfaces = computed(
  () => topology.value?.server.interfaces.filter((iface) => iface.up) ?? [],
)
const onlineNodes = computed(
  () => topology.value?.nodes.filter((node) => node.online).length ?? 0,
)
const assignedPaths = computed(
  () => topology.value?.devices.reduce((total, device) => total + device.control_paths.length, 0) ?? 0,
)
const serverPortGroups = computed(() => {
  const ports = topology.value?.server.ports ?? []
  const occupied = ports.filter((port) => port.occupied && !port.inferred)
  const unoccupied = ports.filter((port) => !port.occupied)
  const inferred = ports.filter((port) => port.inferred)
  return { occupied, unoccupied, inferred }
})
const rvLeftPins = computed(
  () => topology.value?.server.pins.filter((pin) => (pin.pin ?? 0) % 2 === 1) ?? [],
)
const rvRightPins = computed(
  () => topology.value?.server.pins.filter((pin) => (pin.pin ?? 0) % 2 === 0) ?? [],
)

function portLabel(port: { transport: string; port: number }) {
  return `${port.transport.toUpperCase()} / ${port.port}`
}

function portStateLabel(port: TopologyServerPort) {
  if (port.inferred) return '推断 · 未监听'
  if (!port.occupied) return '未占用'
  return port.state === 'bound' ? '已绑定 UDP' : '正在监听'
}

function portStateType(port: TopologyServerPort): 'success' | 'warning' | 'default' | 'info' {
  if (port.inferred) return 'warning'
  if (!port.occupied) return 'default'
  return port.managed ? 'success' : 'info'
}

function interfaceTypeLabel(type: string) {
  if (type === 'wifi') return 'Wi-Fi'
  if (type === 'ethernet') return '以太网'
  if (type === 'loopback') return '回环'
  return type
}

function pinStatusLabel(pin: TopologyPin) {
  switch (pin.status) {
    case 'assigned':
      return '已绑定设备'
    case 'channel_only':
      return '仅占用通道'
    case 'reserved':
      return '保留'
    case 'fixed':
      return '电源 / 地'
    case 'available':
      return '可复用功能'
    case 'caution':
      return '谨慎使用'
    case 'free':
      return '空闲'
    default:
      return pin.status
  }
}

function pinStatusType(pin: TopologyPin): 'success' | 'warning' | 'error' | 'info' | 'default' {
  if (pin.kind === 'reserved') return 'error'
  if (pin.status === 'assigned') return 'success'
  if (pin.status === 'channel_only' || pin.status === 'caution') return 'warning'
  if (pin.status === 'fixed' || pin.status === 'available') return 'info'
  return 'default'
}

function pinDisplay(pin: TopologyPin) {
  if (pin.gpiochip && pin.line !== null && pin.line !== undefined) {
    const chip = pin.chip_label ? `${pin.gpiochip} (${pin.chip_label})` : pin.gpiochip
    return `${chip} line ${pin.line} · ${pin.line_verified ? '已校验' : '待校验'}`
  }
  if (pin.gpio !== null && pin.gpio !== undefined) return `GPIO${pin.gpio}`
  if (pin.line !== null && pin.line !== undefined) return `line ${pin.line}`
  return '—'
}

function assignmentSummary(assignments: TopologyAssignment[]) {
  if (!assignments.length) return []
  const labels = assignments.map((item) => {
    if (item.action === 'device_binding') {
      return `${item.device_name}（${item.slot === 'reset' ? '复位' : '电源'}绑定）`
    }
    const channel = item.channel !== undefined ? ` · CH${item.channel}` : ''
    const action = item.action === 'unassigned' ? '未绑定设备' : `${item.device_name} · ${item.action}${channel}`
    return action
  })
  return labels.filter((item, index) => labels.indexOf(item) === index)
}

function deviceStatusType(status: string): 'success' | 'warning' | 'error' | 'info' | 'default' {
  if (status === 'online' || status === 'reachable') return 'success'
  if (status === 'offline' || status === 'error') return 'error'
  if (status === 'sleeping' || status === 'transitioning') return 'warning'
  return 'default'
}

function sourceLabel(source: string | null | undefined) {
  switch (source) {
    case 'static_config':
      return '静态绑定'
    case 'node_heartbeat':
      return '节点心跳'
    case 'dhcp_lease':
      return 'DHCP 租约'
    case 'arp':
      return 'ARP 缓存'
    case 'ip_neigh':
      return '邻居表'
    case 'manual_association':
      return '手工关联'
    default:
      return source || '未知'
  }
}

function pathDeviceLabel(device: TopologyDevice, pathIndex: number) {
  return `${device.name} · ${device.control_paths[pathIndex]?.summary ?? ''}`
}

async function load(silent = false) {
  if (!silent) loading.value = true
  else refreshing.value = true
  try {
    topology.value = await api.get<TopologyResponse>('/topology')
  } catch (error) {
    message.error(error instanceof Error ? error.message : '加载网络与引脚拓扑失败')
  } finally {
    loading.value = false
    refreshing.value = false
  }
}

function openInterface(iface: NetworkInterface) {
  void navigator.clipboard?.writeText(iface.mac).then(
    () => message.success(`已复制 ${iface.name} 的 MAC`),
    () => message.warning('复制失败'),
  )
}

watch(
  () => realtime.resyncVersion,
  () => {
    void load(true)
  },
)

onMounted(() => {
  void load()
  refreshTimer = window.setInterval(() => void load(true), 15_000)
})

onUnmounted(() => {
  if (refreshTimer !== null) window.clearInterval(refreshTimer)
})
</script>

<template>
  <div class="page">
    <header class="page-header">
      <div>
        <router-link class="back-to-nodes" to="/nodes">← 返回节点</router-link>
        <h1 class="page-title">网络与引脚拓扑</h1>
        <p class="page-subtitle">
          查看服务端真实监听端口、ESP32-C3 节点、GPIO/继电器通道、对应电脑以及 Wi-Fi / 以太网状态
        </p>
      </div>
      <div class="row">
        <span v-if="topology" class="muted small-text">
          取样时间 {{ formatTime(topology.generated_at) }}
        </span>
        <n-button secondary :loading="refreshing" @click="load(true)">刷新拓扑</n-button>
      </div>
    </header>

    <div v-if="loading" class="pd-card pd-card-pad stack">
      <n-skeleton text :repeat="8" />
    </div>

    <template v-else-if="topology">
      <div class="stat-grid">
        <div class="pd-card stat-card">
          <div class="stat-label">中心服务</div>
          <div class="stat-value" style="font-size: 20px">{{ topology.server.hostname }}</div>
          <div class="stat-meta">{{ topology.server.board }} · 端口 {{ topology.server.powerd_port }}</div>
        </div>
        <div class="pd-card stat-card">
          <div class="stat-label">活跃网络接口</div>
          <div class="stat-value">{{ upInterfaces.length }}</div>
          <div class="stat-meta">
            {{ topology.server.interfaces.filter((item) => item.type === 'wifi').length }} Wi-Fi ·
            {{ topology.server.interfaces.filter((item) => item.type === 'ethernet').length }} 以太网
          </div>
        </div>
        <div class="pd-card stat-card">
          <div class="stat-label">ESP32-C3 节点</div>
          <div class="stat-value">{{ onlineNodes }} / {{ topology.nodes.length }}</div>
          <div class="stat-meta">在线 / 已注册</div>
        </div>
        <div class="pd-card stat-card">
          <div class="stat-label">受控设备 / 控制路径</div>
          <div class="stat-value">{{ topology.devices.length }} / {{ assignedPaths }}</div>
          <div class="stat-meta">设备 / 已配置动作步骤</div>
        </div>
      </div>

      <section class="pd-card pd-card-pad" style="margin-top: 16px">
        <TopologyFlow :topology="topology" />
      </section>

      <section class="pd-card pd-card-pad stack" style="margin-top: 16px">
        <div class="row-between">
          <div>
            <h2 class="section-title">中心服务监听端口</h2>
            <p class="section-subtitle">
              读取自 Linux <code>/proc/net/tcp*</code> 与 <code>/proc/net/udp*</code>，并关联 PID / 进程名；未监听的配置端口会单独标注为推断。
            </p>
          </div>
          <div class="row">
            <n-tag type="success" :bordered="false">占用中 {{ serverPortGroups.occupied.length }}</n-tag>
            <n-tag type="warning" :bordered="false">推断 {{ serverPortGroups.inferred.length }}</n-tag>
            <n-tag :bordered="false">未监听 {{ serverPortGroups.unoccupied.length }}</n-tag>
          </div>
        </div>
        <div class="port-card-grid">
          <article
            v-for="port in topology.server.ports"
            :key="`${port.transport}-${port.address}-${port.port}`"
            class="port-card"
            :class="{ managed: port.managed, inferred: port.inferred, free: !port.occupied }"
          >
            <div class="row-between">
              <n-tag size="small" :type="portStateType(port)" :bordered="false">
                {{ portStateLabel(port) }}
              </n-tag>
              <strong class="port-number mono">{{ port.port }}</strong>
            </div>
            <div class="port-service">
              <strong>{{ port.service }}</strong>
              <span class="muted small-text">{{ port.transport.toUpperCase() }}</span>
              <n-tag v-if="port.managed" size="tiny" type="success" :bordered="false">受管</n-tag>
            </div>
            <div class="port-meta">
              <div>
                <span>监听地址</span>
                <strong class="mono">{{ port.address }}</strong>
              </div>
              <div>
                <span>PID</span>
                <strong class="mono">{{ port.pid ?? '—' }}</strong>
              </div>
              <div>
                <span>进程</span>
                <strong>{{ port.process ?? '—' }}</strong>
              </div>
            </div>
          </article>
        </div>
      </section>

      <section class="pd-card pd-card-pad stack" style="margin-top: 16px">
        <div>
          <h2 class="section-title">鲁班猫网络接口</h2>
          <p class="section-subtitle">Wi-Fi 与有线接口的 MAC、链路状态及在线状态</p>
        </div>
        <div class="interface-grid">
          <button
            v-for="iface in topology.server.interfaces"
            :key="iface.name"
            type="button"
            class="interface-card"
            :class="{ active: iface.up }"
            @click="openInterface(iface)"
          >
            <div class="row-between">
              <strong>{{ iface.name }}</strong>
              <n-tag size="small" :type="iface.up ? 'success' : 'default'" :bordered="false">
                {{ iface.state }}
              </n-tag>
            </div>
            <div class="muted small-text">{{ interfaceTypeLabel(iface.type) }}</div>
            <div class="mono small-text">{{ iface.mac || '无 MAC' }}</div>
          </button>
        </div>
      </section>

      <section class="pd-card pd-card-pad stack" style="margin-top: 16px">
        <div class="row-between">
          <div>
            <h2 class="section-title">受控电脑与设备拓扑</h2>
            <p class="section-subtitle">
              每台电脑列出实际执行路径（引脚 / 节点通道 / 网络驱动）、IP 发现来源、置信度与探测结果
            </p>
          </div>
          <n-tag :bordered="false">{{ topology.devices.length }} 台设备</n-tag>
        </div>
        <n-alert v-if="topology.devices.length === 0" type="info">
          尚无设备。请在“设备管理”添加电脑并绑定本地 GPIO 或 ESP32-C3 节点通道。
        </n-alert>
        <div v-else class="device-grid">
          <article v-for="device in topology.devices" :key="device.id" class="device-card">
            <div class="row-between">
              <div>
                <div class="row">
                  <strong>{{ device.name }}</strong>
                  <n-tag size="small" :bordered="false">{{ device.form_factor }}</n-tag>
                  <n-tag
                    size="small"
                    :type="deviceStatusType(device.status)"
                    :bordered="false"
                  >
                    {{ device.status }}
                  </n-tag>
                  <n-tag v-if="!device.enabled" size="small" type="warning" :bordered="false">
                    已禁用
                  </n-tag>
                </div>
                <div class="muted small-text">{{ device.description || '暂无描述' }}</div>
              </div>
              <div class="ip-box" :class="{ stale: device.ip_stale }">
                <span>发现 IP</span>
                <strong class="mono">{{ device.discovered_ip || '未发现' }}</strong>
                <small v-if="device.discovered_ip">
                  {{ sourceLabel(device.ip_source) }} · 置信度 {{ device.ip_confidence }}
                  <span v-if="device.ip_stale">· 已过期 (stale)</span>
                </small>
                <small v-else>等待 DHCP / ARP / 心跳上报</small>
              </div>
            </div>

            <div v-if="device.macs.length" class="mac-row">
              <span class="muted small-text">WOL MAC</span>
              <code v-for="mac in device.macs" :key="mac" class="mono">{{ mac }}</code>
            </div>

            <div class="stack gap-sm">
              <div class="sub-label">控制路径</div>
              <div v-if="device.control_paths.length === 0" class="muted small-text">
                尚未配置电源动作步骤。
              </div>
              <div
                v-for="(path, index) in device.control_paths"
                :key="`${path.action}-${path.step}-${index}`"
                class="path-card"
              >
                <div class="row-between">
                  <strong class="small-text">{{ path.action }} · 步骤 {{ path.step }}</strong>
                  <n-tag size="tiny" :bordered="false">{{ path.driver_type }}</n-tag>
                </div>
                <div class="path-summary">{{ path.summary }}</div>
                <div v-if="path.physical_pin" class="muted small-text">
                  对应 RV06 物理引脚 {{ path.physical_pin }}（需以实机 gpioinfo 校验）
                </div>
                <div v-if="path.discovered_ip" class="muted small-text mono">
                  当前 IP {{ path.discovered_ip }}
                </div>
              </div>
            </div>

            <div v-if="device.probes.length" class="stack gap-sm">
              <div class="sub-label">状态探测器</div>
              <div class="probe-row">
                <div v-for="probe in device.probes" :key="probe.id" class="probe-chip">
                  <span>{{ probe.name || probe.kind }}</span>
                  <code class="mono">{{ probe.target }}</code>
                  <n-tag
                    size="tiny"
                    :type="deviceStatusType(probe.state)"
                    :bordered="false"
                  >
                    {{ probe.enabled ? probe.state : 'disabled' }}
                  </n-tag>
                </div>
              </div>
            </div>
          </article>
        </div>
      </section>

      <section class="pd-card pd-card-pad stack" style="margin-top: 16px">
        <div>
          <h2 class="section-title">鲁班猫 RV06 30-pin 引脚图</h2>
          <p class="section-subtitle">{{ topology.server.pin_template_note }}</p>
        </div>
        <n-alert v-if="topology.server.logic_note" type="warning" :show-icon="false" title="3.3V / 5V 电源轨与干接点">
          {{ topology.server.logic_note }}
        </n-alert>
        <n-alert type="info" title="引脚映射与实机校验">
          模板依据鲁班猫 RV06 引脚图与 SDK 设备树（<code>GPIO5</code> 为 PCA9535 I2C 扩展器）。
          <code>line_verified=true</code> 表示本机 <code>/sys/class/gpio</code> 实测存在对应 gpiochip 与 line。
          执行本地 GPIO 动作前仍应在 <code>gpioinfo</code> 中确认该 line 未被其他驱动占用。
        </n-alert>
        <div class="rv-pin-board">
          <div class="rv-pin-column">
            <div v-for="pin in rvLeftPins" :key="pin.pin ?? pin.label" class="rv-pin" :class="pin.status">
              <span class="pin-number">{{ pin.pin }}</span>
              <div class="pin-body">
                <div class="row-between">
                  <strong>{{ pin.label }}</strong>
                  <n-tag size="tiny" :type="pinStatusType(pin)" :bordered="false">
                    {{ pinStatusLabel(pin) }}
                  </n-tag>
                </div>
                <div class="muted small-text">
                  {{ pin.function }}
                  <span v-if="pin.line !== null && pin.line !== undefined">
                    · {{ pin.gpiochip ?? 'gpiochip' }} line {{ pin.line }}
                    <template v-if="pin.chip_label">({{ pin.chip_label }})</template>
                  </span>
                </div>
                <div
                  v-for="assignment in assignmentSummary(pin.assignments)"
                  :key="assignment"
                  class="pin-binding"
                >
                  → {{ assignment }}
                </div>
              </div>
            </div>
          </div>
          <div class="rv-pin-column">
            <div v-for="pin in rvRightPins" :key="pin.pin ?? pin.label" class="rv-pin right" :class="pin.status">
              <div class="pin-body">
                <div class="row-between">
                  <n-tag size="tiny" :type="pinStatusType(pin)" :bordered="false">
                    {{ pinStatusLabel(pin) }}
                  </n-tag>
                  <strong>{{ pin.label }}</strong>
                </div>
                <div class="muted small-text" style="text-align: right">
                  {{ pin.function }}
                  <span v-if="pin.line !== null && pin.line !== undefined">
                    · {{ pin.gpiochip ?? 'gpiochip' }} line {{ pin.line }}
                    <template v-if="pin.chip_label">({{ pin.chip_label }})</template>
                  </span>
                </div>
                <div
                  v-for="assignment in assignmentSummary(pin.assignments)"
                  :key="assignment"
                  class="pin-binding"
                  style="text-align: right"
                >
                  {{ assignment }} ←
                </div>
              </div>
              <span class="pin-number">{{ pin.pin }}</span>
            </div>
          </div>
        </div>
        <div v-if="topology.server.unmapped_local_gpios.length" class="stack gap-sm">
          <div class="sub-label">未识别模板的本地 GPIO</div>
          <div class="unmapped-grid">
            <article
              v-for="(item, index) in topology.server.unmapped_local_gpios"
              :key="index"
              class="unmapped-card"
            >
              <strong class="mono">{{ item.gpiochip ?? '?' }} line {{ item.line ?? '?' }}</strong>
              <span>{{ item.device_name ?? '未关联设备' }}</span>
              <span class="muted small-text">{{ item.action ?? '—' }}</span>
            </article>
          </div>
        </div>
      </section>

      <section class="pd-card pd-card-pad stack" style="margin-top: 16px">
        <div>
          <h2 class="section-title">ESP32-C3 节点与逻辑 GPIO</h2>
          <p class="section-subtitle">
            只展示逻辑 GPIO 与继电器通道绑定，不虚构 Super Mini 物理排针顺序；GPIO 全部 3.3V 逻辑，禁止输入 5V。
          </p>
        </div>
        <n-alert v-if="topology.nodes.length === 0" type="info">
          尚无 ESP32-C3 节点。可在“ESP32-C3 节点”页面创建自动注册令牌并刷入固件。
        </n-alert>
        <article v-for="node in topology.nodes" :key="node.id" class="node-topology-card">
          <div class="row-between">
            <div>
              <div class="row">
                <span class="node-dot" :class="{ online: node.online }" />
                <strong>{{ node.name }}</strong>
                <n-tag size="small" :type="node.online ? 'success' : 'default'" :bordered="false">
                  {{ node.online ? '在线' : '离线' }}
                </n-tag>
                <n-tag v-if="!node.enabled" size="small" type="warning" :bordered="false">
                  已禁用
                </n-tag>
              </div>
              <div class="muted small-text mono">{{ node.id }} · {{ node.base_url }}</div>
            </div>
            <div class="node-vitals">
              <div><span>IP</span><strong class="mono">{{ node.ip_address || '—' }}</strong></div>
              <div><span>MAC</span><strong class="mono">{{ node.mac_address || '—' }}</strong></div>
              <div><span>RSSI</span><strong>{{ node.rssi !== null ? `${node.rssi} dBm` : '—' }}</strong></div>
              <div><span>固件</span><strong>{{ node.firmware_version || '—' }}</strong></div>
              <div><span>心跳</span><strong>{{ formatTime(node.last_seen) }}</strong></div>
            </div>
          </div>

          <div class="row port-pills">
            <span class="muted small-text">节点端口</span>
            <n-tag
              v-for="port in node.ports"
              :key="`${port.transport}-${port.port}`"
              size="small"
              :type="port.occupied ? 'success' : 'default'"
              :bordered="false"
            >
              {{ portLabel(port) }} · {{ port.service || 'unknown' }} · {{ port.state || 'unknown' }}
            </n-tag>
          </div>

          <div class="esp-gpio-grid">
            <div
              v-for="pin in node.pins"
              :key="`${pin.gpio ?? pin.label}`"
              class="esp-pin"
              :class="[pin.kind, pin.status]"
            >
              <div class="row-between">
                <strong class="mono">{{ pin.label }}</strong>
                <n-tag size="tiny" :type="pinStatusType(pin)" :bordered="false">
                  {{ pinStatusLabel(pin) }}
                </n-tag>
              </div>
              <div class="muted small-text">{{ pin.function }}</div>
              <div v-if="pin.assignments.length" class="pin-assignments">
                <div
                  v-for="assignment in assignmentSummary(pin.assignments)"
                  :key="assignment"
                  class="pin-binding"
                >
                  → {{ assignment }}
                </div>
              </div>
              <div v-else-if="pin.gpio !== null && pin.gpio !== undefined" class="muted small-text">
                未绑定设备
              </div>
            </div>
          </div>
          <div class="muted small-text">{{ node.pin_note }}</div>
        </article>
      </section>

      <section class="pd-card pd-card-pad stack" style="margin-top: 16px">
        <div>
          <h2 class="section-title">电脑 IP 发现与邻居表</h2>
          <p class="section-subtitle">{{ topology.ip_resolution.hint }}</p>
        </div>
        <div class="strategy-row">
          <div
            v-for="strategy in topology.ip_resolution.strategy"
            :key="strategy.source"
            class="strategy-card"
          >
            <div class="row-between">
              <strong>{{ sourceLabel(strategy.source) }}</strong>
              <n-tag size="small" :bordered="false">优先级 {{ strategy.priority }}</n-tag>
            </div>
            <div class="muted small-text">{{ strategy.description }}</div>
          </div>
        </div>
        <div v-if="topology.peers.length === 0" class="muted small-text">
          暂无邻居记录。请检查 DHCP 租约路径、ARP 缓存或配置 <code>POWERD_STATIC_PEERS</code>。
        </div>
        <div v-else class="peer-grid">
          <article v-for="peer in topology.peers" :key="peer.mac" class="peer-card">
            <div class="row-between">
              <div>
                <div class="peer-ip mono">{{ peer.ip || '未解析 IP' }}</div>
                <div class="muted small-text mono">{{ peer.mac }}</div>
              </div>
              <n-tag size="small" :type="peer.stale ? 'warning' : 'success'" :bordered="false">
                {{ peer.stale ? 'stale' : '有效' }}
              </n-tag>
            </div>
            <div class="peer-meta">
              <div><span>主机名</span><strong>{{ peer.hostname || '—' }}</strong></div>
              <div><span>最佳来源</span><strong>{{ sourceLabel(peer.source) }}</strong></div>
              <div><span>置信度</span><strong>{{ peer.confidence }}</strong></div>
              <div><span>最后时间</span><strong>{{ formatTime(peer.last_seen) }}</strong></div>
            </div>
            <div v-if="peer.candidates.length" class="peer-candidates">
              <span>候选来源</span>
              <div v-for="(candidate, index) in peer.candidates" :key="index">
                {{ sourceLabel(candidate.source) }} · {{ candidate.ip || candidate.hostname || '—' }}
                <b>{{ candidate.confidence }}</b>
              </div>
            </div>
          </article>
        </div>
        <details>
          <summary class="muted small-text" style="cursor: pointer">查看原始拓扑 JSON</summary>
          <pre class="code-block" style="margin-top: 10px">{{ prettyJson(topology) }}</pre>
        </details>
      </section>
    </template>

    <div v-else class="empty-state">无法读取拓扑数据。</div>
  </div>
</template>

<style scoped>
.back-to-nodes {
  display: inline-block;
  margin-bottom: 6px;
  color: var(--pd-muted);
  font-size: 12px;
  font-weight: 650;
}
.back-to-nodes:hover {
  color: var(--pd-accent);
}

.port-card-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(245px, 1fr));
  gap: 12px;
}
.port-card,
.peer-card {
  padding: 13px 14px;
  border: 1px solid var(--pd-border);
  border-radius: 12px;
  background: color-mix(in srgb, var(--pd-panel-solid) 72%, transparent);
  display: flex;
  flex-direction: column;
  gap: 11px;
}
.port-card.managed {
  border-color: rgba(16, 185, 129, 0.35);
  box-shadow: inset 3px 0 0 #10b981;
}
.port-card.inferred {
  border-style: dashed;
}
.port-card.free {
  opacity: 0.78;
}
.port-number {
  color: var(--pd-accent);
  font-size: 20px;
  line-height: 1;
}
.port-service {
  min-height: 24px;
  display: flex;
  align-items: center;
  gap: 7px;
  flex-wrap: wrap;
}
.port-meta,
.peer-meta {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 7px;
}
.port-meta > div,
.peer-meta > div {
  min-width: 0;
  padding: 7px 9px;
  border-radius: 8px;
  background: color-mix(in srgb, var(--pd-bg) 55%, transparent);
}
.port-meta span,
.port-meta strong,
.peer-meta span,
.peer-meta strong {
  display: block;
  overflow: hidden;
  text-overflow: ellipsis;
}
.port-meta span,
.peer-meta span {
  margin-bottom: 2px;
  color: var(--pd-muted);
  font-size: 9px;
  font-weight: 700;
}
.port-meta strong,
.peer-meta strong {
  font-size: 11px;
}
.unmapped-grid,
.peer-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(255px, 1fr));
  gap: 11px;
}
.unmapped-card {
  padding: 11px 12px;
  border: 1px dashed var(--pd-border);
  border-radius: 10px;
  display: flex;
  flex-direction: column;
  gap: 3px;
  background: color-mix(in srgb, var(--pd-bg) 45%, transparent);
}
.peer-ip {
  color: var(--pd-accent);
  font-size: 17px;
  font-weight: 800;
}
.peer-candidates {
  padding-top: 9px;
  border-top: 1px solid var(--pd-border);
  display: flex;
  flex-direction: column;
  gap: 3px;
  color: var(--pd-muted);
  font-size: 11px;
}
.peer-candidates > span {
  color: var(--pd-text);
  font-weight: 700;
}
.peer-candidates b {
  margin-left: 4px;
  color: var(--pd-accent);
}
.interface-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(210px, 1fr));
  gap: 12px;
}
.interface-card {
  padding: 13px 14px;
  border: 1px solid var(--pd-border);
  border-radius: 11px;
  background: color-mix(in srgb, var(--pd-panel-solid) 70%, transparent);
  color: inherit;
  text-align: left;
  display: flex;
  flex-direction: column;
  gap: 5px;
  cursor: pointer;
}
.interface-card.active {
  border-color: rgba(16, 185, 129, 0.35);
  box-shadow: inset 3px 0 0 #10b981;
}
.device-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(340px, 1fr));
  gap: 14px;
}
.device-card {
  padding: 15px;
  border: 1px solid var(--pd-border);
  border-radius: 13px;
  background: color-mix(in srgb, var(--pd-panel-solid) 72%, transparent);
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.ip-box {
  min-width: 155px;
  padding: 9px 11px;
  border-radius: 9px;
  background: var(--pd-accent-soft);
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.ip-box.stale {
  background: rgba(245, 158, 11, 0.13);
}
.ip-box span,
.ip-box small {
  color: var(--pd-muted);
  font-size: 10px;
}
.mac-row {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.sub-label {
  color: var(--pd-muted);
  font-size: 10px;
  font-weight: 750;
  letter-spacing: 0.05em;
  text-transform: uppercase;
}
.path-card {
  padding: 10px 11px;
  border: 1px solid var(--pd-border);
  border-radius: 9px;
  background: color-mix(in srgb, var(--pd-bg) 55%, transparent);
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.path-summary {
  font-size: 12px;
  font-weight: 650;
  line-height: 1.5;
}
.probe-row {
  display: flex;
  flex-wrap: wrap;
  gap: 7px;
}
.probe-chip {
  padding: 6px 9px;
  border: 1px solid var(--pd-border);
  border-radius: 8px;
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 11px;
}
.rv-pin-board {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 8px 16px;
  padding: 16px;
  border-radius: 14px;
  border: 1px solid var(--pd-border);
  background:
    linear-gradient(135deg, rgba(15, 118, 110, 0.07), transparent 45%),
    color-mix(in srgb, var(--pd-bg) 65%, transparent);
}
.rv-pin-column {
  display: flex;
  flex-direction: column;
  gap: 7px;
}
.rv-pin {
  display: flex;
  align-items: stretch;
  gap: 8px;
}
.rv-pin.right {
  justify-content: flex-end;
}
.pin-number {
  width: 28px;
  flex: 0 0 28px;
  display: grid;
  place-items: center;
  border-radius: 7px;
  background: color-mix(in srgb, var(--pd-accent) 16%, transparent);
  color: var(--pd-accent);
  font-size: 11px;
  font-weight: 800;
}
.pin-body {
  flex: 1;
  min-width: 0;
  padding: 7px 9px;
  border: 1px solid var(--pd-border);
  border-radius: 8px;
  background: color-mix(in srgb, var(--pd-panel-solid) 80%, transparent);
  display: flex;
  flex-direction: column;
  gap: 3px;
}
.rv-pin.gpio.assigned .pin-body,
.rv-pin.gpio.channel_only .pin-body {
  border-color: rgba(16, 185, 129, 0.38);
}
.pin-binding {
  color: var(--pd-accent);
  font-size: 11px;
  font-weight: 700;
}
.node-topology-card {
  padding: 15px;
  border: 1px solid var(--pd-border);
  border-radius: 13px;
  display: flex;
  flex-direction: column;
  gap: 13px;
  background: color-mix(in srgb, var(--pd-panel-solid) 70%, transparent);
}
.node-dot {
  width: 9px;
  height: 9px;
  border-radius: 50%;
  background: #94a3b8;
}
.node-dot.online {
  background: #10b981;
  box-shadow: 0 0 0 3px rgba(16, 185, 129, 0.15);
}
.node-vitals {
  display: flex;
  flex-wrap: wrap;
  gap: 8px 16px;
}
.node-vitals div {
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.node-vitals span {
  color: var(--pd-muted);
  font-size: 10px;
  font-weight: 700;
}
.node-vitals strong {
  font-size: 12px;
}
.port-pills {
  gap: 8px;
  flex-wrap: wrap;
}
.esp-gpio-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(175px, 1fr));
  gap: 9px;
}
.esp-pin {
  padding: 9px 10px;
  border: 1px solid var(--pd-border);
  border-radius: 9px;
  display: flex;
  flex-direction: column;
  gap: 5px;
  background: color-mix(in srgb, var(--pd-bg) 50%, transparent);
}
.esp-pin.assigned {
  border-color: rgba(16, 185, 129, 0.42);
}
.esp-pin.reserved {
  border-color: rgba(220, 38, 38, 0.35);
  background: rgba(220, 38, 38, 0.05);
}
.esp-pin.power,
.esp-pin.ground {
  opacity: 0.72;
}
.pin-assignments {
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.strategy-row {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(230px, 1fr));
  gap: 10px;
}
.strategy-card {
  padding: 11px 12px;
  border: 1px solid var(--pd-border);
  border-radius: 10px;
  display: flex;
  flex-direction: column;
  gap: 5px;
}
@media (max-width: 900px) {
  .rv-pin-board {
    grid-template-columns: 1fr;
  }
  .device-grid {
    grid-template-columns: 1fr;
  }
}
</style>
