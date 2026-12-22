<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from 'vue'
import { useRouter } from 'vue-router'
import {
  NButton,
  NProgress,
  NSkeleton,
  NTag,
  useMessage,
} from 'naive-ui'
import { api } from '@/api/client'
import type {
  Device,
  DeviceAction,
  NodeView,
  SystemInfo,
} from '@/api/types'
import ExecuteActionModal from '@/components/ExecuteActionModal.vue'
import StatusTag from '@/components/StatusTag.vue'
import { useRealtimeStore } from '@/stores/realtime'
import { ACTION_LABELS, DRIVER_LABELS, ACTION_OPTIONS } from '@/utils/catalog'
import { formatBytes, formatDuration, formatTime } from '@/utils/format'

const router = useRouter()
const message = useMessage()
const realtime = useRealtimeStore()

const loading = ref(true)
const refreshing = ref(false)
const systemInfo = ref<SystemInfo | null>(null)
const devices = ref<Device[]>([])
const nodes = ref<NodeView[]>([])
const actionsByDevice = ref<Record<string, DeviceAction[]>>({})

const executeDialog = reactive({
  show: false,
  device: null as Device | null,
  actionName: '',
})

const enabledDevices = computed(() => devices.value.filter((device) => device.enabled))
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
const onlineNodes = computed(
  () =>
    nodes.value.filter((node) => {
      const live = realtime.nodeStatuses[node.id]
      return live ? live.online : node.online
    }).length,
)
const nodeOnlineRate = computed(() => {
  if (nodes.value.length === 0) return 0
  return Math.round((onlineNodes.value / nodes.value.length) * 100)
})

