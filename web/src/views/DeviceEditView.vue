<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import {
  NButton,
  NInput,
  NInputNumber,
  NSelect,
  NSkeleton,
  NSwitch,
  NTag,
  useDialog,
  useMessage,
} from 'naive-ui'
import { api } from '@/api/client'
import type {
  Device,
  DeviceAction,
  DeviceDetail,
  NodeView,
  Probe,
  SecretMeta,
  SystemInfo,
} from '@/api/types'
import ActionConfigModal from '@/components/ActionConfigModal.vue'
import ExecuteActionModal from '@/components/ExecuteActionModal.vue'
import ProbeEditorModal from '@/components/ProbeEditorModal.vue'
import ServerGpioField from '@/components/ServerGpioField.vue'
import StatusTag from '@/components/StatusTag.vue'
import { useAuthStore } from '@/stores/auth'
import { useRealtimeStore } from '@/stores/realtime'
import {
  ACTION_LABELS,
  ACTION_OPTIONS,
  AGGREGATION_OPTIONS,
  DRIVER_LABELS,
  DRIVER_OPTIONS,
  FORM_FACTOR_OPTIONS,
  PROBE_LABELS,
  STATUS_LABELS,
} from '@/utils/catalog'
import { formatDateTime, formatTime } from '@/utils/format'

const route = useRoute()
const router = useRouter()
const message = useMessage()
const dialog = useDialog()
const auth = useAuthStore()
const realtime = useRealtimeStore()

const deviceId = computed(() => String(route.params.id))
const loading = ref(true)
const saving = ref(false)
const refreshingStatus = ref(false)
const detail = ref<DeviceDetail | null>(null)
const nodes = ref<NodeView[]>([])
const secrets = ref<SecretMeta[]>([])
const systemInfo = ref<SystemInfo | null>(null)
const updatingProbeId = ref<string | null>(null)
const testingProbeId = ref<string | null>(null)

const form = reactive({
  name: '',
  description: '',
  form_factor: 'other',
  enabled: true,
  sort_order: 0,
  tagsText: '',
  power_driver_type: 'local_gpio',
  power_node_id: null as string | null,
  power_channel: null as number | null,
  power_local_gpiochip: null as string | null,
  power_local_line: null as number | null,
  reset_driver_type: '__none__',
  reset_node_id: null as string | null,
  reset_channel: null as number | null,
  reset_local_gpiochip: null as string | null,
  reset_local_line: null as number | null,
  pulse_ms: 150,
  active_level: 0,
  force_off_ms: 5000,
  status_aggregation: 'any_online',
  threshold: 0.8,
})

const actionModal = reactive({
  show: false,
  actionName: '',
  existing: null as DeviceAction | null,
})
const executeDialog = reactive({
  show: false,
  actionName: '',
})
const probeModal = reactive({
  show: false,
  existing: null as Probe | null,
})

const device = computed(() => detail.value?.device ?? null)
const liveStatus = computed(() => {
  if (!device.value) return 'unknown'
  return realtime.deviceStatuses[device.value.id]?.status ?? device.value.status
})
const liveStatusDetail = computed(() => {
  if (!device.value) return {}
  return realtime.deviceStatuses[device.value.id]?.detail ?? device.value.status_detail
})
const scriptsEnabled = computed(() => systemInfo.value?.scripts_enabled ?? false)

function detailObject(value: unknown): Record<string, unknown> {
  if (!value) return {}
  if (typeof value === 'string') {
    try {
      return JSON.parse(value) as Record<string, unknown>
    } catch {
      return {}
    }
  }
  return value as Record<string, unknown>
}

const statusProbeRows = computed(() => {
  const detail = detailObject(liveStatusDetail.value)
  const rows = Array.isArray(detail.probes) ? (detail.probes as Record<string, unknown>[]) : []
  return rows
    .filter((row) => row.enabled !== false)
    .map((row) => ({
      id: String(row.probe_id ?? row.name ?? Math.random()),
      name: String(row.name || row.kind || '探测器'),
      state: String(row.observed || 'unknown'),
      latency: typeof row.latency_ms === 'number' ? row.latency_ms : null,
      error: row.error ? String(row.error) : null,
    }))
})

const powerNode = computed(() => nodes.value.find((node) => node.id === form.power_node_id))
const resetNode = computed(() => nodes.value.find((node) => node.id === form.reset_node_id))
const nodeOptions = computed(() =>
  nodes.value.map((node) => ({
    value: node.id,
    label: `${node.name} · ${node.online ? '在线' : '离线'} · ${node.channels.length} 路`,
  })),
)
const powerChannelOptions = computed(() => channelOptionsFor(powerNode.value))
const resetChannelOptions = computed(() => channelOptionsFor(resetNode.value))
const resetDriverOptions = [
  { label: '未配置独立复位绑定', value: '__none__' },
  { label: 'ESP32-C3 节点', value: 'esp32c3_node' },
  { label: '服务端本机 GPIO（鲁班猫）', value: 'local_gpio' },
]

