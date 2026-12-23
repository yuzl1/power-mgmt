<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from 'vue'
import { useRouter } from 'vue-router'
import { NButton, NSkeleton, useMessage } from 'naive-ui'
import { api } from '@/api/client'
import type { Device, DeviceAction, NodeView, OperationLog, SystemInfo } from '@/api/types'
import ExecuteActionModal from '@/components/ExecuteActionModal.vue'
import StatusTag from '@/components/StatusTag.vue'
import { useAuthStore } from '@/stores/auth'
import { useRealtimeStore } from '@/stores/realtime'
import {
  ACTION_LABELS,
  ACTION_OPTIONS,
  DRIVER_LABELS,
  FORM_FACTOR_LABELS,
  STATUS_LABELS,
} from '@/utils/catalog'
import { formatDuration, formatTime } from '@/utils/format'

const router = useRouter()
const message = useMessage()
const auth = useAuthStore()
const realtime = useRealtimeStore()

const loading = ref(true)
const refreshing = ref(false)
const systemInfo = ref<SystemInfo | null>(null)
const devices = ref<Device[]>([])
const nodes = ref<NodeView[]>([])
const recentLogs = ref<OperationLog[]>([])
const actionsByDevice = ref<Record<string, DeviceAction[]>>({})

const executeDialog = reactive({
  show: false,
  device: null as Device | null,
  actionName: '',
})

const sortedDevices = computed(() =>
  [...devices.value].sort(
    (left, right) => left.sort_order - right.sort_order || left.name.localeCompare(right.name),
  ),
)
const enabledDevices = computed(() => sortedDevices.value.filter((device) => device.enabled))
const onlineDevices = computed(
  () =>
    enabledDevices.value.filter((device) =>
      ['online', 'reachable'].includes(deviceStatus(device)),
    ).length,
)
const alertDevices = computed(
  () =>
    enabledDevices.value.filter((device) =>
      ['error', 'transitioning'].includes(deviceStatus(device)),
    ).length,
)
const onlineNodes = computed(() => nodes.value.filter((node) => nodeOnline(node)).length)
const offlineNodes = computed(() =>
  nodes.value.filter((node) => node.enabled && !nodeOnline(node)),
)

const summary = computed(() => [
  {
    label: '设备在线',
    value: `${onlineDevices.value} / ${enabledDevices.value.length}`,
    tone: onlineDevices.value === enabledDevices.value.length ? 'ok' : 'warn',
  },
  { label: '需关注', value: String(alertDevices.value), tone: alertDevices.value ? 'warn' : 'ok' },
  {
    label: '节点在线',
    value: `${onlineNodes.value} / ${nodes.value.length}`,
    tone: onlineNodes.value === nodes.value.length ? 'ok' : 'warn',
  },
  {
    label: '服务运行',
    value: systemInfo.value ? formatDuration(systemInfo.value.uptime_seconds) : '—',
    tone: 'plain',
  },
])

const actionOrder = ACTION_OPTIONS.map((action) => action.value)

function deviceStatus(device: Device) {
  return realtime.deviceStatuses[device.id]?.status ?? device.status
}

function statusLabel(device: Device) {
  const status = deviceStatus(device)
  return STATUS_LABELS[status] ?? status
}

function nodeOnline(node: NodeView) {
  return realtime.nodeStatuses[node.id]?.online ?? node.online
}

function nodeFirmware(node: NodeView) {
  return realtime.nodeStatuses[node.id]?.firmware_version ?? node.firmware_version
}

function nodeIp(node: NodeView) {
  return realtime.nodeStatuses[node.id]?.ip_address ?? node.ip_address
}

function deviceSummary(device: Device) {
  const parts = [FORM_FACTOR_LABELS[device.form_factor] ?? device.form_factor]
  const driver = DRIVER_LABELS[device.power_driver_type] ?? device.power_driver_type
  if (device.power_driver_type === 'esp32c3_node') {
    const node = nodes.value.find((item) => item.id === device.power_node_id)
    parts.push(`${node?.name ?? '未知节点'} · CH${device.power_channel ?? '?'}`)
  } else {
    parts.push(driver)
  }
  return parts.join(' · ')
}

