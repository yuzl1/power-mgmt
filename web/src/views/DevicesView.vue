<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import {
  NButton,
  NInput,
  NInputNumber,
  NModal,
  NSelect,
  NSkeleton,
  NSwitch,
  useDialog,
  useMessage,
} from 'naive-ui'
import { api } from '@/api/client'
import type { Device, DeviceAction, NodeView } from '@/api/types'
import ServerGpioField from '@/components/ServerGpioField.vue'
import StatusTag from '@/components/StatusTag.vue'
import { useAuthStore } from '@/stores/auth'
import { useRealtimeStore } from '@/stores/realtime'
import {
  DRIVER_LABELS,
  DRIVER_OPTIONS,
  FORM_FACTOR_LABELS,
  FORM_FACTOR_OPTIONS,
  STATUS_LABELS,
} from '@/utils/catalog'
import { formatTime } from '@/utils/format'

const route = useRoute()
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
  power_gpio: null as number | null,
  power_local_gpiochip: null as string | null,
  power_local_line: null as number | null,
  pulse_ms: 150,
  active_level: 0,
  force_off_ms: 5000,
})

const statusOptions = Object.entries(STATUS_LABELS)
  .filter(([key]) =>
    ['unknown', 'offline', 'reachable', 'online', 'sleeping', 'error', 'transitioning'].includes(key),
  )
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
const gpioReportAvailable = computed(() => (selectedNode.value?.gpios?.length ?? 0) > 0)

function deviceUsingChannel(nodeId: string, channel: number) {
  return devices.value.find(
    (device) =>
      (device.power_driver_type === 'esp32c3_node' &&
        device.power_node_id === nodeId &&
        device.power_channel === channel) ||
      (device.reset_driver_type === 'esp32c3_node' &&
        device.reset_node_id === nodeId &&
        device.reset_channel === channel),
  )
}

const gpioOptions = computed(() => {
  const node = selectedNode.value
  if (!node) return []
  return (node.gpios ?? []).map((gpio) => {
    const channel = gpio.channel ?? null
    const bound = channel === null ? undefined : deviceUsingChannel(node.id, channel)
    const disabled = !gpio.usable || gpio.reserved || Boolean(bound)
    let suffix: string
    if (!gpio.usable || gpio.reserved) {
      suffix = '保留引脚'
    } else if (bound) {
      suffix = `已用于「${bound.name}」`
    } else if (channel !== null) {
      suffix = `CH${channel} · 空闲`
    } else {
      suffix = '可用'
    }
    return {
      value: gpio.gpio,
      label: `GPIO${gpio.gpio} · ${suffix}`,
      disabled,
    }
  })
})

function firstFreeGpio(node: NodeView | undefined) {
  if (!node) return null
  const free = (node.gpios ?? []).find(
    (gpio) =>
      gpio.usable &&
      !gpio.reserved &&
      (gpio.channel === null ||
        gpio.channel === undefined ||
        !deviceUsingChannel(node.id, gpio.channel)),
  )
  return free?.gpio ?? null
}
const nodeOptions = computed(() =>
  nodes.value.map((node) => ({
    value: node.id,
    label: `${node.name} · ${node.online ? '在线' : '离线'} · ${node.channels.length} 路`,
  })),
)

function liveStatus(device: Device) {
  return realtime.deviceStatuses[device.id]?.status ?? device.status
}

function driverText(device: Device) {
  const driver = DRIVER_LABELS[device.power_driver_type] ?? device.power_driver_type
  if (device.power_driver_type === 'esp32c3_node') {
    const node = nodes.value.find((item) => item.id === device.power_node_id)
    return `${node?.name ?? '未绑定节点'} · CH${device.power_channel ?? '?'}`
  }
  return driver
}

function actionCount(deviceId: string) {
  return (actionsByDevice.value[deviceId] ?? []).filter((item) => item.enabled).length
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
  createForm.power_driver_type = nodes.value.some((node) => node.channels.length > 0)
    ? 'esp32c3_node'
    : 'local_gpio'
  createForm.power_node_id = null
  createForm.power_channel = null
  createForm.power_gpio = null
  createForm.power_local_gpiochip = null
  createForm.power_local_line = null
  createForm.pulse_ms = 150
  createForm.active_level = 0
  createForm.force_off_ms = 5000
  chooseDriver(createForm.power_driver_type)
}

function openCreate() {
  resetCreateForm()
  createModal.value = true
}

function applyNodeSelection(node: NodeView | undefined) {
  if (!node) {
    createForm.power_channel = null
    createForm.power_gpio = null
    return
  }
  if ((node.gpios?.length ?? 0) > 0) {
    createForm.power_gpio = firstFreeGpio(node)
    createForm.power_channel = null
  } else {
    createForm.power_gpio = null
    createForm.power_channel = node.channels[0]?.channel ?? null
  }
}