function channelOptionsFor(node: NodeView | undefined) {
  return (node?.channels ?? []).map((channel) => ({
    value: channel.channel,
    label: `CH${channel.channel} · ${channel.name || '继电器'} · GPIO${channel.gpio ?? '?'}`,
  }))
}

function populateForm(value: Device) {
  form.name = value.name
  form.description = value.description
  form.form_factor = value.form_factor
  form.enabled = value.enabled
  form.sort_order = value.sort_order
  form.tagsText = value.tags.join(', ')
  form.power_driver_type = value.power_driver_type
  form.power_node_id = value.power_node_id
  form.power_channel = value.power_channel
  form.power_local_gpiochip = value.power_local_gpiochip ?? null
  form.power_local_line = value.power_local_line ?? null
  form.reset_driver_type = value.reset_driver_type ?? '__none__'
  form.reset_node_id = value.reset_node_id
  form.reset_channel = value.reset_channel
  form.reset_local_gpiochip = value.reset_local_gpiochip ?? null
  form.reset_local_line = value.reset_local_line ?? null
  form.pulse_ms = value.pulse_ms
  form.active_level = value.active_level
  form.force_off_ms = value.force_off_ms
  form.status_aggregation = value.status_aggregation
  form.threshold = value.status_aggregation_config?.threshold ?? 0.8
}

async function loadDetail(populate = false) {
  const result = await api.get<DeviceDetail>(`/devices/${deviceId.value}`)
  detail.value = result
  if (populate) populateForm(result.device)
  if (actionModal.show) {
    actionModal.existing =
      result.actions.find((item) => item.action === actionModal.actionName) ?? null
  }
}

async function loadAll() {
  loading.value = true
  try {
    const jobs: Promise<unknown>[] = [
      loadDetail(true),
      api.get<{ items: NodeView[]; total: number }>('/nodes').then((result) => {
        nodes.value = result.items
      }),
      api.get<SystemInfo>('/system/info').then((result) => {
        systemInfo.value = result
      }),
    ]
    if (auth.isAdmin) {
      jobs.push(
        api.get<{ items: SecretMeta[] }>('/secrets').then((result) => {
          secrets.value = result.items
        }),
      )
    }
    await Promise.all(jobs)
  } catch (error) {
    message.error(error instanceof Error ? error.message : '加载设备配置失败')
  } finally {
    loading.value = false
  }
}

function choosePowerLocalPin(value: { gpiochip: string; line: number } | null) {
  form.power_local_gpiochip = value?.gpiochip ?? null
  form.power_local_line = value?.line ?? null
}

function chooseResetLocalPin(value: { gpiochip: string; line: number } | null) {
  form.reset_local_gpiochip = value?.gpiochip ?? null
  form.reset_local_line = value?.line ?? null
}

function choosePowerDriver(driver: string) {
  form.power_driver_type = driver
  if (driver !== 'local_gpio') {
    form.power_local_gpiochip = null
    form.power_local_line = null
  }
  if (driver === 'esp32c3_node') {
    const node =
      nodes.value.find((item) => item.id === form.power_node_id) ??
      nodes.value.find((item) => item.enabled && item.channels.length > 0) ??
      nodes.value.find((item) => item.channels.length > 0)
    form.power_node_id = node?.id ?? null
    form.power_channel = node?.channels[0]?.channel ?? null
  } else {
    form.power_node_id = null
    form.power_channel = null
  }
}

function choosePowerNode(nodeId: string) {
  form.power_node_id = nodeId
  const node = nodes.value.find((item) => item.id === nodeId)
  form.power_channel = node?.channels[0]?.channel ?? null
}

function chooseResetDriver(driver: string) {
  form.reset_driver_type = driver
  if (driver !== 'local_gpio') {
    form.reset_local_gpiochip = null
    form.reset_local_line = null
  }
  if (driver === 'esp32c3_node') {
    const node =
      nodes.value.find((item) => item.id === form.reset_node_id) ??
      nodes.value.find((item) => item.enabled && item.channels.length > 0) ??
      nodes.value.find((item) => item.channels.length > 0)
    form.reset_node_id = node?.id ?? null
    form.reset_channel = node?.channels[0]?.channel ?? null
  } else {
    form.reset_node_id = null
    form.reset_channel = null
  }
}

function chooseResetNode(nodeId: string) {
  form.reset_node_id = nodeId
  const node = nodes.value.find((item) => item.id === nodeId)
  form.reset_channel = node?.channels[0]?.channel ?? null
}

