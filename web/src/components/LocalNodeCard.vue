<script setup lang="ts">
import { computed, ref } from 'vue'
import { NAlert, NButton, NSkeleton, NTag } from 'naive-ui'
import type { TopologyAssignment, TopologyResponse } from '@/api/types'
import { ACTION_LABELS } from '@/utils/catalog'
import { formatTime } from '@/utils/format'

interface LocalGpioChannel {
  key: string
  labels: string[]
  physicalPins: number[]
  gpiochip: string
  line: number
  kind: string
  function: string
  verified: boolean
  chipLabel: string | null
  assignments: TopologyAssignment[]
  unmapped: boolean
}

const props = withDefaults(
  defineProps<{
    topology: TopologyResponse | null
    loading?: boolean
    error?: string
  }>(),
  {
    loading: false,
    error: '',
  },
)

const emit = defineEmits<{
  refresh: []
}>()

const expanded = ref(false)

function normalizeChip(value: string) {
  return value.trim().replace(/^\/dev\//, '')
}

function assignmentKey(item: TopologyAssignment) {
  return `${item.device_id ?? item.device_name}|${item.action}`
}

function mergeAssignments(
  current: TopologyAssignment[],
  incoming: TopologyAssignment[],
) {
  const seen = new Set(current.map(assignmentKey))
  for (const item of incoming) {
    const key = assignmentKey(item)
    if (!seen.has(key)) {
      current.push(item)
      seen.add(key)
    }
  }
  return current
}

function channelChipIndex(chip: string) {
  const match = /gpiochip(\d+)/.exec(chip)
  return match ? Number(match[1]) : 999
}

const channels = computed<LocalGpioChannel[]>(() => {
  const server = props.topology?.server
  if (!server) return []

  const channelMap = new Map<string, LocalGpioChannel>()

  for (const pin of server.pins) {
    if (!pin.gpiochip || pin.line === null || pin.line === undefined) continue
    const gpiochip = normalizeChip(pin.gpiochip)
    const key = `${gpiochip}:${pin.line}`
    const existing = channelMap.get(key)
    if (existing) {
      if (pin.label && !existing.labels.includes(pin.label)) {
        existing.labels.push(pin.label)
      }
      if (pin.pin !== null && !existing.physicalPins.includes(pin.pin)) {
        existing.physicalPins.push(pin.pin)
      }
      if (pin.kind === 'gpio') existing.kind = 'gpio'
      if (
        pin.function &&
        !existing.function.split('；').includes(pin.function)
      ) {
        existing.function = existing.function
          ? `${existing.function}；${pin.function}`
          : pin.function
      }
      existing.verified ||= Boolean(pin.line_verified)
      existing.chipLabel ||= pin.chip_label ?? null
      mergeAssignments(existing.assignments, pin.assignments)
      continue
    }

    channelMap.set(key, {
      key,
      labels: pin.label ? [pin.label] : [],
      physicalPins: pin.pin !== null ? [pin.pin] : [],
      gpiochip,
      line: pin.line,
      kind: pin.kind,
      function: pin.function,
      verified: Boolean(pin.line_verified),
      chipLabel: pin.chip_label ?? null,
      assignments: mergeAssignments([], pin.assignments),
      unmapped: false,
    })
  }

  for (const item of server.unmapped_local_gpios ?? []) {
    const gpiochip = normalizeChip(item.gpiochip)
    if (!gpiochip || item.line === null || item.line === undefined) continue
    const key = `${gpiochip}:${item.line}`
    const assignment: TopologyAssignment = {
      device_id: item.device_id,
      device_name: item.device_name,
      action: item.action,
    }
    const existing = channelMap.get(key)
    if (existing) {
      mergeAssignments(existing.assignments, [assignment])
      continue
    }
    channelMap.set(key, {
      key,
      labels: ['未映射 GPIO'],
      physicalPins: [],
      gpiochip,
      line: item.line,
      kind: 'unmapped',
      function: '已绑定设备动作，但不在 RV06 30-pin 模板中',
      verified: false,
      chipLabel: null,
      assignments: [assignment],
      unmapped: true,
    })
  }

  return [...channelMap.values()]
    .map((channel) => ({
      ...channel,
      labels: [...channel.labels],
      physicalPins: [...channel.physicalPins].sort((left, right) => left - right),
      assignments: channel.assignments.map((item) => ({ ...item })),
    }))
    .sort(
      (left, right) =>
        channelChipIndex(left.gpiochip) - channelChipIndex(right.gpiochip) ||
        left.gpiochip.localeCompare(right.gpiochip) ||
        left.line - right.line,
    )
})

const occupiedChannels = computed(() =>
  channels.value.filter((channel) => channel.assignments.length > 0),
)
const freeCount = computed(
  () =>
    channels.value.filter(
      (channel) =>
        channel.assignments.length === 0 && channel.kind !== 'reserved',
    ).length,
)
const verifiedCount = computed(
  () => channels.value.filter((channel) => channel.verified).length,
)

function channelLabel(channel: LocalGpioChannel) {
  return channel.labels.join(' / ') || `GPIO line ${channel.line}`
}

function pinSummary(channel: LocalGpioChannel) {
  if (!channel.physicalPins.length) return '未映射排针'
  return `排针 ${channel.physicalPins.join(' / ')}`
}

function channelStatusLabel(channel: LocalGpioChannel) {
  if (channel.assignments.length > 0) return '已占用'
  if (channel.kind === 'reserved') return '保留'
  if (channel.kind === 'function') return '功能复用'
  return '空闲'
}

function channelStatusType(
  channel: LocalGpioChannel,
): 'warning' | 'error' | 'info' | 'default' {
  if (channel.assignments.length > 0) return 'warning'
  if (channel.kind === 'reserved') return 'error'
  if (channel.kind === 'function') return 'info'
  return 'default'
}

function actionLabel(action: string) {
  if (action === 'legacy_power') return '旧版电源驱动'
  if (action === 'unassigned') return '未绑定设备'
  return ACTION_LABELS[action] ?? action
}

function assignmentLabel(item: TopologyAssignment) {
  if (item.action === 'unassigned') return item.device_name || '未绑定设备'
  return `${item.device_name} · ${actionLabel(item.action)}`
}
</script>

<template>
  <article class="local-node-card">
    <div v-if="loading && !topology" class="stack">
      <n-skeleton text :repeat="2" />
    </div>

    <template v-else>
      <div class="local-node-head">
        <div class="local-node-title">
          <div class="row">
            <span class="local-node-dot" />
            <strong>鲁班猫 RV1106 本机节点</strong>
            <n-tag size="small" type="success" :bordered="false">在线</n-tag>
            <n-tag size="small" type="info" :bordered="false">内置</n-tag>
          </div>
          <div v-if="topology" class="muted small-text">
            {{ topology.server.hostname }} · {{ topology.server.board }} · 采样
            {{ formatTime(topology.generated_at) }}
          </div>
          <div v-else class="muted small-text">正在读取本机 GPIO 与设备绑定关系</div>
        </div>
        <div class="row local-node-actions">
          <n-button size="tiny" secondary :loading="loading" @click="emit('refresh')">
            刷新 GPIO
          </n-button>
          <router-link to="/topology" class="local-topology-link">完整拓扑 →</router-link>
        </div>
      </div>

      <n-alert v-if="error" type="warning" :show-icon="false">
        本机 GPIO 加载失败：{{ error }}
      </n-alert>

      <template v-else-if="topology">
        <div class="local-node-summary">
          <div class="local-node-stat">
            <span>本地 GPIO</span>
            <strong>{{ channels.length }}</strong>
          </div>
          <div class="local-node-stat occupied">
            <span>已占用</span>
            <strong>{{ occupiedChannels.length }}</strong>
          </div>
          <div class="local-node-stat">
            <span>空闲</span>
            <strong>{{ freeCount }}</strong>
          </div>
          <div class="local-node-stat">
            <span>内核校验</span>
            <strong>{{ verifiedCount }} / {{ channels.length }}</strong>
          </div>
        </div>

        <div class="muted small-text local-node-note">
          “已占用”表示已有设备动作绑定该 GPIO，不代表当前输出电平；绑定前请在
          <code>gpioinfo</code> 中确认 line 未被其他进程占用。
        </div>

        <div v-if="expanded" class="local-gpio-grid">
          <article
            v-for="channel in channels"
            :key="channel.key"
            class="local-gpio-item"
            :class="{ occupied: channel.assignments.length > 0 }"
          >
            <div class="row-between">
              <strong class="local-gpio-name">{{ channelLabel(channel) }}</strong>
              <n-tag
                size="tiny"
                :type="channelStatusType(channel)"
                :bordered="false"
              >
                {{ channelStatusLabel(channel) }}
              </n-tag>
            </div>
            <div class="local-gpio-meta mono">
              {{ channel.gpiochip }} line {{ channel.line }} · {{ pinSummary(channel) }}
            </div>
            <div class="local-gpio-verification">
              <n-tag
                size="tiny"
                :type="channel.verified ? 'success' : 'default'"
                :bordered="false"
              >
                {{ channel.verified ? '系统已校验' : '未校验' }}
              </n-tag>
              <span v-if="channel.chipLabel" class="muted small-text">
                {{ channel.chipLabel }}
              </span>
            </div>
            <div
              v-if="channel.assignments.length"
              class="local-gpio-assignments"
            >
              <span
                v-for="assignment in channel.assignments"
                :key="assignmentKey(assignment)"
              >
                {{ assignmentLabel(assignment) }}
              </span>
            </div>
            <div v-else class="muted small-text local-gpio-free">
              {{ channel.kind === 'function' ? '可复用为本地 GPIO' : '暂无设备动作占用' }}
            </div>
          </article>
        </div>

        <template v-else>
          <div v-if="occupiedChannels.length" class="occupied-gpio-grid">
            <article
              v-for="channel in occupiedChannels"
              :key="channel.key"
              class="local-gpio-item occupied"
            >
              <div class="row-between">
                <strong class="local-gpio-name">{{ channelLabel(channel) }}</strong>
                <n-tag size="tiny" type="warning" :bordered="false">已占用</n-tag>
              </div>
              <div class="local-gpio-meta mono">
                {{ channel.gpiochip }} line {{ channel.line }} · {{ pinSummary(channel) }}
              </div>
              <div class="local-gpio-assignments">
                <span
                  v-for="assignment in channel.assignments"
                  :key="assignmentKey(assignment)"
                >
                  {{ assignmentLabel(assignment) }}
                </span>
              </div>
            </article>
          </div>
          <div v-else class="local-gpio-empty">
            当前没有设备动作占用本机 GPIO。新增或编辑设备动作时选择“鲁班猫本地 GPIO”即可绑定。
          </div>
        </template>

        <div class="row local-node-footer">
          <n-button size="small" secondary @click="expanded = !expanded">
            {{ expanded ? '收起 GPIO 列表' : `查看全部 GPIO（${channels.length}）` }}
          </n-button>
          <span class="muted small-text">
            占用 {{ occupiedChannels.length }} · 空闲 {{ freeCount }}
            <template v-if="occupiedChannels.length">
              · 点击上方已占用卡片可查看完整参数
            </template>
          </span>
        </div>
      </template>
    </template>
  </article>
</template>

<style scoped>
.local-node-card {
  padding: 14px;
  border: 1px solid var(--pd-border);
  border-radius: 13px;
  display: flex;
  flex-direction: column;
  gap: 11px;
  background:
    linear-gradient(
      135deg,
      color-mix(in srgb, var(--pd-accent) 7%, transparent),
      transparent 46%
    ),
    color-mix(in srgb, var(--pd-panel-solid) 74%, transparent);
}
.local-node-head,
.local-node-title {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 10px;
  flex-wrap: wrap;
}
.local-node-title {
  flex-direction: column;
  gap: 4px;
}
.local-node-title strong {
  font-size: 15px;
}
.local-node-dot {
  width: 9px;
  height: 9px;
  border-radius: 50%;
  background: #10b981;
  box-shadow: 0 0 0 3px rgba(16, 185, 129, 0.15);
  flex: 0 0 auto;
}
.local-node-actions {
  align-items: center;
}
.local-topology-link {
  color: var(--pd-accent);
  font-size: 12px;
  font-weight: 650;
  text-decoration: none;
  white-space: nowrap;
}
.local-topology-link:hover {
  text-decoration: underline;
}
.local-node-summary {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: 8px;
}
.local-node-stat {
  min-width: 0;
  padding: 8px 10px;
  border: 1px solid var(--pd-border);
  border-radius: 9px;
  background: color-mix(in srgb, var(--pd-bg) 55%, transparent);
}
.local-node-stat.occupied {
  border-color: rgba(217, 119, 6, 0.32);
  background: rgba(217, 119, 6, 0.07);
}
.local-node-stat span,
.local-node-stat strong {
  display: block;
}
.local-node-stat span {
  color: var(--pd-muted);
  font-size: 10px;
  font-weight: 700;
  letter-spacing: 0.03em;
}
.local-node-stat strong {
  margin-top: 2px;
  font-size: 17px;
  line-height: 1.15;
}
.local-node-note {
  line-height: 1.5;
}
.local-node-note code {
  font-family: "SFMono-Regular", Consolas, monospace;
}
.local-gpio-grid,
.occupied-gpio-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(170px, 1fr));
  gap: 8px;
}
.local-gpio-item {
  min-width: 0;
  padding: 9px 10px;
  border: 1px solid var(--pd-border);
  border-radius: 9px;
  background: color-mix(in srgb, var(--pd-panel-solid) 76%, transparent);
  display: flex;
  flex-direction: column;
  gap: 5px;
}
.local-gpio-item.occupied {
  border-color: rgba(217, 119, 6, 0.38);
  background: color-mix(in srgb, rgba(217, 119, 6, 0.08) 72%, var(--pd-panel-solid));
}
.local-gpio-name {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  font-size: 12px;
  white-space: nowrap;
}
.local-gpio-meta {
  overflow: hidden;
  color: var(--pd-muted);
  font-size: 10px;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.local-gpio-verification {
  display: flex;
  align-items: center;
  gap: 6px;
  min-height: 18px;
}
.local-gpio-assignments {
  display: flex;
  flex-direction: column;
  gap: 3px;
  font-size: 11px;
  font-weight: 650;
  line-height: 1.4;
}
.local-gpio-free {
  line-height: 1.4;
}
.local-gpio-empty {
  padding: 10px 12px;
  border: 1px dashed var(--pd-border);
  border-radius: 9px;
  color: var(--pd-muted);
  font-size: 12px;
  line-height: 1.5;
}
.local-node-footer {
  justify-content: space-between;
  align-items: center;
  flex-wrap: wrap;
}
@media (max-width: 900px) {
  .local-node-summary {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }
}
@media (max-width: 560px) {
  .local-gpio-grid,
  .occupied-gpio-grid {
    grid-template-columns: 1fr;
  }
}
</style>