function deviceActions(device: Device) {
  const configured = (actionsByDevice.value[device.id] ?? []).filter((item) => item.enabled)
  return configured.sort(
    (left, right) => actionOrder.indexOf(left.action) - actionOrder.indexOf(right.action),
  )
}

function actionTone(actionName: string) {
  if (actionName === 'force_power_off') return 'danger'
  if (actionName === 'power_off' || actionName === 'restart' || actionName === 'hard_reset')
    return 'warn'
  return 'primary'
}

function deviceName(id: string | null) {
  if (!id) return '—'
  return devices.value.find((device) => device.id === id)?.name ?? id
}

function logTitle(log: OperationLog) {
  const action = ACTION_LABELS[log.action] ?? log.action
  return `${action} · ${deviceName(log.device_id)}`
}

async function load(silent = false) {
  if (silent) refreshing.value = true
  else loading.value = true
  try {
    const [info, deviceResult, nodeResult, logResult] = await Promise.all([
      api.get<SystemInfo>('/system/info'),
      api.get<{ items: Device[]; total: number }>('/devices'),
      api.get<{ items: NodeView[]; total: number }>('/nodes'),
      api.get<{ items: OperationLog[] }>('/logs?limit=6&offset=0'),
    ])
    systemInfo.value = info
    devices.value = deviceResult.items
    nodes.value = nodeResult.items
    recentLogs.value = logResult.items

    const actionEntries = await Promise.all(
      deviceResult.items.map(async (device) => {
        try {
          const result = await api.get<{ items: DeviceAction[] }>(`/devices/${device.id}/actions`)
          return [device.id, result.items] as const
        } catch {
          return [device.id, []] as const
        }
      }),
    )
    actionsByDevice.value = Object.fromEntries(actionEntries)
  } catch (error) {
    message.error(error instanceof Error ? error.message : '加载控制台失败')
  } finally {
    loading.value = false
    refreshing.value = false
  }
}

function openAction(device: Device, actionName: string) {
  executeDialog.device = device
  executeDialog.actionName = actionName
  executeDialog.show = true
}

function openCreate() {
  void router.push({ path: '/devices', query: { create: '1' } })
}

watch(
  () => realtime.resyncVersion,
  () => {
    void load(true)
  },
)

watch(
  () => realtime.logVersion,
  () => {
    void load(true)
  },
)

onMounted(() => {
  void load()
})
</script>