async function saveDevice() {
  if (!device.value) return
  if (!form.name.trim()) {
    message.warning('设备名称不能为空')
    return
  }
  if (form.power_driver_type === 'esp32c3_node' && (!form.power_node_id || form.power_channel === null)) {
    message.warning('ESP32-C3 电源驱动必须选择节点和通道')
    return
  }
  if (
    form.reset_driver_type === 'esp32c3_node' &&
    (!form.reset_node_id || form.reset_channel === null)
  ) {
    message.warning('ESP32-C3 复位驱动必须选择节点和通道')
    return
  }
  const powerLocalSame =
    form.power_driver_type === 'local_gpio' &&
    form.reset_driver_type === 'local_gpio' &&
    form.power_local_gpiochip !== null &&
    form.power_local_gpiochip === form.reset_local_gpiochip &&
    form.power_local_line !== null &&
    form.power_local_line === form.reset_local_line
  if (powerLocalSame) {
    message.warning('电源和复位的服务端 GPIO 不能是同一根引脚')
    return
  }
  if (form.force_off_ms < 4000 || form.force_off_ms > 6000) {
    message.warning('强制关机长按必须在 4000～6000 ms 之间')
    return
  }
  if (form.threshold < 0 || form.threshold > 1) {
    message.warning('加权聚合阈值必须在 0～1 之间')
    return
  }
  saving.value = true
  try {
    const payload: Record<string, unknown> = {
      name: form.name.trim(),
      description: form.description.trim(),
      form_factor: form.form_factor,
      enabled: form.enabled,
      sort_order: form.sort_order,
      tags: form.tagsText
        .split(/[,\s，]+/)
        .map((item) => item.trim())
        .filter(Boolean),
      power_driver_type: form.power_driver_type,
      pulse_ms: form.pulse_ms,
      active_level: form.active_level,
      force_off_ms: form.force_off_ms,
      status_aggregation: form.status_aggregation,
      status_aggregation_config: { threshold: form.threshold },
      clear_power_node: form.power_driver_type !== 'esp32c3_node',
    }
    if (form.power_driver_type === 'esp32c3_node') {
      payload.power_node_id = form.power_node_id
      payload.power_channel = form.power_channel
    }
    if (form.power_driver_type === 'local_gpio') {
      payload.power_local_gpiochip = form.power_local_gpiochip
      payload.power_local_line = form.power_local_line
      payload.clear_power_local = form.power_local_gpiochip === null
    } else {
      payload.clear_power_local = true
    }
    if (form.reset_driver_type === '__none__') {
      payload.clear_reset = true
      payload.clear_reset_local = true
    } else if (form.reset_driver_type === 'esp32c3_node') {
      payload.reset_driver_type = form.reset_driver_type
      payload.reset_node_id = form.reset_node_id
      payload.reset_channel = form.reset_channel
      payload.clear_reset = false
      payload.clear_reset_local = true
    } else if (form.reset_driver_type === 'local_gpio') {
      payload.reset_driver_type = 'local_gpio'
      payload.clear_reset = false
      payload.reset_local_gpiochip = form.reset_local_gpiochip
      payload.reset_local_line = form.reset_local_line
      payload.clear_reset_local = form.reset_local_gpiochip === null
    }
    const updated = await api.patch<Device>(`/devices/${deviceId.value}`, payload)
    await loadDetail(false)
    populateForm(updated)
    message.success('设备基础配置已保存并热加载')
  } catch (error) {
    message.error(error instanceof Error ? error.message : '保存设备失败')
  } finally {
    saving.value = false
  }
}

function configuredAction(actionName: string) {
  return detail.value?.actions.find((item) => item.action === actionName) ?? null
}

function openActionEditor(actionName: string) {
  actionModal.actionName = actionName
  actionModal.existing = configuredAction(actionName)
  actionModal.show = true
}

function deleteAction(actionName: string) {
  dialog.warning({
    title: `删除“${ACTION_LABELS[actionName] ?? actionName}”动作`,
    content: '删除后该动作将不能执行，直到重新配置。确定继续？',
    positiveText: '确认删除',
    negativeText: '取消',
    onPositiveClick: async () => {
      try {
        await api.delete(`/devices/${deviceId.value}/actions/${actionName}`)
        message.success('动作已删除')
        await loadDetail(false)
      } catch (error) {
        message.error(error instanceof Error ? error.message : '删除动作失败')
      }
    },
  })
}

function openExecute(actionName: string) {
  executeDialog.actionName = actionName
  executeDialog.show = true
}

function openProbeEditor(probe: Probe | null) {
  probeModal.existing = probe
  probeModal.show = true
}

async function refreshStatus() {
  refreshingStatus.value = true
  try {
    await api.post(`/devices/${deviceId.value}/status/refresh`)
    await loadDetail(false)
    message.success('状态探测器已刷新')
  } catch (error) {
    message.error(error instanceof Error ? error.message : '刷新状态失败')
  } finally {
    refreshingStatus.value = false
  }
}