function deviceStatus(device: Device) {
  return realtime.deviceStatuses[device.id]?.status ?? device.status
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

function configuredActions(deviceId: string) {
  return actionsByDevice.value[deviceId] ?? []
}

async function load(silent = false) {
  if (silent) refreshing.value = true
  else loading.value = true
  try {
    const [info, deviceResult, nodeResult] = await Promise.all([
      api.get<SystemInfo>('/system/info'),
      api.get<{ items: Device[]; total: number }>('/devices'),
      api.get<{ items: NodeView[]; total: number }>('/nodes'),
    ])
    systemInfo.value = info
    devices.value = deviceResult.items
    nodes.value = nodeResult.items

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
    message.error(error instanceof Error ? error.message : '加载仪表盘失败')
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

function actionButtonType(actionName: string) {
  if (actionName === 'force_power_off') return 'error'
  if (actionName === 'power_off' || actionName === 'hard_reset') return 'warning'
  if (actionName === 'power_on') return 'primary'
  return 'default'
}

watch(
  () => realtime.resyncVersion,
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
    <header class="page-header">
      <div>
        <h1 class="page-title">运行总览</h1>
        <p class="page-subtitle">集中观察设备状态、节点心跳与最近控制事件</p>
      </div>
      <n-button secondary :loading="refreshing" @click="load(true)">刷新数据</n-button>
    </header>

    <div v-if="loading" class="stack">
      <div class="stat-grid">
        <div v-for="index in 4" :key="index" class="pd-card stat-card">
          <n-skeleton text :repeat="2" />
        </div>
      </div>
      <div class="pd-card pd-card-pad"><n-skeleton text :repeat="5" /></div>
    </div>

    <div v-else class="stack" style="gap: 20px">
      <section class="stat-grid">
        <article class="pd-card stat-card">
          <div class="stat-label">受管设备</div>
          <div class="stat-value">{{ devices.length }}</div>
          <div class="stat-meta">{{ enabledDevices.length }} 台已启用 · {{ alertDevices }} 项需关注</div>
        </article>
        <article class="pd-card stat-card">
          <div class="stat-label">在线 / 可达</div>
          <div class="stat-value">{{ onlineDevices }}</div>
          <div class="stat-meta">{{ enabledDevices.length ? Math.round((onlineDevices / enabledDevices.length) * 100) : 0 }}% 启用设备</div>
        </article>
        <article class="pd-card stat-card">
          <div class="stat-label">ESP32-C3 节点</div>
          <div class="stat-value">{{ onlineNodes }} / {{ nodes.length }}</div>
          <div class="stat-meta">心跳在线率 {{ nodeOnlineRate }}%</div>
        </article>
        <article class="pd-card stat-card">
          <div class="stat-label">服务运行</div>
          <div class="stat-value">{{ systemInfo ? formatDuration(systemInfo.uptime_seconds) : '—' }}</div>
          <div class="stat-meta">SQLite {{ systemInfo ? formatBytes(systemInfo.database_bytes) : '—' }} · v{{ systemInfo?.version }}</div>
        </article>
      </section>

      <section class="dashboard-grid">
        <div class="pd-card pd-card-pad stack">
          <div class="row-between">
            <div>
              <h2 class="section-title">设备实时状态</h2>
              <p class="section-subtitle">状态由多个探测器聚合，实时事件会覆盖最近一次轮询结果</p>
            </div>
            <n-button quaternary size="small" @click="router.push('/devices')">全部设备 →</n-button>
          </div>

          <div v-if="devices.length === 0" class="empty-state">
            尚未添加设备。先到“设备管理”创建设备并绑定执行驱动。
          </div>
          <div v-else class="device-grid">
            <article
              v-for="device in devices.slice(0, 12)"
              :key="device.id"
              class="device-card"
              :class="{ disabled: !device.enabled }"
            >
              <div class="row-between">
                <div class="device-identity" @click="router.push(`/devices/${device.id}`)">
                  <strong>{{ device.name }}</strong>
                  <span class="muted small-text">{{ device.description || '未填写描述' }}</span>
                </div>
                <status-tag :status="deviceStatus(device)" />
              </div>

              <div class="row gap-sm">
                <n-tag size="small" :bordered="false">{{ DRIVER_LABELS[device.power_driver_type] ?? device.power_driver_type }}</n-tag>
                <span class="muted small-text">最后检测 {{ formatTime(device.last_status_at) }}</span>
              </div>

              <div v-if="configuredActions(device.id).length" class="quick-actions">
                <button
                  v-for="item in configuredActions(device.id).filter((action) => action.enabled)"
                  :key="item.action"
                  type="button"
                  class="quick-action"
                  :class="actionButtonType(item.action)"
                  :disabled="!device.enabled"
                  @click="openAction(device, item.action)"
                >
                  {{ ACTION_LABELS[item.action] ?? item.action }}
                </button>
              </div>
              <button
                v-else
                type="button"
                class="configure-link"
                @click="router.push(`/devices/${device.id}`)"
              >
                尚未配置动作，前往配置 →
              </button>
            </article>
          </div>
        </div>

        <aside class="stack">
          <div class="pd-card pd-card-pad stack">
            <div class="row-between">
              <div>
                <h2 class="section-title">节点健康</h2>
                <p class="section-subtitle">固件版本、心跳与在线设备</p>
              </div>
              <n-button quaternary size="small" @click="router.push('/nodes')">管理节点 →</n-button>
            </div>

            <div v-if="nodes.length === 0" class="empty-state">尚未注册 ESP32-C3 节点。</div>
            <div v-for="node in nodes.slice(0, 6)" :key="node.id" class="node-row">
              <div>
                <strong>{{ node.name }}</strong>
                <div class="muted small-text">
                  {{ nodeIp(node) || 'IP 未知' }} · 固件 {{ nodeFirmware(node) || '未知' }}
                </div>
              </div>
              <div class="node-state">
                <span class="online-dot" :class="{ online: nodeOnline(node) }" />
                {{ nodeOnline(node) ? '在线' : '离线' }}
              </div>
            </div>
            <n-progress
              v-if="nodes.length"
              type="line"
              :percentage="nodeOnlineRate"
              :height="6"
              :show-indicator="false"
              :color="nodeOnlineRate === 100 ? '#0f766e' : '#d97706'"
            />
          </div>

          <div class="pd-card pd-card-pad stack">
            <div>
              <h2 class="section-title">实时事件</h2>
              <p class="section-subtitle">WebSocket 推送的设备、节点与日志变化</p>
            </div>
            <div v-if="realtime.recentEvents.length === 0" class="empty-state">
              {{ realtime.connected ? '等待下一条事件…' : '实时通道尚未连接' }}
            </div>
            <div v-for="event in realtime.recentEvents.slice(0, 8)" :key="event.id" class="event-row">
              <span class="event-dot" />
              <div>
                <div class="event-title">{{ event.type }}</div>
                <div class="muted small-text">
                  {{ formatTime(new Date(event.receivedAt).toISOString()) }}
                  <template v-if="event.data.device_id"> · {{ event.data.device_id }}</template>
                  <template v-if="event.data.node_id"> · {{ event.data.node_id }}</template>
                </div>
              </div>
            </div>
          </div>
        </aside>
      </section>

      <section class="pd-card pd-card-pad">
        <div class="row-between">
          <div>
            <h2 class="section-title">安全执行边界</h2>
            <p class="section-subtitle">界面只编排动作；最终脉冲限制由驱动与节点固件共同执行</p>
          </div>
          <n-tag :type="systemInfo?.scripts_enabled ? 'warning' : 'success'" :bordered="false">
            自定义脚本{{ systemInfo?.scripts_enabled ? '已开启' : '默认禁用' }}
          </n-tag>
        </div>
        <div class="safety-strip">
          <div>
            <strong>短按开机</strong>
            <span>默认 100～300 ms，任何异常都恢复常态电平</span>
          </div>
          <div>
            <strong>正常关机 / 重启</strong>
            <span>优先通过 SSH 系统命令执行</span>
          </div>
          <div>
            <strong>强制关机</strong>
            <span>4～6 秒长按，独立管理员权限</span>
          </div>
          <div>
            <strong>状态判定</strong>
            <span>POWER LED 仅表示硬件供电，不代表系统启动完成</span>
          </div>
        </div>
      </section>
    </div>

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
.dashboard-grid {
  display: grid;
  grid-template-columns: minmax(0, 1.65fr) minmax(300px, 0.75fr);
  gap: 18px;
  align-items: start;
}
.device-grid {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 12px;
}
.device-card {
  min-width: 0;
  padding: 15px;
  border: 1px solid var(--pd-border);
  border-radius: 12px;
  display: flex;
  flex-direction: column;
  gap: 11px;
  background: color-mix(in srgb, var(--pd-panel-solid) 72%, transparent);
}
.device-card.disabled {
  opacity: 0.68;
}
.device-identity {
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 2px;
  cursor: pointer;
}
.device-identity strong {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.device-identity span {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.quick-actions {
  display: flex;
  gap: 6px;
  flex-wrap: wrap;
}
.quick-action {
  padding: 6px 10px;
  border: 1px solid var(--pd-border);
  border-radius: 8px;
  color: var(--pd-text);
  background: transparent;
  cursor: pointer;
  font-size: 12px;
  font-weight: 650;
  transition: transform 0.12s ease, border-color 0.12s ease, background 0.12s ease;
}
.quick-action:hover:not(:disabled) {
  transform: translateY(-1px);
  border-color: var(--pd-accent);
  background: var(--pd-accent-soft);
}
.quick-action.primary {
  color: var(--pd-accent);
  border-color: color-mix(in srgb, var(--pd-accent) 35%, transparent);
}
.quick-action.warning {
  color: #b45309;
  border-color: rgba(217, 119, 6, 0.35);
}
.quick-action.error {
  color: var(--pd-danger);
  border-color: rgba(220, 38, 38, 0.32);
}
.quick-action:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}
.configure-link {
  padding: 0;
  border: 0;
  color: var(--pd-accent);
  background: transparent;
  text-align: left;
  font-size: 12px;
  cursor: pointer;
}
.node-row,
.event-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
}
.node-row + .node-row,
.event-row + .event-row {
  padding-top: 10px;
  border-top: 1px solid var(--pd-border);
}
.node-row strong {
  font-size: 13px;
}
.node-state {
  display: flex;
  align-items: center;
  gap: 6px;
  color: var(--pd-muted);
  font-size: 12px;
  white-space: nowrap;
}
.online-dot,
.event-dot {
  width: 8px;
  height: 8px;
  flex: 0 0 8px;
  border-radius: 50%;
  background: #94a3b8;
}
.online-dot.online {
  background: #10b981;
  box-shadow: 0 0 0 3px rgba(16, 185, 129, 0.14);
}
.event-row {
  justify-content: flex-start;
  align-items: flex-start;
}
.event-dot {
  margin-top: 5px;
  background: var(--pd-accent);
}
.event-title {
  font-size: 12px;
  font-weight: 700;
  word-break: break-all;
}
.safety-strip {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: 12px;
  margin-top: 16px;
}
.safety-strip > div {
  padding: 13px;
  border-radius: 10px;
  border: 1px solid var(--pd-border);
  background: color-mix(in srgb, var(--pd-panel-solid) 58%, transparent);
}
.safety-strip strong,
.safety-strip span {
  display: block;
}
.safety-strip strong {
  margin-bottom: 4px;
  font-size: 12px;
}
.safety-strip span {
  color: var(--pd-muted);
  font-size: 11px;
  line-height: 1.55;
}
@media (max-width: 1120px) {
  .dashboard-grid {
    grid-template-columns: 1fr;
  }
  .safety-strip {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }
}
@media (max-width: 700px) {
  .device-grid,
  .safety-strip {
    grid-template-columns: 1fr;
  }
}
</style>