<template>
  <div class="page">
    <header class="page-header dashboard-header">
      <div>
        <h1 class="page-title">控制台</h1>
        <p class="page-subtitle">点一下就能控制设备；状态来自探测器与节点心跳</p>
      </div>
      <div class="row">
        <n-button secondary :loading="refreshing" @click="load(true)">刷新</n-button>
        <n-button v-if="auth.isAdmin" type="primary" @click="openCreate">＋ 新增设备</n-button>
      </div>
    </header>

    <div v-if="loading" class="stack">
      <div class="pd-card pd-card-pad"><n-skeleton text :repeat="2" /></div>
      <div class="ctl-grid">
        <div v-for="index in 4" :key="index" class="pd-card pd-card-pad">
          <n-skeleton text :repeat="3" />
        </div>
      </div>
    </div>

    <template v-else>
      <section class="summary-bar pd-card">
        <div v-for="item in summary" :key="item.label" class="summary-item">
          <span>{{ item.label }}</span>
          <strong :class="item.tone">{{ item.value }}</strong>
        </div>
        <div class="summary-item summary-hint">
          <span>实时通道</span>
          <strong :class="realtime.connected ? 'ok' : 'warn'">
            {{ realtime.connected ? '已连接' : '未连接' }}
          </strong>
        </div>
      </section>

      <div class="dashboard-grid">
        <section class="stack">
          <div class="section-head">
            <div>
              <h2 class="section-title">设备控制</h2>
              <p class="section-subtitle">{{ enabledDevices.length }} 台已启用 · 按排序值展示</p>
            </div>
            <n-button quaternary size="small" @click="router.push('/devices')">
              管理设备 →
            </n-button>
          </div>

          <div v-if="devices.length === 0" class="pd-card empty-onboarding">
            <div class="onboarding-mark">＋</div>
            <h3>还没有受管设备</h3>
            <p>添加一台电脑，选择执行方式（鲁班猫本地 GPIO 或 ESP32-C3 节点），再配置开机、关机等动作。</p>
            <n-button v-if="auth.isAdmin" type="primary" @click="openCreate">添加第一台设备</n-button>
          </div>

          <div v-else class="ctl-grid">
            <article
              v-for="device in sortedDevices"
              :key="device.id"
              class="ctl-card"
              :class="[`is-${deviceStatus(device)}`, { disabled: !device.enabled }]"
            >
              <div class="ctl-head">
                <span class="status-led" :class="deviceStatus(device)" />
                <div class="ctl-title">
                  <strong>{{ device.name }}</strong>
                  <small>{{ deviceSummary(device) }}</small>
                </div>
                <status-tag :status="deviceStatus(device)" />
              </div>

              <div v-if="deviceActions(device).length" class="ctl-actions">
                <button
                  v-for="item in deviceActions(device)"
                  :key="item.action"
                  type="button"
                  class="ctl-btn"
                  :class="actionTone(item.action)"
                  :disabled="!device.enabled"
                  @click="openAction(device, item.action)"
                >
                  {{ ACTION_LABELS[item.action] ?? item.action }}
                </button>
              </div>
              <div v-else class="ctl-missing">
                <span>尚未配置电源动作</span>
                <button type="button" @click="router.push(`/devices/${device.id}`)">
                  {{ auth.isAdmin ? '去配置 →' : '查看 →' }}
                </button>
              </div>

              <div class="ctl-foot">
                <span class="muted small-text">
                  {{ device.enabled ? statusLabel(device) : '已禁用' }} · 检测
                  {{ formatTime(device.last_status_at) }}
                </span>
                <button
                  type="button"
                  class="ctl-config"
                  @click="router.push(`/devices/${device.id}`)"
                >
                  配置
                </button>
              </div>
            </article>
          </div>
        </section>

        <aside class="stack">
          <section class="pd-card pd-card-pad stack side-card">
            <div class="row-between">
              <h2 class="section-title">节点</h2>
              <button class="link-btn" type="button" @click="router.push('/nodes')">
                管理 →
              </button>
            </div>
            <div v-if="offlineNodes.length" class="side-warning">
              {{ offlineNodes.length }} 个节点离线，绑定这些节点的设备暂时无法控制。
            </div>
            <div v-if="nodes.length === 0" class="side-empty">
              尚未注册 ESP32-C3 节点。仅用本地 GPIO 时无需节点。
            </div>
            <div v-for="node in nodes" :key="node.id" class="side-row">
              <span class="status-led small" :class="nodeOnline(node) ? 'online' : 'offline'" />
              <div class="side-main">
                <strong>{{ node.name }}</strong>
                <small class="muted">{{ nodeIp(node) || 'IP 未知' }} · {{ nodeFirmware(node) || '固件未知' }}</small>
              </div>
              <span class="side-state" :class="nodeOnline(node) ? 'ok' : 'warn'">
                {{ nodeOnline(node) ? '在线' : '离线' }}
              </span>
            </div>
          </section>

          <section class="pd-card pd-card-pad stack side-card">
            <div class="row-between">
              <h2 class="section-title">最近操作</h2>
              <button class="link-btn" type="button" @click="router.push('/logs')">
                全部 →
              </button>
            </div>
            <div v-if="recentLogs.length === 0" class="side-empty">还没有操作记录</div>
            <div v-for="log in recentLogs" :key="log.id" class="side-row">
              <span class="status-led small" :class="log.status === 'success' ? 'online' : log.status === 'failed' ? 'error' : 'unknown'" />
              <div class="side-main">
                <strong>{{ logTitle(log) }}</strong>
                <small class="muted">{{ formatTime(log.start_time) }} · {{ log.trigger_source }}</small>
              </div>
              <status-tag :status="log.status" />
            </div>
          </section>
        </aside>
      </div>
    </template>

    <execute-action-modal
      v-if="executeDialog.device"
      v-model:show="executeDialog.show"
      :device="executeDialog.device"
      :action-name="executeDialog.actionName"
      @executed="load(true)"
    />
  </div>