function chooseLocalPin(value: { gpiochip: string; line: number } | null) {
  createForm.power_local_gpiochip = value?.gpiochip ?? null
  createForm.power_local_line = value?.line ?? null
}

function chooseDriver(driver: string) {
  createForm.power_driver_type = driver
  if (driver !== 'local_gpio') {
    createForm.power_local_gpiochip = null
    createForm.power_local_line = null
  }
  if (driver === 'esp32c3_node') {
    const node =
      nodes.value.find((item) => item.enabled && item.channels.length > 0) ??
      nodes.value.find((item) => item.channels.length > 0)
    createForm.power_node_id = node?.id ?? null
    applyNodeSelection(node)
  } else {
    createForm.power_node_id = null
    createForm.power_channel = null
    createForm.power_gpio = null
  }
}

function chooseNode(nodeId: string) {
  createForm.power_node_id = nodeId
  applyNodeSelection(nodes.value.find((item) => item.id === nodeId))
}

async function submitCreate() {
  if (!createForm.name.trim()) {
    message.warning('请填写设备名称')
    return
  }
  if (createForm.power_driver_type === 'esp32c3_node') {
    if (!createForm.power_node_id) {
      message.warning('请选择 ESP32-C3 节点')
      return
    }
    if (gpioReportAvailable.value && createForm.power_gpio === null) {
      message.warning('请选择一路继电器 GPIO')
      return
    }
    if (!gpioReportAvailable.value && createForm.power_channel === null) {
      message.warning('该节点还没有可用通道，请先在节点管理中编辑通道')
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
      if (gpioReportAvailable.value) {
        payload.power_gpio = createForm.power_gpio
      } else {
        payload.power_channel = createForm.power_channel
      }
    } else if (createForm.power_driver_type === 'local_gpio') {
      if (createForm.power_local_gpiochip && createForm.power_local_line !== null) {
        payload.power_local_gpiochip = createForm.power_local_gpiochip
        payload.power_local_line = createForm.power_local_line
      }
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

watch(
  () => realtime.resyncVersion,
  () => {
    void load(true)
  },
)

watch(
  () => route.query.create,
  (value) => {
    if (value === '1' && auth.isAdmin) {
      openCreate()
      void router.replace({ path: '/devices' })
    }
  },
)

onMounted(() => {
  void load()
  if (route.query.create === '1' && auth.isAdmin) {
    openCreate()
    void router.replace({ path: '/devices' })
  }
})
</script>

<template>
  <div class="page">
    <header class="page-header">
      <div>
        <h1 class="page-title">设备管理</h1>
        <p class="page-subtitle">日常开关机请到控制台；这里用于维护设备绑定与动作配置</p>
      </div>
      <div class="row">
        <n-button secondary @click="router.push('/')">返回控制台</n-button>
        <n-button v-if="auth.isAdmin" type="primary" @click="openCreate">＋ 新增设备</n-button>
      </div>
    </header>

    <section class="pd-card list-card">
      <div class="toolbar">
        <div class="filters">
          <n-input
            v-model:value="query"
            clearable
            placeholder="搜索名称、描述、标签或驱动"
            style="width: min(320px, 100%)"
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
        <div class="muted small-text">共 {{ filteredDevices.length }} 台</div>
      </div>

      <div v-if="loading" class="pd-card-pad"><n-skeleton text :repeat="6" /></div>
      <div v-else-if="filteredDevices.length === 0" class="empty-state">
        {{ devices.length ? '没有符合筛选条件的设备。' : '尚未添加设备。点击右上角“新增设备”开始。' }}
      </div>
      <div v-else class="device-rows">
        <div class="row-head">
          <span>设备</span>
          <span>执行方式</span>
          <span>状态</span>
          <span>动作</span>
          <span>最后检测</span>
          <span class="row-ops">操作</span>
        </div>
        <div
          v-for="device in filteredDevices"
          :key="device.id"
          class="device-row"
          :class="{ disabled: !device.enabled }"
        >
          <div class="cell-device">
            <button class="name-link" type="button" @click="router.push(`/devices/${device.id}`)">
              {{ device.name }}
            </button>
            <span class="muted small-text">
              {{ FORM_FACTOR_LABELS[device.form_factor] ?? device.form_factor }}
              <template v-if="device.description"> · {{ device.description }}</template>
            </span>
          </div>
          <div class="cell muted small-text">{{ driverText(device) }}</div>
          <div class="cell"><status-tag :status="liveStatus(device)" /></div>
          <div class="cell muted small-text">
            {{ actionCount(device.id) ? `${actionCount(device.id)} 个动作` : '未配置' }}
          </div>
          <div class="cell muted small-text">{{ formatTime(device.last_status_at) }}</div>
          <div class="cell row-ops">
            <n-switch
              :value="device.enabled"
              size="small"
              :loading="enablingId === device.id"
              :disabled="!auth.isAdmin"
              @update:value="(value: boolean) => toggleEnabled(device, value)"
            />
            <n-button size="tiny" secondary @click="router.push(`/devices/${device.id}`)">
              {{ auth.isAdmin ? '配置' : '详情' }}
            </n-button>
            <n-button
              v-if="auth.isAdmin"
              size="tiny"
              quaternary
              type="error"
              @click="removeDevice(device)"
            >
              删除
            </n-button>
          </div>
        </div>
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
            <label v-if="gpioReportAvailable" class="field">
              <span>继电器 GPIO *</span>
              <n-select
                v-model:value="createForm.power_gpio"
                :options="gpioOptions"
                :disabled="!selectedNode"
                placeholder="选择 GPIO"
              />
              <span class="field-hint">
                选项来自节点自报的可用 GPIO。没接通道的 GPIO 会自动分配一路通道并下发到节点；
                已绑定设备的 GPIO 不可重复选择。接继电器前请断电并用万用表确认接线。
              </span>
            </label>
            <label v-else class="field">
              <span>继电器通道 *</span>
              <n-select
                v-model:value="createForm.power_channel"
                :options="channelOptions"
                :disabled="!selectedNode"
                placeholder="选择通道"
              />
              <span class="field-hint">
                <template v-if="selectedNode && selectedNode.channels.length">
                  该节点固件还没有上报 GPIO 列表（需要 2.1.0 及以上），暂按通道选择。
                  也可以在
                  <router-link to="/nodes" class="inline-link">节点管理</router-link>
                  中 OTA 升级固件后改用 GPIO 选择。
                </template>
                <template v-else-if="selectedNode">
                  该节点还没有继电器通道，先去
                  <router-link to="/nodes" class="inline-link">节点管理 → 编辑通道</router-link>
                  添加。
                </template>
                <template v-else>先选节点，再选它的一路继电器通道。</template>
              </span>
            </label>
          </template>
          <div v-else-if="createForm.power_driver_type === 'local_gpio'" class="span-2">
            <server-gpio-field
              :gpiochip="createForm.power_local_gpiochip"
              :line="createForm.power_local_line"
              label="服务端 GPIO 引脚（可选）"
              @change="chooseLocalPin"
            />
          </div>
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
  </div>
</template>

<style scoped>
.list-card {
  padding: 16px 18px 8px;
}
.filters {
  display: flex;
  gap: 10px;
  align-items: center;
  flex-wrap: wrap;
  flex: 1;
}
.device-rows {
  margin-top: 14px;
}
.row-head,
.device-row {
  display: grid;
  grid-template-columns: minmax(180px, 1.5fr) minmax(140px, 1.1fr) 100px 92px 130px minmax(190px, auto);
  gap: 14px;
  align-items: center;
  padding: 12px 6px;
}
.row-head {
  padding-top: 6px;
  padding-bottom: 8px;
  border-bottom: 1px solid var(--pd-border);
  color: var(--pd-muted);
  font-size: 11px;
  font-weight: 700;
  letter-spacing: 0.03em;
}
.device-row {
  border-bottom: 1px solid var(--pd-border);
  transition: background 0.14s ease;
}
.device-row:last-child {
  border-bottom: 0;
}
.device-row:hover {
  background: color-mix(in srgb, var(--pd-accent-soft) 55%, transparent);
}
.device-row.disabled {
  opacity: 0.66;
}
.cell {
  min-width: 0;
}
.cell-device {
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.cell-device .small-text {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.name-link {
  padding: 0;
  border: 0;
  background: transparent;
  color: var(--pd-text);
  font-size: 14px;
  font-weight: 700;
  text-align: left;
  cursor: pointer;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.name-link:hover {
  color: var(--pd-accent);
}
.row-ops {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  gap: 8px;
}
.row-head .row-ops {
  font-weight: 700;
}
@media (max-width: 1080px) {
  .row-head {
    display: none;
  }
  .device-row {
    grid-template-columns: 1fr auto;
    grid-template-areas:
      'device status'
      'driver driver'
      'meta meta'
      'ops ops';
    gap: 6px 10px;
    padding: 14px 4px;
  }
  .cell-device {
    grid-area: device;
  }
  .device-row .cell:nth-child(2) {
    grid-area: driver;
  }
  .device-row .cell:nth-child(3) {
    grid-area: status;
    justify-self: end;
  }
  .device-row .cell:nth-child(4) {
    grid-area: meta;
    display: none;
  }
  .device-row .cell:nth-child(5) {
    display: none;
  }
  .row-ops {
    grid-area: ops;
    justify-content: flex-start;
    padding-top: 4px;
  }
}
@media (max-width: 620px) {
  .list-card {
    padding: 14px 14px 6px;
  }
  .row-ops {
    flex-wrap: wrap;
  }
}
.field-hint {
  font-size: 11px;
  font-weight: 400;
  line-height: 1.55;
}
.inline-link {
  color: var(--pd-accent);
  text-decoration: none;
  font-weight: 650;
  white-space: nowrap;
}
.inline-link:hover {
  text-decoration: underline;
}
</style>
