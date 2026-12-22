<script setup lang="ts">
import { computed, onMounted, onUnmounted, reactive, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import {
  NButton,
  NInputNumber,
  NModal,
  NSelect,
  NSkeleton,
  useMessage,
} from 'naive-ui'
import { api } from '@/api/client'
import type { Device, NodeView, OperationLog } from '@/api/types'
import StatusTag from '@/components/StatusTag.vue'
import { useRealtimeStore } from '@/stores/realtime'
import { ACTION_LABELS, ACTION_OPTIONS, STATUS_LABELS } from '@/utils/catalog'
import { formatDateTime, prettyJson } from '@/utils/format'

const route = useRoute()
const router = useRouter()
const message = useMessage()
const realtime = useRealtimeStore()

const loading = ref(true)
const logs = ref<OperationLog[]>([])
const devices = ref<Device[]>([])
const nodes = ref<NodeView[]>([])
const selectedLog = ref<OperationLog | null>(null)
const detailShow = ref(false)
const limit = ref(50)
const offset = ref(0)

const filters = reactive({
  device_id: null as string | null,
  node_id: null as string | null,
  action: null as string | null,
  status: null as string | null,
})

let refreshTimer: number | null = null

const deviceOptions = computed(() =>
  devices.value.map((device) => ({
    value: device.id,
    label: `${device.name} · ${device.form_factor}`,
  })),
)
const nodeOptions = computed(() =>
  nodes.value.map((node) => ({
    value: node.id,
    label: `${node.name} · ${node.online ? '在线' : '离线'}`,
  })),
)
const actionOptions = ACTION_OPTIONS.map((item) => ({ value: item.value, label: item.label }))
const statusOptions = ['queued', 'running', 'success', 'failed', 'pending'].map((value) => ({
  value,
  label: STATUS_LABELS[value] ?? value,
}))
const pageNumber = computed(() => Math.floor(offset.value / limit.value) + 1)
const hasPrevious = computed(() => offset.value > 0)
const hasNext = computed(() => logs.value.length >= limit.value)

function deviceName(id: string | null) {
  if (!id) return '—'
  return devices.value.find((device) => device.id === id)?.name ?? id
}

function nodeName(id: string | null) {
  if (!id) return '—'
  return nodes.value.find((node) => node.id === id)?.name ?? id
}

function readInitialFilters() {
  for (const key of ['device_id', 'node_id', 'action', 'status'] as const) {
    const value = route.query[key]
    filters[key] = typeof value === 'string' && value ? value : null
  }
}

async function loadReferenceData() {
  try {
    const [deviceResult, nodeResult] = await Promise.all([
      api.get<{ items: Device[] }>('/devices'),
      api.get<{ items: NodeView[] }>('/nodes'),
    ])
    devices.value = deviceResult.items
    nodes.value = nodeResult.items
  } catch {
    // The log list remains usable even if reference labels fail to load.
  }
}

function buildQuery() {
  const params = new URLSearchParams()
  if (filters.device_id) params.set('device_id', filters.device_id)
  if (filters.node_id) params.set('node_id', filters.node_id)
  if (filters.action) params.set('action', filters.action)
  if (filters.status) params.set('status', filters.status)
  params.set('limit', String(limit.value))
  params.set('offset', String(offset.value))
  return params.toString()
}

async function loadLogs(silent = false) {
  if (!silent) loading.value = true
  try {
    const result = await api.get<{ items: OperationLog[] }>(`/logs?${buildQuery()}`)
    logs.value = result.items
  } catch (error) {
    if (!silent) message.error(error instanceof Error ? error.message : '加载操作日志失败')
  } finally {
    loading.value = false
  }
}

async function applyFilters() {
  offset.value = 0
  const query: Record<string, string> = {}
  if (filters.device_id) query.device_id = filters.device_id
  if (filters.node_id) query.node_id = filters.node_id
  if (filters.action) query.action = filters.action
  if (filters.status) query.status = filters.status
  await router.replace({ path: '/logs', query })
  await loadLogs()
}

async function resetFilters() {
  filters.device_id = null
  filters.node_id = null
  filters.action = null
  filters.status = null
  await applyFilters()
}

async function previousPage() {
  offset.value = Math.max(0, offset.value - limit.value)
  await loadLogs()
}

async function nextPage() {
  if (!hasNext.value) return
  offset.value += limit.value
  await loadLogs()
}

function openDetail(log: OperationLog) {
  selectedLog.value = log
  detailShow.value = true
}

watch(
  () => realtime.logVersion,
  () => {
    if (offset.value !== 0) return
    if (refreshTimer !== null) window.clearTimeout(refreshTimer)
    refreshTimer = window.setTimeout(() => {
      refreshTimer = null
      void loadLogs(true)
    }, 500)
  },
)

watch(
  () => realtime.resyncVersion,
  () => {
    void loadLogs(true)
  },
)

onMounted(async () => {
  readInitialFilters()
  await Promise.all([loadReferenceData(), loadLogs()])
})

onUnmounted(() => {
  if (refreshTimer !== null) window.clearTimeout(refreshTimer)
})
</script>

<template>
  <div class="page">
    <header class="page-header">
      <div>
        <h1 class="page-title">操作日志</h1>
        <p class="page-subtitle">追踪每次电源动作的来源、耗时、输出与错误，敏感机密不会写入日志</p>
      </div>
      <n-button secondary :loading="loading" @click="loadLogs()">刷新</n-button>
    </header>

    <section class="pd-card pd-card-pad stack">
      <div class="filter-grid">
        <label class="field">
          <span>设备</span>
          <n-select
            v-model:value="filters.device_id"
            clearable
            filterable
            placeholder="全部设备"
            :options="deviceOptions"
          />
        </label>
        <label class="field">
          <span>ESP32-C3 节点</span>
          <n-select
            v-model:value="filters.node_id"
            clearable
            filterable
            placeholder="全部节点"
            :options="nodeOptions"
          />
        </label>
        <label class="field">
          <span>动作</span>
          <n-select
            v-model:value="filters.action"
            clearable
            placeholder="全部动作"
            :options="actionOptions"
          />
        </label>
        <label class="field">
          <span>执行状态</span>
          <n-select
            v-model:value="filters.status"
            clearable
            placeholder="全部状态"
            :options="statusOptions"
          />
        </label>
        <div class="row filter-actions">
          <n-button type="primary" @click="applyFilters">应用筛选</n-button>
          <n-button secondary @click="resetFilters">重置</n-button>
        </div>
      </div>
    </section>

    <section class="pd-card pd-card-pad stack" style="margin-top: 16px">
      <div class="row-between">
        <div class="muted small-text">
          第 {{ pageNumber }} 页 · 本页 {{ logs.length }} 条 · 每次 {{ limit }} 条
        </div>
        <div class="row pagination">
          <span class="muted small-text">每页</span>
          <n-input-number
            v-model:value="limit"
            size="small"
            :min="10"
            :max="200"
            :step="10"
            style="width: 100px"
            @update:value="applyFilters"
          />
        </div>
      </div>

      <div v-if="loading" class="stack">
        <n-skeleton text :repeat="9" />
      </div>
      <div v-else-if="logs.length === 0" class="empty-state">
        当前筛选条件下没有操作日志。
      </div>
      <div v-else class="log-card-list">
        <article
          v-for="log in logs"
          :key="log.id"
          class="log-card"
          role="button"
          tabindex="0"
          @click="openDetail(log)"
          @keyup.enter="openDetail(log)"
        >
          <div class="log-rail" aria-hidden="true"><i /></div>
          <div class="log-card-body">
            <div class="row-between">
              <div class="row">
                <strong>{{ ACTION_LABELS[log.action] ?? log.action }}</strong>
                <status-tag :status="log.status" />
                <span class="muted small-text">{{ log.trigger_source }}</span>
              </div>
              <span class="muted mono">#{{ log.id }}</span>
            </div>
            <div class="log-meta-grid">
              <div>
                <span>设备</span>
                <strong>{{ deviceName(log.device_id) }}</strong>
                <small v-if="log.node_id">节点 {{ nodeName(log.node_id) }}</small>
              </div>
              <div>
                <span>开始时间</span>
                <strong>{{ formatDateTime(log.start_time) }}</strong>
              </div>
              <div>
                <span>结束时间</span>
                <strong>{{ formatDateTime(log.end_time) }}</strong>
              </div>
            </div>
            <div class="log-result" :class="{ 'has-error': log.error }">
              <span class="log-result-label">{{ log.error ? '错误' : '执行结果' }}</span>
              <p>{{ log.error || log.output || '—' }}</p>
            </div>
            <div class="log-card-foot">
              <span class="muted small-text">点击卡片查看完整输出与结构化详情</span>
              <n-button size="tiny" secondary @click.stop="openDetail(log)">查看详情</n-button>
            </div>
          </div>
        </article>
      </div>

      <div class="row-between pagination">
        <span class="muted small-text">偏移 {{ offset }}</span>
        <div class="row">
          <n-button size="small" secondary :disabled="!hasPrevious" @click="previousPage">上一页</n-button>
          <n-button size="small" secondary :disabled="!hasNext" @click="nextPage">下一页</n-button>
        </div>
      </div>
    </section>

    <n-modal
      v-model:show="detailShow"
      preset="card"
      :title="`操作日志 #${selectedLog?.id ?? ''}`"
      style="width: min(820px, 96vw)"
    >
      <div v-if="selectedLog" class="stack">
        <div class="detail-grid">
          <div><span>设备</span><strong>{{ deviceName(selectedLog.device_id) }}</strong></div>
          <div><span>节点</span><strong>{{ nodeName(selectedLog.node_id) }}</strong></div>
          <div><span>动作</span><strong>{{ ACTION_LABELS[selectedLog.action] ?? selectedLog.action }}</strong></div>
          <div><span>触发来源</span><strong>{{ selectedLog.trigger_source }}</strong></div>
          <div><span>执行状态</span><status-tag :status="selectedLog.status" /></div>
          <div><span>操作用户 ID</span><strong>{{ selectedLog.actor_user_id ?? '系统 / 匿名 API' }}</strong></div>
          <div><span>开始时间</span><strong>{{ formatDateTime(selectedLog.start_time) }}</strong></div>
          <div><span>结束时间</span><strong>{{ formatDateTime(selectedLog.end_time) }}</strong></div>
          <div><span>客户端 IP</span><strong class="mono">{{ selectedLog.client_ip || '—' }}</strong></div>
          <div><span>请求 ID</span><strong class="mono">{{ selectedLog.request_id || '—' }}</strong></div>
          <div><span>幂等键</span><strong class="mono">{{ selectedLog.idempotency_key || '—' }}</strong></div>
        </div>
        <div>
          <div class="detail-label">输出</div>
          <pre class="code-block">{{ selectedLog.output || '（无输出）' }}</pre>
        </div>
        <div v-if="selectedLog.error">
          <div class="detail-label danger-text">错误</div>
          <pre class="code-block danger-block">{{ selectedLog.error }}</pre>
        </div>
        <div>
          <div class="detail-label">结构化详情</div>
          <pre class="code-block">{{ prettyJson(selectedLog.detail) || '{}' }}</pre>
        </div>
      </div>
    </n-modal>
  </div>
</template>

<style scoped>
.filter-grid {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr)) auto;
  gap: 12px;
  align-items: end;
}
.filter-actions {
  padding-bottom: 1px;
}
.log-card-list {
  display: flex;
  flex-direction: column;
  gap: 11px;
}
.log-card {
  position: relative;
  display: grid;
  grid-template-columns: 22px minmax(0, 1fr);
  gap: 8px;
  padding: 13px 15px 13px 8px;
  border: 1px solid var(--pd-border);
  border-radius: 12px;
  background: color-mix(in srgb, var(--pd-panel-solid) 72%, transparent);
  cursor: pointer;
  transition: border-color 0.15s ease, transform 0.15s ease;
}
.log-card:hover,
.log-card:focus-visible {
  border-color: color-mix(in srgb, var(--pd-accent) 45%, var(--pd-border));
  transform: translateY(-1px);
  outline: none;
}
.log-rail {
  position: relative;
  display: flex;
  justify-content: center;
}
.log-rail::before {
  content: '';
  position: absolute;
  top: 0;
  bottom: -24px;
  width: 1px;
  background: var(--pd-border);
}
.log-card:last-child .log-rail::before {
  bottom: 50%;
}
.log-rail i {
  position: relative;
  z-index: 1;
  width: 9px;
  height: 9px;
  margin-top: 5px;
  border: 2px solid var(--pd-panel-solid);
  border-radius: 50%;
  background: var(--pd-accent);
  box-shadow: 0 0 0 2px var(--pd-accent-soft);
}
.log-card-body {
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 9px;
}
.log-meta-grid {
  display: grid;
  grid-template-columns: 1.2fr 1fr 1fr;
  gap: 8px;
}
.log-meta-grid > div {
  min-width: 0;
  padding: 7px 9px;
  border-radius: 8px;
  background: color-mix(in srgb, var(--pd-bg) 52%, transparent);
}
.log-meta-grid span,
.log-meta-grid strong,
.log-meta-grid small {
  display: block;
}
.log-meta-grid span,
.log-result-label {
  margin-bottom: 2px;
  color: var(--pd-muted);
  font-size: 9px;
  font-weight: 750;
}
.log-meta-grid strong {
  overflow: hidden;
  text-overflow: ellipsis;
  font-size: 12px;
}
.log-meta-grid small {
  color: var(--pd-muted);
  font-size: 10px;
}
.log-result {
  padding: 8px 10px;
  border-radius: 8px;
  background: color-mix(in srgb, var(--pd-accent) 6%, transparent);
}
.log-result.has-error {
  background: color-mix(in srgb, var(--pd-danger) 8%, transparent);
}
.log-result p {
  margin: 0;
  overflow: hidden;
  color: var(--pd-muted);
  font-size: 12px;
  line-height: 1.5;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.log-result.has-error p {
  color: var(--pd-danger);
}
.log-card-foot {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-wrap: wrap;
}
.pagination {
  min-height: 28px;
}
.detail-grid {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 10px;
}
.detail-grid > div {
  padding: 11px 12px;
  border: 1px solid var(--pd-border);
  border-radius: 9px;
  background: color-mix(in srgb, var(--pd-bg) 55%, transparent);
}
.detail-grid span,
.detail-grid strong {
  display: block;
}
.detail-grid span {
  margin-bottom: 4px;
  color: var(--pd-muted);
  font-size: 10px;
  font-weight: 700;
}
.detail-grid strong {
  font-size: 12px;
  word-break: break-word;
}
.detail-label {
  margin-bottom: 6px;
  color: var(--pd-muted);
  font-size: 11px;
  font-weight: 750;
}
.danger-block {
  color: var(--pd-danger);
}
@media (max-width: 760px) {
  .log-meta-grid {
    grid-template-columns: 1fr;
  }
  .log-result p {
    white-space: normal;
  }
}
@media (max-width: 1100px) {
  .filter-grid {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }
  .detail-grid {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }
}
@media (max-width: 700px) {
  .filter-grid,
  .detail-grid {
    grid-template-columns: 1fr;
  }
}
</style>
