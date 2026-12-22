<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from 'vue'
import { useRouter } from 'vue-router'
import {
  NButton,
  NInput,
  NInputNumber,
  NModal,
  NSelect,
  NSkeleton,
  NSwitch,
  NTag,
  useDialog,
  useMessage,
} from 'naive-ui'
import { api } from '@/api/client'
import type { Device, DeviceAction, NodeView } from '@/api/types'
import ExecuteActionModal from '@/components/ExecuteActionModal.vue'
import StatusTag from '@/components/StatusTag.vue'
import { useAuthStore } from '@/stores/auth'
import { useRealtimeStore } from '@/stores/realtime'
import {
  ACTION_LABELS,
  ACTION_OPTIONS,
  DRIVER_LABELS,
  DRIVER_OPTIONS,
  FORM_FACTOR_LABELS,
  FORM_FACTOR_OPTIONS,
  STATUS_LABELS,
} from '@/utils/catalog'
import { formatTime } from '@/utils/format'

const router = useRouter()
const message = useMessage()
const dialog = useDialog()
const auth = useAuthStore()
const realtime = useRealtimeStore()

const loading = ref(true)
const devices = ref<Device[]>([])
const nodes = ref<NodeView[]>([])
const actionsByDevice = ref<Record<string, DeviceAction[]>>({})
const query = ref('')
const statusFilter = ref<string | null>(null)
const factorFilter = ref<string | null>(null)
const enablingId = ref<string | null>(null)

const createModal = ref(false)
const creating = ref(false)
const createForm = reactive({
  name: '',
  description: '',
  form_factor: 'desktop',
  sort_order: 100,
  tagsText: '',
  enabled: true,
  power_driver_type: 'local_gpio',
  power_node_id: null as string | null,
  power_channel: null as number | null,
  pulse_ms: 150,
  active_level: 0,
  force_off_ms: 5000,
})

const executeDialog = reactive({
  show: false,
  device: null as Device | null,
  actionName: '',
})

const statusOptions = Object.entries(STATUS_LABELS)
  .filter(([key]) => ['unknown', 'offline', 'reachable', 'online', 'sleeping', 'error', 'transitioning'].includes(key))
  .map(([value, label]) => ({ value, label }))

const filteredDevices = computed(() => {
  const needle = query.value.trim().toLowerCase()
  return devices.value
    .filter((device) => {
      if (needle) {
        const haystack = [
          device.name,
          device.description,
          ...device.tags,
          DRIVER_LABELS[device.power_driver_type] ?? '',
        ]
          .join(' ')
          .toLowerCase()
        if (!haystack.includes(needle)) return false
      }
      if (statusFilter.value && liveStatus(device) !== statusFilter.value) return false
      if (factorFilter.value && device.form_factor !== factorFilter.value) return false
      return true
    })
    .sort((left, right) => left.sort_order - right.sort_order || left.name.localeCompare(right.name))
})

const selectedNode = computed(() =>
  nodes.value.find((node) => node.id === createForm.power_node_id),
)
const channelOptions = computed(() =>
  (selectedNode.value?.channels ?? []).map((channel) => ({
    value: channel.channel,
    label: `CH${channel.channel} · ${channel.name || '继电器'} · GPIO${channel.gpio ?? '?'}`,
  })),
)
const nodeOptions = computed(() =>
  nodes.value.map((node) => ({
    value: node.id,
    label: `${node.name} · ${node.online ? '在线' : '离线'} · ${node.channels.length} 路`,
  })),
)

function liveStatus(device: Device) {
  return realtime.deviceStatuses[device.id]?.status ?? device.status
}

function configuredActions(deviceId: string) {
  return (actionsByDevice.value[deviceId] ?? []).filter((item) => item.enabled)
}

async function load(silent = false) {
  if (!silent) loading.value = true
  try {
    const [deviceResult, nodeResult] = await Promise.all([
      api.get<{ items: Device[]; total: number }>('/devices'),
      api.get<{ items: NodeView[]; total: number }>('/nodes'),
    ])
    devices.value = deviceResult.items
    nodes.value = nodeResult.items
    const entries = await Promise.all(
      deviceResult.items.map(async (device) => {
        try {
          const result = await api.get<{ items: DeviceAction[] }>(`/devices/${device.id}/actions`)
          return [device.id, result.items] as const
        } catch {
          return [device.id, []] as const
        }
      }),
    )
    actionsByDevice.value = Object.fromEntries(entries)
  } catch (error) {
    message.error(error instanceof Error ? error.message : '加载设备列表失败')
  } finally {
    loading.value = false
  }
}

