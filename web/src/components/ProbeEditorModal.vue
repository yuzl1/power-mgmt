<script setup lang="ts">
import { computed, reactive, ref, watch } from 'vue'
import {
  NAlert,
  NButton,
  NInput,
  NInputNumber,
  NModal,
  NSelect,
  NSwitch,
  useMessage,
} from 'naive-ui'
import { api } from '@/api/client'
import type { Probe, SecretMeta } from '@/api/types'
import { PROBE_OPTIONS } from '@/utils/catalog'
import { defaultProbeConfig } from '@/utils/driverConfigs'
import { parseJsonSafe } from '@/utils/format'
import JsonField from './JsonField.vue'

const props = defineProps<{
  show: boolean
  deviceId: string
  existing: Probe | null
  secrets: SecretMeta[]
  scriptsEnabled: boolean
}>()

const emit = defineEmits<{
  'update:show': [value: boolean]
  saved: []
}>()

const message = useMessage()
const saving = ref(false)

const form = reactive({
  name: '',
  kind: 'tcp',
  enabled: true,
  priority: 100,
  weight: 1,
  interval_ms: 15000,
  timeout_ms: 3000,
  retry: 1,
  config: {} as Record<string, any>,
  expectStatusText: '',
  expectBodyContains: '',
  exitCodeMap: {} as Record<string, string>,
})

const kindOptions = computed(() =>
  PROBE_OPTIONS.map((item) =>
    item.value === 'script' && !props.scriptsEnabled
      ? { ...item, disabled: true, label: '自定义脚本（需在系统设置中开启）' }
      : item,
  ),
)

const secretOptions = computed(() => [
  { label: '手动填写 / 不使用', value: '' },
  ...props.secrets.map((secret) => ({
    label: `${secret.name} (${secret.kind})${secret.hint ? ` · ${secret.hint}` : ''}`,
    value: secret.id,
  })),
])

function initialize() {
  const existing = props.existing
  form.name = existing?.name ?? ''
  form.kind = existing?.kind ?? 'tcp'
  form.enabled = existing?.enabled ?? true
  form.priority = existing?.priority ?? 100
  form.weight = existing?.weight ?? 1
  form.interval_ms = existing?.interval_ms ?? 15000
  form.timeout_ms = existing?.timeout_ms ?? 3000
  form.retry = existing?.retry ?? 1
  form.config = existing
    ? parseJsonSafe<Record<string, any>>(existing.config, defaultProbeConfig(existing.kind))
    : defaultProbeConfig(form.kind)
  const expect = existing
    ? parseJsonSafe<Record<string, any>>(existing.expect, {})
    : {}
  form.expectStatusText = Array.isArray(expect.expect_status)
    ? expect.expect_status.join(', ')
    : form.kind === 'http'
      ? '200'
      : ''
  form.expectBodyContains = expect.expect_body_contains ?? ''
  form.exitCodeMap = expect.exit_code_map ?? form.config.exit_code_map ?? {}
}

watch(
  () => props.show,
  (show) => {
    if (show) initialize()
  },
  { immediate: true },
)

function changeKind(kind: string) {
  form.kind = kind
  form.config = defaultProbeConfig(kind)
  form.expectStatusText = kind === 'http' ? '200' : ''
  form.expectBodyContains = ''
  form.exitCodeMap = {}
}

function set(key: string, value: any) {
  form.config = { ...form.config, [key]: value }
}

function setOptional(key: string, value: any) {
  form.config = { ...form.config, [key]: value === '' || value === null ? undefined : value }
}

function parseStatusList() {
  return form.expectStatusText
    .split(/[,\s，]+/)
    .map((part) => Number(part.trim()))
    .filter((value) => Number.isInteger(value) && value >= 100 && value <= 599)
}

function buildConfigAndExpect() {
  const config: Record<string, any> = { ...form.config }
  const expect: Record<string, any> = {}
  if (form.kind === 'http') {
    const statuses = parseStatusList()
    if (form.expectStatusText.trim() && statuses.length === 0) {
      throw new Error('HTTP 期望状态码必须是 100～599 的整数，逗号分隔')
    }
    if (statuses.length) expect.expect_status = statuses
    if (form.expectBodyContains) expect.expect_body_contains = form.expectBodyContains
    delete config.expect_status
    delete config.expect_body_contains
  }
  if (form.kind === 'script') {
    delete config.exit_code_map
    if (Object.keys(form.exitCodeMap).length) expect.exit_code_map = form.exitCodeMap
  }
  if (form.kind === 'ssh') {
    if (!config.host_key_sha256) throw new Error('SSH 探测器必须填写固定主机密钥 SHA-256')
    if (!config.auth_secret_id) throw new Error('SSH 探测器必须选择私钥机密引用')
  }
  if (form.kind === 'http' && !config.url) throw new Error('请填写 HTTP URL')
  if (['ping', 'tcp', 'ssh'].includes(form.kind) && !config.host) throw new Error('请填写主机地址')
  if (form.kind === 'script' && !props.scriptsEnabled) {
    throw new Error('自定义脚本探测器已被系统设置禁用')
  }
  if (form.kind === 'script' && !config.program) throw new Error('请填写脚本绝对路径')
  return { config, expect }
}