async function toggleProbe(probe: Probe, enabled: boolean) {
  updatingProbeId.value = probe.id
  try {
    await api.put(`/devices/${deviceId.value}/probes/${probe.id}`, { enabled })
    await loadDetail(false)
    message.success(enabled ? '探测器已启用' : '探测器已禁用')
  } catch (error) {
    message.error(error instanceof Error ? error.message : '更新探测器失败')
  } finally {
    updatingProbeId.value = null
  }
}

async function testProbe(probe: Probe) {
  testingProbeId.value = probe.id
  try {
    const result = await api.post<{
      observed: string
      latency_ms?: number | null
      detail?: unknown
      error?: string | null
    }>(`/devices/${deviceId.value}/probes/${probe.id}/test`)
    if (result.error) {
      message.error(`探测异常：${result.error}`)
    } else {
      const latency = result.latency_ms !== null && result.latency_ms !== undefined ? ` · ${result.latency_ms} ms` : ''
      message.success(`探测结果：${result.observed}${latency}`)
    }
    await loadDetail(false)
  } catch (error) {
    message.error(error instanceof Error ? error.message : '测试探测器失败')
  } finally {
    testingProbeId.value = null
  }
}

function deleteProbe(probe: Probe) {
  dialog.warning({
    title: '删除探测器',
    content: `确认删除“${probe.name}”？`,
    positiveText: '确认删除',
    negativeText: '取消',
    onPositiveClick: async () => {
      try {
        await api.delete(`/devices/${deviceId.value}/probes/${probe.id}`)
        message.success('探测器已删除')
        await loadDetail(false)
      } catch (error) {
        message.error(error instanceof Error ? error.message : '删除探测器失败')
      }
    },
  })
}

function stepSummary(action: DeviceAction) {
  return action.steps
    .slice()
    .sort((left, right) => (left.seq ?? 0) - (right.seq ?? 0))
    .map((step) => DRIVER_LABELS[step.driver_type] ?? step.driver_type)
}

function actionTone(actionName: string) {
  if (actionName === 'force_power_off') return 'danger'
  if (actionName === 'power_off' || actionName === 'hard_reset') return 'warning'
  if (actionName === 'power_on') return 'accent'
  return 'neutral'
}

watch(
  () => realtime.resyncVersion,
  () => {
    if (deviceId.value) void loadDetail(false)
  },
)

onMounted(() => {
  void loadAll()
})
function jumpTo(id: string) {
  document.getElementById(id)?.scrollIntoView({ behavior: 'smooth', block: 'start' })
}
</script>