function resetCreateForm() {
  createForm.name = ''
  createForm.description = ''
  createForm.form_factor = 'desktop'
  createForm.sort_order = (devices.value.reduce((max, item) => Math.max(max, item.sort_order), 0) || 0) + 10
  createForm.tagsText = ''
  createForm.enabled = true
  createForm.power_driver_type =
    nodes.value.some((node) => node.channels.length > 0) ? 'esp32c3_node' : 'local_gpio'
  createForm.pulse_ms = 150
  createForm.active_level = 0
  createForm.force_off_ms = 5000
  chooseDriver(createForm.power_driver_type)
}

function openCreate() {
  resetCreateForm()
  createModal.value = true
}

function chooseDriver(driver: string) {
  createForm.power_driver_type = driver
  if (driver === 'esp32c3_node') {
    const node = nodes.value.find((item) => item.enabled && item.channels.length > 0) ?? nodes.value.find((item) => item.channels.length > 0)
    createForm.power_node_id = node?.id ?? null
    createForm.power_channel = node?.channels[0]?.channel ?? null
  } else {
    createForm.power_node_id = null
    createForm.power_channel = null
  }
}

function chooseNode(nodeId: string) {
  createForm.power_node_id = nodeId
  const node = nodes.value.find((item) => item.id === nodeId)
  createForm.power_channel = node?.channels[0]?.channel ?? null
}

async function submitCreate() {
  if (!createForm.name.trim()) {
    message.warning('请填写设备名称')
    return
  }
  if (createForm.power_driver_type === 'esp32c3_node') {
    if (!createForm.power_node_id || createForm.power_channel === null) {
      message.warning('ESP32-C3 设备必须绑定节点和继电器通道')
      return
    }
  }
  if (createForm.force_off_ms < 4000 || createForm.force_off_ms > 6000) {
    message.warning('强制关机长按必须在 4000～6000 ms 之间')
    return
  }
  creating.value = true
  try {
    const payload: Record<string, unknown> = {
      name: createForm.name.trim(),
      description: createForm.description.trim(),
      form_factor: createForm.form_factor,
      enabled: createForm.enabled,
      sort_order: createForm.sort_order,
      tags: createForm.tagsText
        .split(/[,\s，]+/)
        .map((item) => item.trim())
        .filter(Boolean),
      power_driver_type: createForm.power_driver_type,
      pulse_ms: createForm.pulse_ms,
      active_level: createForm.active_level,
      force_off_ms: createForm.force_off_ms,
      status_aggregation: 'any_online',
      status_aggregation_config: { threshold: 0.8 },
    }
    if (createForm.power_driver_type === 'esp32c3_node') {
      payload.power_node_id = createForm.power_node_id
      payload.power_channel = createForm.power_channel
    }
    const created = await api.post<Device>('/devices', payload)
    message.success('设备已创建，继续配置动作与探测器')
    createModal.value = false
    await router.push(`/devices/${created.id}`)
  } catch (error) {
    message.error(error instanceof Error ? error.message : '创建设备失败')
  } finally {
    creating.value = false
  }
}

async function toggleEnabled(device: Device, enabled: boolean) {
  enablingId.value = device.id
  try {
    const updated = await api.post<Device>(`/devices/${device.id}/${enabled ? 'enable' : 'disable'}`)
    const index = devices.value.findIndex((item) => item.id === device.id)
    if (index >= 0) devices.value[index] = updated
    message.success(enabled ? '设备已启用' : '设备已禁用')
  } catch (error) {
    message.error(error instanceof Error ? error.message : '更新设备状态失败')
  } finally {
    enablingId.value = null
  }
}

function removeDevice(device: Device) {
  dialog.warning({
    title: '删除设备',
    content: `确认删除“${device.name}”？其动作配置、探测器和历史日志关联将被删除或解除。`,
    positiveText: '确认删除',
    negativeText: '取消',
    onPositiveClick: async () => {
      try {
        await api.delete(`/devices/${device.id}`)
        devices.value = devices.value.filter((item) => item.id !== device.id)
        message.success('设备已删除')
      } catch (error) {
        message.error(error instanceof Error ? error.message : '删除设备失败')
      }
    },
  })
}