async function save() {
  let payload: { config: Record<string, any>; expect: Record<string, any> }
  try {
    payload = buildConfigAndExpect()
  } catch (error) {
    message.warning(error instanceof Error ? error.message : '配置无效')
    return
  }
  saving.value = true
  try {
    const body = {
      name: form.name.trim(),
      kind: form.kind,
      enabled: form.enabled,
      priority: form.priority,
      weight: form.weight,
      interval_ms: form.interval_ms,
      timeout_ms: form.timeout_ms,
      retry: form.retry,
      config: payload.config,
      expect: payload.expect,
    }
    if (props.existing) {
      await api.put(`/devices/${props.deviceId}/probes/${props.existing.id}`, body)
    } else {
      await api.post(`/devices/${props.deviceId}/probes`, body)
    }
    message.success('探测器已保存并热加载')
    emit('update:show', false)
    emit('saved')
  } catch (error) {
    message.error(error instanceof Error ? error.message : '保存探测器失败')
  } finally {
    saving.value = false
  }
}
</script>

<template>
  <n-modal
    :show="show"
    preset="card"
    :title="existing ? '编辑探测器' : '新增探测器'"
    style="width: min(760px, 96vw)"
    :mask-closable="false"
    @update:show="(value: boolean) => emit('update:show', value)"
  >
    <div class="stack">
      <n-alert v-if="form.kind === 'script'" type="warning">
        自定义脚本探测器默认禁用。程序必须使用绝对路径，参数按结构化数组传递，不经过 shell。
      </n-alert>
      <n-alert type="info">
        SSH / TCP / Ping / HTTP 表示系统或网络是否可达；POWER LED / GPIO 输入仅表示硬件供电状态，不能等同于操作系统启动完成。
      </n-alert>

      <div class="form-grid">
        <label class="field">
          <span>名称</span>
          <n-input v-model:value="form.name" placeholder="例如：SSH 可用性" />
        </label>
        <label class="field">
          <span>探测器类型</span>
          <n-select :value="form.kind" :options="kindOptions" @update:value="changeKind" />
        </label>
        <label class="field switch-field">
          <span>启用</span>
          <n-switch v-model:value="form.enabled" />
        </label>
        <label class="field">
          <span>检测间隔 (ms)</span>
          <n-input-number v-model:value="form.interval_ms" :min="1000" :max="3600000" />
        </label>
        <label class="field">
          <span>超时 (ms)</span>
          <n-input-number v-model:value="form.timeout_ms" :min="100" :max="60000" />
        </label>
        <label class="field">
          <span>失败重试次数</span>
          <n-input-number v-model:value="form.retry" :min="0" :max="10" />
        </label>
        <label class="field">
          <span>优先级（越小越优先）</span>
          <n-input-number v-model:value="form.priority" :min="0" :max="1000" />
        </label>
        <label class="field">
          <span>权重</span>
          <n-input-number v-model:value="form.weight" :min="0.01" :max="1000" :step="0.1" />
        </label>
      </div>

      <div class="divider-title">{{ form.kind.toUpperCase() }} 配置</div>

      <template v-if="form.kind === 'ping'">
        <div class="form-grid">
          <label class="field">
            <span>主机</span>
            <n-input :value="form.config.host" placeholder="192.168.1.20" @update:value="(v: string) => set('host', v)" />
          </label>
          <label class="field">
            <span>探测次数</span>
            <n-input-number :value="form.config.count" :min="1" :max="10" @update:value="(v: number | null) => set('count', v ?? 1)" />
          </label>
          <label class="field">
            <span>发包间隔 (ms)</span>
            <n-input-number :value="form.config.interval_ms" :min="200" :max="5000" @update:value="(v: number | null) => set('interval_ms', v ?? 500)" />
          </label>
        </div>
      </template>

      <template v-else-if="form.kind === 'tcp'">
        <div class="form-grid">
          <label class="field">
            <span>主机</span>
            <n-input :value="form.config.host" placeholder="192.168.1.20" @update:value="(v: string) => set('host', v)" />
          </label>
          <label class="field">
            <span>TCP 端口</span>
            <n-input-number :value="form.config.port" :min="1" :max="65535" @update:value="(v: number | null) => set('port', v ?? 22)" />
          </label>
        </div>
      </template>

      <template v-else-if="form.kind === 'http'">
        <div class="form-grid">
          <label class="field span-2">
            <span>URL</span>
            <n-input :value="form.config.url" placeholder="http://192.168.1.20:8080/health" @update:value="(v: string) => set('url', v)" />
          </label>
          <label class="field">
            <span>方法</span>
            <n-select
              :value="form.config.method"
              :options="['GET', 'HEAD', 'POST'].map((v) => ({ label: v, value: v }))"
              @update:value="(v: string) => set('method', v)"
            />
          </label>
          <label class="field">
            <span>校验 TLS</span>
            <n-select
              :value="form.config.verify_tls === false ? 0 : 1"
              :options="[{ label: '校验', value: 1 }, { label: '跳过（仅可信网络）', value: 0 }]"
              @update:value="(v: number) => set('verify_tls', v === 1)"
            />
          </label>
          <label class="field">
            <span>期望状态码（逗号分隔）</span>
            <n-input v-model:value="form.expectStatusText" placeholder="200, 204" />
          </label>
          <label class="field">
            <span>响应体必须包含（可选）</span>
            <n-input v-model:value="form.expectBodyContains" />
          </label>
          <label class="field">
            <span>认证头机密引用（可选）</span>
            <n-select
              :value="form.config.auth_secret_id || ''"
              :options="secretOptions"
              @update:value="(v: string) => setOptional('auth_secret_id', v)"
            />
          </label>
          <label class="field span-2">
            <span>请求头（JSON 对象）</span>
            <json-field :model-value="form.config.headers ?? {}" :rows="2" @update:model-value="(v) => set('headers', v)" />
          </label>
        </div>
      </template>

      <template v-else-if="form.kind === 'ssh'">
        <div class="form-grid">
          <label class="field">
            <span>主机</span>
            <n-input :value="form.config.host" placeholder="192.168.1.20" @update:value="(v: string) => set('host', v)" />
          </label>
          <label class="field">
            <span>端口</span>
            <n-input-number :value="form.config.port" :min="1" :max="65535" @update:value="(v: number | null) => set('port', v ?? 22)" />
          </label>
          <label class="field">
            <span>用户名</span>
            <n-input :value="form.config.user" @update:value="(v: string) => set('user', v)" />
          </label>
          <label class="field">
            <span>私钥机密引用</span>
            <n-select
              :value="form.config.auth_secret_id || ''"
              :options="secretOptions"
              @update:value="(v: string) => set('auth_secret_id', v)"
            />
          </label>
          <label class="field span-2">
            <span>固定主机密钥 SHA-256</span>
            <n-input :value="form.config.host_key_sha256 ?? ''" placeholder="SHA256:..." @update:value="(v: string) => setOptional('host_key_sha256', v)" />
          </label>
          <label class="field span-2">
            <span>检测命令</span>
            <n-input :value="form.config.command" placeholder="true" @update:value="(v: string) => set('command', v)" />
          </label>
          <label class="field">
            <span>连接超时 (ms)</span>
            <n-input-number :value="form.config.connect_timeout_ms" :min="100" :max="60000" @update:value="(v: number | null) => set('connect_timeout_ms', v ?? 5000)" />
          </label>
        </div>
      </template>

      <template v-else-if="form.kind === 'script'">
        <div class="form-grid">
          <label class="field span-2">
            <span>脚本绝对路径</span>
            <n-input :value="form.config.program" placeholder="/usr/local/libexec/check-power.sh" @update:value="(v: string) => set('program', v)" />
          </label>
          <label class="field span-2">
            <span>参数（每行一个）</span>
            <n-input
              type="textarea"
              :rows="3"
              :value="(form.config.args ?? []).join('\n')"
              @update:value="(v: string) => set('args', v.split('\n').map((x) => x.trim()).filter(Boolean))"
            />
          </label>
          <label class="field">
            <span>工作目录（可选）</span>
            <n-input :value="form.config.cwd ?? ''" @update:value="(v: string) => setOptional('cwd', v)" />
          </label>
          <label class="field span-2">
            <span>环境变量（JSON 对象）</span>
            <json-field :model-value="form.config.env ?? {}" :rows="2" @update:model-value="(v) => set('env', v)" />
          </label>
          <label class="field span-2">
            <span>退出码到状态映射（JSON 对象，例如 {"0":"online","1":"offline"}）</span>
            <json-field :model-value="form.exitCodeMap" :rows="2" @update:model-value="(v) => (form.exitCodeMap = (v as Record<string, string>) ?? {})" />
          </label>
        </div>
      </template>
    </div>

    <template #footer>
      <div class="row" style="justify-content: flex-end">
        <n-button @click="emit('update:show', false)">取消</n-button>
        <n-button type="primary" :loading="saving" @click="save">保存探测器</n-button>
      </div>
    </template>
  </n-modal>
</template>

<style scoped>
.form-grid {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 14px;
}
.field {
  display: flex;
  flex-direction: column;
  gap: 6px;
  color: var(--pd-muted);
  font-size: 12px;
  font-weight: 600;
}
.span-2 {
  grid-column: 1 / -1;
}
.switch-field {
  max-width: 140px;
}
.divider-title {
  padding-top: 6px;
  border-top: 1px solid var(--pd-border);
  font-size: 12px;
  font-weight: 800;
  color: var(--pd-accent);
  letter-spacing: 0.04em;
}
@media (max-width: 680px) {
  .form-grid {
    grid-template-columns: minmax(0, 1fr);
  }
  .span-2 {
    grid-column: auto;
  }
}
</style>