<template>
  <div class="page">
    <header class="page-header">
      <div>
        <button class="back-link" type="button" @click="router.push('/devices')">← 返回设备列表</button>
        <h1 class="page-title">{{ device?.name ?? '设备配置' }}</h1>
        <p class="page-subtitle">配置基础绑定、独立动作步骤与多探测器聚合策略</p>
      </div>
      <div v-if="device" class="row">
        <status-tag :status="liveStatus" size="medium" />
        <n-button secondary :loading="refreshingStatus" @click="refreshStatus">立即刷新状态</n-button>
      </div>
    </header>

    <div v-if="loading" class="stack">
      <div class="pd-card pd-card-pad"><n-skeleton text :repeat="8" /></div>
      <div class="pd-card pd-card-pad"><n-skeleton text :repeat="7" /></div>
    </div>

    <div v-else-if="!device" class="pd-card pd-card-pad empty-state">
      未找到该设备，或设备已被删除。
    </div>

    <div v-else class="stack" style="gap: 20px">
      <nav class="section-nav">
        <button type="button" @click="jumpTo('sec-status')">实时状态</button>
        <button type="button" @click="jumpTo('sec-base')">基础配置</button>
        <button type="button" @click="jumpTo('sec-actions')">电源动作</button>
        <button type="button" @click="jumpTo('sec-probes')">状态探测器</button>
      </nav>

      <section id="sec-status" class="pd-card pd-card-pad stack">
        <div class="row-between">
          <div>
            <h2 class="section-title">实时状态与聚合</h2>
            <p class="section-subtitle">最后检测 {{ formatDateTime(device.last_status_at) }} · 最近在线 {{ formatDateTime(device.last_online_at) }}</p>
          </div>
          <n-tag :bordered="false" :type="device.enabled ? 'success' : 'default'">
            {{ device.enabled ? '已启用' : '已禁用' }}
          </n-tag>
        </div>
        <div class="status-panel">
          <div>
            <div class="stat-label">当前聚合状态</div>
            <div class="status-line">
              <status-tag :status="liveStatus" size="large" />
              <span class="muted small-text">
                {{ detail?.probes.filter((probe) => probe.enabled).length ?? 0 }} 个启用探测器
              </span>
            </div>
          </div>
          <div class="probe-status-panel">
            <template v-if="statusProbeRows.length">
              <div v-for="row in statusProbeRows" :key="row.id" class="probe-status-row">
                <span class="probe-dot" :class="row.state" />
                <span class="probe-name">{{ row.name }}</span>
                <span class="probe-state" :class="row.state">
                  {{ STATUS_LABELS[row.state] ?? row.state }}
                </span>
                <span class="muted small-text probe-meta">
                  <template v-if="row.error">{{ row.error }}</template>
                  <template v-else-if="row.latency !== null">{{ row.latency }} ms</template>
                  <template v-else>尚未检测</template>
                </span>
              </div>
            </template>
            <span v-else class="muted small-text">
              还没有探测器结果。添加探测器并等待一轮检测后，这里会显示每个探测器看到的实时状态。
            </span>
          </div>
        </div>
      </section>

      <section id="sec-base" class="pd-card pd-card-pad stack">
        <div class="row-between">
          <div>
            <h2 class="section-title">基础配置</h2>
            <p class="section-subtitle">此处保存设备元数据与基础驱动绑定；完整执行能力由下方独立动作步骤定义</p>
          </div>
          <n-button v-if="auth.isAdmin" type="primary" :loading="saving" @click="saveDevice">
            保存基础配置
          </n-button>
        </div>

        <div class="form-grid">
          <label class="field">
            <span>设备名称</span>
            <n-input v-model:value="form.name" :disabled="!auth.isAdmin" />
          </label>
          <label class="field">
            <span>设备类型</span>
            <n-select
              v-model:value="form.form_factor"
              :options="FORM_FACTOR_OPTIONS"
              :disabled="!auth.isAdmin"
            />
          </label>
          <label class="field span-2">
            <span>描述</span>
            <n-input v-model:value="form.description" :disabled="!auth.isAdmin" />
          </label>
          <label class="field">
            <span>排序值</span>
            <n-input-number v-model:value="form.sort_order" :min="0" :max="100000" :disabled="!auth.isAdmin" />
          </label>
          <label class="field">
            <span>标签（逗号或空格分隔）</span>
            <n-input v-model:value="form.tagsText" :disabled="!auth.isAdmin" />
          </label>
          <label class="field switch-field">
            <span>启用设备</span>
            <n-switch v-model:value="form.enabled" :disabled="!auth.isAdmin" />
          </label>
          <label class="field">
            <span>状态聚合策略</span>
            <n-select
              v-model:value="form.status_aggregation"
              :options="AGGREGATION_OPTIONS"
              :disabled="!auth.isAdmin"
            />
          </label>
          <label class="field">
            <span>加权阈值（0～1）</span>
            <n-input-number
              v-model:value="form.threshold"
              :min="0"
              :max="1"
              :step="0.05"
              :disabled="!auth.isAdmin"
            />
          </label>
        </div>

        <hr class="soft-divider" />
        <div class="row-between">
          <div>
            <h3 class="section-title">简化电源 / 复位绑定</h3>
            <p class="section-subtitle">与 PowerActionConfig 分开保存。新设备建议在下方动作编辑器中配置完整步骤</p>
          </div>
        </div>

        <div class="form-grid">
          <label class="field">
            <span>基础电源驱动</span>
            <n-select
              :value="form.power_driver_type"
              :options="DRIVER_OPTIONS"
              :disabled="!auth.isAdmin"
              @update:value="choosePowerDriver"
            />
          </label>
          <template v-if="form.power_driver_type === 'esp32c3_node'">
            <label class="field">
              <span>电源节点</span>
              <n-select
                :value="form.power_node_id"
                :options="nodeOptions"
                :disabled="!auth.isAdmin"
                @update:value="choosePowerNode"
              />
            </label>
            <label class="field">
              <span>电源通道</span>
              <n-select
                v-model:value="form.power_channel"
                :options="powerChannelOptions"
                :disabled="!auth.isAdmin || !powerNode"
              />
            </label>
          </template>
          <div v-if="form.power_driver_type === 'local_gpio'" class="span-2">
            <server-gpio-field
              :gpiochip="form.power_local_gpiochip"
              :line="form.power_local_line"
              :device-id="device?.id"
              label="电源键服务端 GPIO（鲁班猫本机，可选）"
              @change="choosePowerLocalPin"
            />
          </div>
          <label class="field">
            <span>基础复位绑定</span>
            <n-select
              :value="form.reset_driver_type"
              :options="resetDriverOptions"
              :disabled="!auth.isAdmin"
              @update:value="chooseResetDriver"
            />
          </label>
          <template v-if="form.reset_driver_type === 'esp32c3_node'">
            <label class="field">
              <span>复位节点</span>
              <n-select
                :value="form.reset_node_id"
                :options="nodeOptions"
                :disabled="!auth.isAdmin"
                @update:value="chooseResetNode"
              />
            </label>
            <label class="field">
              <span>复位通道</span>
              <n-select
                v-model:value="form.reset_channel"
                :options="resetChannelOptions"
                :disabled="!auth.isAdmin || !resetNode"
              />
            </label>
          </template>
          <div v-if="form.reset_driver_type === 'local_gpio'" class="span-2">
            <server-gpio-field
              :gpiochip="form.reset_local_gpiochip"
              :line="form.reset_local_line"
              :device-id="device?.id"
              label="复位键服务端 GPIO（鲁班猫本机，可选，不能与电源键同引脚）"
              @change="chooseResetLocalPin"
            />
          </div>
          <label class="field">
            <span>默认短脉冲 (ms)</span>
            <n-input-number v-model:value="form.pulse_ms" :min="10" :max="1000" :disabled="!auth.isAdmin" />
          </label>
          <label class="field">
            <span>有效电平</span>
            <n-select
              v-model:value="form.active_level"
              :options="[{ label: '低电平 (0)', value: 0 }, { label: '高电平 (1)', value: 1 }]"
              :disabled="!auth.isAdmin"
            />
          </label>
          <label class="field">
            <span>强制关机长按 (ms，4000～6000)</span>
            <n-input-number
              v-model:value="form.force_off_ms"
              :min="4000"
              :max="6000"
              :step="100"
              :disabled="!auth.isAdmin"
            />
          </label>
        </div>
      </section>

      <section id="sec-actions" class="pd-card pd-card-pad stack">
        <div>
          <h2 class="section-title">电源动作</h2>
          <p class="section-subtitle">开机、关机、重启、强制关机和硬件复位互相独立，可各自组合多驱动步骤</p>
        </div>

        <div class="action-grid">
          <article
            v-for="action in ACTION_OPTIONS"
            :key="action.value"
            class="action-card"
            :class="`tone-${actionTone(action.value)}`"
          >
            <div class="row-between">
              <div>
                <strong>{{ action.label }}</strong>
                <p>{{ action.description }}</p>
              </div>
              <n-tag
                size="small"
                :type="configuredAction(action.value)?.enabled ? 'success' : 'default'"
                :bordered="false"
              >
                {{ configuredAction(action.value)?.enabled ? '已配置' : '未配置' }}
              </n-tag>
            </div>

            <template v-if="configuredAction(action.value)">
              <div class="step-tags">
                <span
                  v-for="(label, index) in stepSummary(configuredAction(action.value) as DeviceAction)"
                  :key="`${action.value}-${index}`"
                >
                  {{ index + 1 }}. {{ label }}
                </span>
              </div>
              <div class="muted small-text">
                总超时 {{ configuredAction(action.value)?.timeout_ms }} ms
                <template v-if="action.value === 'force_power_off'">
                  · 长按 {{ device.force_off_ms }} ms
                </template>
              </div>
            </template>
            <div v-else class="action-empty">
              尚未配置步骤。{{ action.value === 'power_off' || action.value === 'restart' ? '建议优先使用 SSH 系统命令。' : '' }}
            </div>

            <div class="row action-buttons">
              <n-button
                v-if="configuredAction(action.value)?.enabled"
                size="small"
                :type="action.value === 'force_power_off' ? 'error' : 'primary'"
                :secondary="action.value !== 'force_power_off'"
                :disabled="!device.enabled"
                @click="openExecute(action.value)"
              >
                执行
              </n-button>
              <n-button
                v-if="auth.isAdmin"
                size="small"
                secondary
                @click="openActionEditor(action.value)"
              >
                配置
              </n-button>
              <n-button
                v-if="auth.isAdmin && configuredAction(action.value)"
                size="small"
                quaternary
                type="error"
                @click="deleteAction(action.value)"
              >
                删除
              </n-button>
            </div>
          </article>
        </div>
      </section>

      <section id="sec-probes" class="pd-card pd-card-pad stack">
        <div class="row-between">
          <div>
            <h2 class="section-title">状态探测器</h2>
            <p class="section-subtitle">多个探测器可同时运行，通过任一、全部、优先级或加权策略聚合状态</p>
          </div>
          <n-button v-if="auth.isAdmin" secondary type="primary" @click="openProbeEditor(null)">
            ＋ 新增探测器
          </n-button>
        </div>

        <div v-if="!detail?.probes.length" class="empty-state">
          尚未配置探测器。建议至少添加 TCP SSH 端口与 Ping；检测结果才会从 unknown 变为可观察状态。
        </div>
        <div v-else class="probe-card-grid">
          <article v-for="probe in detail.probes" :key="probe.id" class="probe-config-card">
            <div class="row-between">
              <div>
                <strong>{{ probe.name }}</strong>
                <div class="muted small-text">
                  {{ PROBE_LABELS[probe.kind] ?? probe.kind }} · 优先级 {{ probe.priority }} · 权重 {{ probe.weight }}
                </div>
              </div>
              <status-tag :status="probe.last_state" />
            </div>
            <div v-if="probe.last_latency_ms !== null || probe.last_error" class="probe-result-box">
              <span v-if="probe.last_latency_ms !== null">延迟 {{ probe.last_latency_ms }} ms</span>
              <span v-if="probe.last_error" class="danger-text">{{ probe.last_error }}</span>
            </div>
            <div class="probe-facts">
              <div>
                <span>周期 / 超时</span>
                <strong>{{ probe.interval_ms }} / {{ probe.timeout_ms }} ms</strong>
              </div>
              <div>
                <span>重试</span>
                <strong>{{ probe.retry }} 次</strong>
              </div>
              <div>
                <span>最后检测</span>
                <strong>{{ formatTime(probe.last_checked_at) }}</strong>
              </div>
            </div>
            <div class="probe-card-footer">
              <label class="row small-text">
                <n-switch
                  :value="probe.enabled"
                  :loading="updatingProbeId === probe.id"
                  :disabled="!auth.isAdmin"
                  @update:value="(value: boolean) => toggleProbe(probe, value)"
                />
                <span :class="probe.enabled ? 'enabled-text' : 'muted'">
                  {{ probe.enabled ? '已启用' : '已禁用' }}
                </span>
              </label>
              <div class="row gap-sm">
                <n-button
                  size="tiny"
                  secondary
                  :loading="testingProbeId === probe.id"
                  @click="testProbe(probe)"
                >
                  测试
                </n-button>
                <n-button v-if="auth.isAdmin" size="tiny" @click="openProbeEditor(probe)">编辑</n-button>
                <n-button v-if="auth.isAdmin" size="tiny" quaternary type="error" @click="deleteProbe(probe)">
                  删除
                </n-button>
              </div>
            </div>
          </article>
        </div>
      </section>

      <section class="pd-card pd-card-pad stack">
        <div class="row-between">
          <div>
            <h2 class="section-title">最近操作日志</h2>
            <p class="section-subtitle">记录触发来源、执行结果、输出与错误</p>
          </div>
          <n-button quaternary size="small" @click="router.push({ path: '/logs', query: { device_id: device.id } })">
            查看全部日志 →
          </n-button>
        </div>

        <div v-if="!detail?.recent_logs.length" class="empty-state">该设备还没有操作日志。</div>
        <div v-else class="recent-log-list">
          <article v-for="log in detail.recent_logs" :key="log.id" class="recent-log-card">
            <div class="row-between">
              <div class="row">
                <strong>{{ ACTION_LABELS[log.action] ?? log.action }}</strong>
                <status-tag :status="log.status" />
              </div>
              <span class="muted small-text">{{ formatDateTime(log.start_time) }}</span>
            </div>
            <div class="muted small-text">
              来源 {{ log.trigger_source }} · 日志 #{{ log.id }}
            </div>
            <div class="recent-log-result" :class="{ 'has-error': log.error }">
              {{ log.error || log.output || '—' }}
            </div>
          </article>
        </div>
      </section>
    </div>

    <action-config-modal
      v-if="device"
      v-model:show="actionModal.show"
      :device="device"
      :action-name="actionModal.actionName"
      :existing="actionModal.existing"
      :nodes="nodes"
      :secrets="secrets"
      :scripts-enabled="scriptsEnabled"
      @saved="loadDetail(false)"
    />

    <execute-action-modal
      v-if="device"
      v-model:show="executeDialog.show"
      :device="device"
      :action-name="executeDialog.actionName"
      :confirm-required="configuredAction(executeDialog.actionName)?.confirm_required ?? true"
      @executed="loadDetail(false)"
    />

    <probe-editor-modal
      v-model:show="probeModal.show"
      :device-id="deviceId"
      :existing="probeModal.existing"
      :secrets="secrets"
      :scripts-enabled="scriptsEnabled"
      @saved="loadDetail(false)"
    />
  </div>