function openExecute(device: Device, actionName: string) {
  executeDialog.device = device
  executeDialog.actionName = actionName
  executeDialog.show = true
}

function quickActionType(actionName: string) {
  if (actionName === 'force_power_off') return 'error'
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
        <h1 class="page-title">设备管理</h1>
        <p class="page-subtitle">每台设备的动作、探测器与执行驱动都可以独立配置</p>
      </div>
      <n-button v-if="auth.isAdmin" type="primary" @click="openCreate">＋ 新增设备</n-button>
    </header>

    <section class="pd-card pd-card-pad stack">
      <div class="toolbar">
        <div class="filters">
          <n-input
            v-model:value="query"
            clearable
            placeholder="搜索名称、描述、标签或驱动"
            style="width: min(330px, 100%)"
          />
          <n-select
            v-model:value="statusFilter"
            clearable
            placeholder="实时状态"
            :options="statusOptions"
            style="width: 140px"
          />
          <n-select
            v-model:value="factorFilter"
            clearable
            placeholder="设备类型"
            :options="FORM_FACTOR_OPTIONS"
            style="width: 130px"
          />
        </div>
        <div class="muted small-text">
          显示 {{ filteredDevices.length }} / {{ devices.length }} 台设备
        </div>
      </div>

      <div v-if="loading" class="stack">
        <n-skeleton text :repeat="7" />
      </div>
      <div v-else-if="filteredDevices.length === 0" class="empty-state">
        {{ devices.length ? '没有符合筛选条件的设备。' : '尚未添加设备。点击右上角“新增设备”开始。' }}
      </div>
      <div v-else class="device-card-grid">
        <article
          v-for="device in filteredDevices"
          :key="device.id"
          class="device-card"
          :class="{ disabled: !device.enabled }"
        >
          <div class="row-between device-head">
            <div>
              <button class="name-link" type="button" @click="router.push(`/devices/${device.id}`)">
                {{ device.name }}
              </button>
              <div class="muted small-text">
                {{ FORM_FACTOR_LABELS[device.form_factor] ?? device.form_factor }}
              </div>
            </div>
            <status-tag :status="liveStatus(device)" />
          </div>

          <div v-if="device.tags.length" class="tag-list">
            <n-tag v-for="tag in device.tags.slice(0, 4)" :key="tag" size="tiny" :bordered="false">
              {{ tag }}
            </n-tag>
            <span v-if="device.tags.length > 4" class="muted small-text">+{{ device.tags.length - 4 }}</span>
          </div>
          <p v-else class="device-description muted small-text">
            {{ device.description || '暂无描述' }}
          </p>

          <div class="device-meta-grid">
            <div>
              <span>执行方式</span>
              <strong>{{ DRIVER_LABELS[device.power_driver_type] ?? device.power_driver_type }}</strong>
              <small v-if="device.power_driver_type === 'esp32c3_node'" class="mono">
                {{ nodes.find((node) => node.id === device.power_node_id)?.name ?? device.power_node_id }} · CH{{ device.power_channel }}
              </small>
            </div>
            <div>
              <span>最后检测</span>
              <strong>{{ formatTime(device.last_status_at) }}</strong>
              <small v-if="device.last_online_at">
                最近在线 {{ formatTime(device.last_online_at) }}
              </small>
            </div>
          </div>

          <div class="device-actions-block">
            <div class="device-card-label">快捷动作</div>
            <div v-if="configuredActions(device.id).length" class="quick-actions">
              <button
                v-for="item in configuredActions(device.id).filter((action) => action.action !== 'force_power_off' || auth.isAdmin)"
                :key="item.action"
                type="button"
                class="mini-action"
                :class="quickActionType(item.action)"
                :disabled="!device.enabled"
                @click="openExecute(device, item.action)"
              >
                {{ ACTION_LABELS[item.action] ?? item.action }}
              </button>
            </div>
            <span v-else class="muted small-text">尚未配置动作</span>
          </div>

          <div class="device-footer">
            <label class="row small-text">
              <n-switch
                :value="device.enabled"
                :loading="enablingId === device.id"
                :disabled="!auth.isAdmin"
                @update:value="(value: boolean) => toggleEnabled(device, value)"
              />
              <span :class="device.enabled ? 'ok-text' : 'muted'">{{ device.enabled ? '已启用' : '已禁用' }}</span>
            </label>
            <div class="row gap-sm">
              <n-button size="tiny" secondary @click="router.push(`/devices/${device.id}`)">
                {{ auth.isAdmin ? '配置' : '详情' }}
              </n-button>
              <n-button v-if="auth.isAdmin" size="tiny" quaternary type="error" @click="removeDevice(device)">
                删除
              </n-button>
            </div>
          </div>
        </article>
      </div>
    </section>

    <n-modal
      v-model:show="createModal"
      preset="card"
      title="新增设备"
      style="width: min(680px, 96vw)"
      :mask-closable="false"
    >
      <div class="stack">
        <div class="form-grid">
          <label class="field">
            <span>设备名称 *</span>
            <n-input v-model:value="createForm.name" placeholder="例如：书房台式机" />
          </label>
          <label class="field">
            <span>设备类型</span>
            <n-select v-model:value="createForm.form_factor" :options="FORM_FACTOR_OPTIONS" />
          </label>
          <label class="field span-2">
            <span>描述</span>
            <n-input v-model:value="createForm.description" placeholder="位置、用途或负责人" />
          </label>
          <label class="field">
            <span>默认执行方式</span>
            <n-select
              :value="createForm.power_driver_type"
              :options="DRIVER_OPTIONS"
              @update:value="chooseDriver"
            />
          </label>
          <label class="field">
            <span>排序值</span>
            <n-input-number v-model:value="createForm.sort_order" :min="0" :max="100000" />
          </label>
          <template v-if="createForm.power_driver_type === 'esp32c3_node'">
            <label class="field">
              <span>ESP32-C3 节点 *</span>
              <n-select
                :value="createForm.power_node_id"
                :options="nodeOptions"
                placeholder="选择节点"
                @update:value="chooseNode"
              />
            </label>
            <label class="field">
              <span>继电器通道 *</span>
              <n-select
                v-model:value="createForm.power_channel"
                :options="channelOptions"
                :disabled="!selectedNode"
                placeholder="选择通道"
              />
            </label>
          </template>
          <label class="field span-2">
            <span>标签（逗号或空格分隔）</span>
            <n-input v-model:value="createForm.tagsText" placeholder="机房, 日常, 工位A" />
          </label>
          <label class="field">
            <span>默认短脉冲 (ms)</span>
            <n-input-number v-model:value="createForm.pulse_ms" :min="10" :max="1000" />
          </label>
          <label class="field">
            <span>强制关机长按 (ms)</span>
            <n-input-number v-model:value="createForm.force_off_ms" :min="4000" :max="6000" :step="100" />
          </label>
        </div>
        <div class="muted small-text">
          创建后进入设备配置页，可分别配置开机、正常关机、重启、强制关机和硬件复位的独立步骤与探测器。
        </div>
      </div>
      <template #footer>
        <div class="row row-end">
          <n-button @click="createModal = false">取消</n-button>
          <n-button type="primary" :loading="creating" @click="submitCreate">创建并继续配置</n-button>
        </div>
      </template>
    </n-modal>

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
.filters {
  display: flex;
  gap: 10px;
  align-items: center;
  flex-wrap: wrap;
  flex: 1;
}
.device-card-grid {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: 16px;
}
.device-card {
  position: relative;
  overflow: hidden;
  padding: 18px;
  border: 1px solid var(--pd-border);
  border-radius: 15px;
  background:
    linear-gradient(
      155deg,
      color-mix(in srgb, var(--pd-panel-solid) 96%, transparent),
      color-mix(in srgb, var(--pd-panel-solid) 66%, transparent)
    );
  box-shadow: 0 6px 20px rgba(15, 23, 42, 0.045);
  display: flex;
  flex-direction: column;
  gap: 13px;
  transition: transform 0.18s ease, border-color 0.18s ease, box-shadow 0.18s ease;
}
.device-card::before {
  content: '';
  position: absolute;
  inset: 0 0 auto;
  height: 3px;
  background: linear-gradient(90deg, var(--pd-accent), #38bdf8);
}
.device-card:hover {
  transform: translateY(-2px);
  border-color: color-mix(in srgb, var(--pd-accent) 34%, var(--pd-border));
  box-shadow: 0 12px 28px rgba(15, 23, 42, 0.08);
}
.device-card.disabled {
  opacity: 0.72;
}
.device-card.disabled::before {
  background: #94a3b8;
}
.device-head {
  align-items: flex-start;
}
.device-head > div:first-child {
  min-width: 0;
  flex: 1;
}
.tag-list {
  display: flex;
  align-items: center;
  gap: 5px;
  flex-wrap: wrap;
}
.device-description {
  min-height: 18px;
  margin: 0;
}
.device-meta-grid {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 8px;
}
.device-meta-grid > div {
  min-width: 0;
  padding: 10px 11px;
  border: 1px solid color-mix(in srgb, var(--pd-border) 70%, transparent);
  border-radius: 9px;
  background: color-mix(in srgb, var(--pd-bg) 62%, transparent);
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.device-meta-grid span,
.device-meta-grid strong,
.device-meta-grid small {
  display: block;
  overflow: hidden;
  text-overflow: ellipsis;
}
.device-meta-grid span,
.device-card-label {
  color: var(--pd-muted);
  font-size: 9px;
  font-weight: 750;
  letter-spacing: 0.04em;
  text-transform: uppercase;
}
.device-meta-grid strong {
  font-size: 12px;
}
.device-meta-grid small {
  color: var(--pd-muted);
  font-size: 10px;
}
.device-actions-block {
  padding: 10px 11px;
  border-radius: 10px;
  background: color-mix(in srgb, var(--pd-bg) 42%, transparent);
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.device-footer {
  margin-top: auto;
  padding-top: 13px;
  border-top: 1px solid var(--pd-border);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-wrap: wrap;
}
.ok-text {
  color: #10b981;
}
.name-link {
  padding: 0;
  border: 0;
  color: var(--pd-text);
  background: transparent;
  cursor: pointer;
  font-size: 15px;
  font-weight: 760;
  line-height: 1.35;
  text-align: left;
  overflow-wrap: anywhere;
}
.name-link:hover {
  color: var(--pd-accent);
}
.quick-actions {
  display: flex;
  gap: 6px;
  flex-wrap: wrap;
}
.mini-action {
  min-height: 28px;
  padding: 4px 10px;
  border: 1px solid var(--pd-border);
  border-radius: 999px;
  color: var(--pd-text);
  background: color-mix(in srgb, var(--pd-panel-solid) 72%, transparent);
  cursor: pointer;
  font-size: 11px;
  font-weight: 650;
  white-space: nowrap;
  transition: background 0.15s ease, border-color 0.15s ease, transform 0.15s ease;
}
.mini-action:hover:not(:disabled) {
  border-color: var(--pd-accent);
  background: var(--pd-accent-soft);
  transform: translateY(-1px);
}
.mini-action.primary {
  border-color: color-mix(in srgb, var(--pd-accent) 35%, var(--pd-border));
  color: var(--pd-accent);
  background: var(--pd-accent-soft);
}
.mini-action.error {
  border-color: color-mix(in srgb, var(--pd-danger) 32%, var(--pd-border));
  color: var(--pd-danger);
  background: color-mix(in srgb, var(--pd-danger) 7%, transparent);
}
.mini-action:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}
@media (max-width: 1280px) {
  .device-card-grid {
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 14px;
  }
}
@media (max-width: 900px) {
  .device-card-grid {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }
  .device-card {
    padding: 16px;
  }
}
@media (max-width: 620px) {
  .device-card-grid {
    grid-template-columns: 1fr;
    gap: 12px;
  }
  .device-card {
    padding: 16px 15px 15px;
    border-radius: 14px;
  }
  .device-card:hover {
    transform: none;
  }
  .device-actions-block {
    padding: 9px 10px;
  }
  .mini-action {
    min-height: 34px;
    padding: 6px 12px;
  }
  .device-footer {
    align-items: flex-start;
  }
}
@media (max-width: 360px) {
  .device-meta-grid {
    grid-template-columns: 1fr;
  }
}
</style>