</template>

<style scoped>
.dashboard-header {
  margin-bottom: 18px;
}
.summary-bar {
  display: flex;
  flex-wrap: wrap;
  gap: 8px 28px;
  padding: 14px 20px;
  margin-bottom: 20px;
}
.summary-item {
  display: flex;
  align-items: baseline;
  gap: 8px;
  min-width: 120px;
}
.summary-item span {
  color: var(--pd-muted);
  font-size: 12px;
}
.summary-item strong {
  font-size: 16px;
  font-weight: 750;
  letter-spacing: -0.01em;
}
.summary-item strong.ok {
  color: #059669;
}
.summary-item strong.warn {
  color: #d97706;
}
.summary-hint {
  margin-left: auto;
}
.dashboard-grid {
  display: grid;
  grid-template-columns: minmax(0, 1fr) 330px;
  gap: 20px;
  align-items: start;
}
.section-head {
  display: flex;
  align-items: flex-end;
  justify-content: space-between;
  gap: 12px;
  margin-bottom: 2px;
}
.section-head .section-title,
.section-head .section-subtitle {
  margin: 0;
}
.ctl-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(300px, 1fr));
  gap: 14px;
}
.ctl-card {
  position: relative;
  display: flex;
  flex-direction: column;
  gap: 14px;
  padding: 18px;
  border: 1px solid var(--pd-border);
  border-radius: 15px;
  background: var(--pd-panel);
  box-shadow: var(--pd-shadow);
  transition: border-color 0.16s ease, box-shadow 0.16s ease;
}
.ctl-card:hover {
  border-color: color-mix(in srgb, var(--pd-accent) 30%, var(--pd-border));
}
.ctl-card.disabled {
  opacity: 0.62;
}
.ctl-card::before {
  content: '';
  position: absolute;
  inset: 0 0 auto;
  height: 3px;
  border-radius: 15px 15px 0 0;
  background: #cbd5e1;
}
.ctl-card.is-online::before,
.ctl-card.is-reachable::before {
  background: linear-gradient(90deg, #10b981, #34d399);
}
.ctl-card.is-error::before {
  background: #ef4444;
}
.ctl-card.is-transitioning::before {
  background: #f59e0b;
}
.ctl-head {
  display: flex;
  align-items: center;
  gap: 10px;
}
.status-led {
  width: 9px;
  height: 9px;
  border-radius: 50%;
  flex: 0 0 9px;
  background: #94a3b8;
}
.status-led.small {
  width: 7px;
  height: 7px;
  flex-basis: 7px;
}
.status-led.online,
.status-led.reachable {
  background: #10b981;
  box-shadow: 0 0 0 4px rgba(16, 185, 129, 0.14);
}
.status-led.offline {
  background: #94a3b8;
}
.status-led.error {
  background: #ef4444;
  box-shadow: 0 0 0 4px rgba(239, 68, 68, 0.14);
}
.status-led.transitioning,
.status-led.sleeping {
  background: #f59e0b;
}
.ctl-title {
  min-width: 0;
  flex: 1;
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.ctl-title strong {
  font-size: 16px;
  font-weight: 760;
  letter-spacing: -0.01em;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.ctl-title small {
  color: var(--pd-muted);
  font-size: 11px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.ctl-actions {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}
.ctl-btn {
  min-height: 34px;
  padding: 7px 15px;
  border-radius: 10px;
  border: 1px solid var(--pd-border);
  background: color-mix(in srgb, var(--pd-panel-solid) 80%, transparent);
  color: var(--pd-text);
  font-size: 13px;
  font-weight: 680;
  cursor: pointer;
  transition: transform 0.12s ease, background 0.12s ease, border-color 0.12s ease;
}
.ctl-btn:hover:not(:disabled) {
  transform: translateY(-1px);
  background: var(--pd-accent-soft);
  border-color: var(--pd-accent);
  color: var(--pd-accent);
}
.ctl-btn.primary {
  background: var(--pd-accent-soft);
  border-color: color-mix(in srgb, var(--pd-accent) 40%, transparent);
  color: var(--pd-accent);
}
.ctl-btn.warn {
  color: #b45309;
  border-color: rgba(217, 119, 6, 0.32);
}
.ctl-btn.danger {
  color: var(--pd-danger);
  border-color: rgba(220, 38, 38, 0.3);
}
.ctl-btn:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}
.ctl-missing {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding: 10px 12px;
  border: 1px dashed var(--pd-border);
  border-radius: 10px;
  color: var(--pd-muted);
  font-size: 12px;
}
.ctl-missing button {
  border: 0;
  background: transparent;
  color: var(--pd-accent);
  cursor: pointer;
  font-weight: 650;
  font-size: 12px;
}
.ctl-foot {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  padding-top: 12px;
  border-top: 1px solid var(--pd-border);
  margin-top: auto;
}
.ctl-config {
  border: 0;
  background: transparent;
  color: var(--pd-muted);
  font-size: 12px;
  font-weight: 650;
  cursor: pointer;
}
.ctl-config:hover {
  color: var(--pd-accent);
}
.empty-onboarding {
  padding: 42px 24px;
  text-align: center;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 10px;
}
.empty-onboarding h3 {
  margin: 0;
  font-size: 17px;
}
.empty-onboarding p {
  margin: 0 0 8px;
  max-width: 420px;
  color: var(--pd-muted);
  font-size: 13px;
  line-height: 1.65;
}
.onboarding-mark {
  width: 46px;
  height: 46px;
  border-radius: 14px;
  display: grid;
  place-items: center;
  font-size: 22px;
  color: var(--pd-accent);
  background: var(--pd-accent-soft);
}
.side-card {
  gap: 12px;
}
.side-warning {
  padding: 10px 12px;
  border-radius: 10px;
  border: 1px solid rgba(245, 158, 11, 0.32);
  background: rgba(245, 158, 11, 0.08);
  color: #b45309;
  font-size: 12px;
  line-height: 1.55;
}
.side-empty {
  color: var(--pd-muted);
  font-size: 12px;
  line-height: 1.6;
}
.side-row {
  display: flex;
  align-items: center;
  gap: 10px;
  min-width: 0;
}
.side-row + .side-row {
  padding-top: 10px;
  border-top: 1px solid var(--pd-border);
}
.side-main {
  min-width: 0;
  flex: 1;
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.side-main strong {
  font-size: 13px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.side-main small {
  font-size: 11px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.side-state {
  font-size: 11px;
  font-weight: 650;
}
.side-state.ok {
  color: #059669;
}
.side-state.warn {
  color: #d97706;
}
.link-btn {
  border: 0;
  background: transparent;
  color: var(--pd-accent);
  font-size: 12px;
  font-weight: 650;
  cursor: pointer;
}
@media (max-width: 1180px) {
  .dashboard-grid {
    grid-template-columns: 1fr;
  }
}
@media (max-width: 700px) {
  .summary-item {
    min-width: 96px;
  }
  .summary-hint {
    margin-left: 0;
  }
  .ctl-grid {
    grid-template-columns: 1fr;
  }
  .ctl-btn {
    min-height: 38px;
    padding: 8px 14px;
    flex: 1 1 auto;
  }
}
</style>