</template>

<style scoped>
.section-nav {
  display: flex;
  gap: 6px;
  flex-wrap: wrap;
  position: sticky;
  top: 72px;
  z-index: 6;
  padding: 8px;
  border-radius: 12px;
  border: 1px solid var(--pd-border);
  background: color-mix(in srgb, var(--pd-bg) 88%, transparent);
  backdrop-filter: blur(12px);
}
.section-nav button {
  border: 0;
  background: transparent;
  color: var(--pd-muted);
  padding: 7px 13px;
  border-radius: 8px;
  font-size: 12px;
  font-weight: 650;
  cursor: pointer;
}
.section-nav button:hover {
  color: var(--pd-accent);
  background: var(--pd-accent-soft);
}
#sec-status, #sec-base, #sec-actions, #sec-probes {
  scroll-margin-top: 140px;
}

.back-link {
  margin-bottom: 10px;
  padding: 0;
  border: 0;
  color: var(--pd-accent);
  background: transparent;
  cursor: pointer;
  font-size: 12px;
  font-weight: 650;
}
.status-panel {
  display: grid;
  grid-template-columns: minmax(220px, 0.65fr) minmax(0, 1.35fr);
  gap: 16px;
}
.status-line {
  margin-top: 10px;
  display: flex;
  align-items: center;
  gap: 10px;
}
.detail-json {
  max-height: 180px;
}
.probe-status-panel {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 12px 14px;
  border: 1px solid var(--pd-border);
  border-radius: 11px;
  background: color-mix(in srgb, var(--pd-panel-solid) 65%, transparent);
  min-height: 74px;
  justify-content: center;
}
.probe-status-row {
  display: flex;
  align-items: center;
  gap: 9px;
  min-width: 0;
}
.probe-dot {
  width: 7px;
  height: 7px;
  flex: 0 0 7px;
  border-radius: 50%;
  background: #94a3b8;
}
.probe-dot.online,
.probe-dot.reachable {
  background: #10b981;
}
.probe-dot.offline {
  background: #94a3b8;
}
.probe-dot.sleeping {
  background: #f59e0b;
}
.probe-dot.error {
  background: #ef4444;
}
.probe-name {
  font-size: 13px;
  font-weight: 650;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.probe-state {
  font-size: 12px;
  font-weight: 650;
  color: var(--pd-muted);
}
.probe-state.online,
.probe-state.reachable {
  color: #059669;
}
.probe-state.error {
  color: var(--pd-danger);
}
.probe-state.sleeping {
  color: #d97706;
}
.probe-meta {
  margin-left: auto;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.action-grid {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 13px;
}
.action-card {
  position: relative;
  overflow: hidden;
  padding: 16px;
  border: 1px solid var(--pd-border);
  border-radius: 12px;
  display: flex;
  flex-direction: column;
  gap: 12px;
  background: color-mix(in srgb, var(--pd-panel-solid) 75%, transparent);
}
.action-card::before {
  content: '';
  position: absolute;
  inset: 0 auto 0 0;
  width: 3px;
  background: #94a3b8;
}
.action-card.tone-accent::before {
  background: var(--pd-accent);
}
.action-card.tone-warning::before {
  background: #d97706;
}
.action-card.tone-danger::before {
  background: var(--pd-danger);
}
.action-card strong {
  font-size: 14px;
}
.action-card p {
  margin: 4px 0 0;
  color: var(--pd-muted);
  font-size: 11px;
  line-height: 1.5;
}
.step-tags {
  display: flex;
  flex-wrap: wrap;
  gap: 5px;
}
.step-tags span {
  padding: 3px 7px;
  border-radius: 6px;
  color: var(--pd-accent);
  background: var(--pd-accent-soft);
  font-size: 10px;
  font-weight: 650;
}
.action-empty {
  min-height: 42px;
  color: var(--pd-muted);
  font-size: 11px;
  line-height: 1.55;
}
.action-buttons {
  margin-top: auto;
}
.probe-card-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(310px, 1fr));
  gap: 12px;
}
.probe-config-card {
  padding: 14px;
  border: 1px solid var(--pd-border);
  border-radius: 12px;
  background: color-mix(in srgb, var(--pd-panel-solid) 74%, transparent);
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.probe-result-box {
  padding: 8px 10px;
  border-radius: 8px;
  background: color-mix(in srgb, var(--pd-bg) 55%, transparent);
  display: flex;
  flex-direction: column;
  gap: 2px;
  font-size: 11px;
}
.probe-facts {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 7px;
}
.probe-facts > div {
  min-width: 0;
  padding: 7px 8px;
  border-radius: 8px;
  background: color-mix(in srgb, var(--pd-bg) 55%, transparent);
}
.probe-facts span,
.probe-facts strong {
  display: block;
}
.probe-facts span {
  margin-bottom: 2px;
  color: var(--pd-muted);
  font-size: 9px;
  font-weight: 700;
}
.probe-facts strong {
  overflow: hidden;
  text-overflow: ellipsis;
  font-size: 10px;
  white-space: nowrap;
}
.probe-card-footer {
  margin-top: auto;
  padding-top: 10px;
  border-top: 1px solid var(--pd-border);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-wrap: wrap;
}
.enabled-text {
  color: #10b981;
}
.recent-log-list {
  display: flex;
  flex-direction: column;
  gap: 9px;
}
.recent-log-card {
  padding: 11px 12px;
  border: 1px solid var(--pd-border);
  border-radius: 10px;
  background: color-mix(in srgb, var(--pd-panel-solid) 68%, transparent);
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.recent-log-result {
  overflow: hidden;
  color: var(--pd-muted);
  font-size: 12px;
  line-height: 1.5;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.recent-log-result.has-error {
  color: var(--pd-danger);
}
@media (max-width: 1120px) {
  .action-grid {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }
}
@media (max-width: 760px) {
  .status-panel,
  .action-grid,
  .probe-card-grid {
    grid-template-columns: 1fr;
  }
  .probe-facts {
    grid-template-columns: 1fr;
  }
  .recent-log-result {
    white-space: normal;
  }
}
</style>
