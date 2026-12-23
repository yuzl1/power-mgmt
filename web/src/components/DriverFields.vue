<script setup lang="ts">
import { computed } from 'vue'
import {
  NAlert,
  NInput,
  NInputNumber,
  NSelect,
  NTabPane,
  NTabs,
} from 'naive-ui'
import type { NodeView, SecretMeta } from '@/api/types'
import JsonField from './JsonField.vue'
import ServerGpioField from './ServerGpioField.vue'

const props = defineProps<{
  driver: string
  modelValue: Record<string, any>
  nodes: NodeView[]
  secrets: SecretMeta[]
  deviceId?: string | null
}>()

const emit = defineEmits<{ 'update:modelValue': [value: Record<string, any>] }>()

const config = computed(() => props.modelValue ?? {})

function patch(values: Record<string, any>) {
  emit('update:modelValue', { ...config.value, ...values })
}

function set(key: string, value: any) {
  patch({ [key]: value })
}

function setOptional(key: string, value: any) {
  patch({ [key]: value === '' || value === null ? undefined : value })
}

const selectedNode = computed(() => props.nodes.find((node) => node.id === config.value.node_id))
const nodeOptions = computed(() =>
  props.nodes.map((node) => ({
    label: `${node.name} · ${node.online ? '在线' : '离线'} · ${node.base_url}`,
    value: node.id,
  })),
)
const channelOptions = computed(() =>
  (selectedNode.value?.channels ?? []).map((channel) => ({
    label: `CH${channel.channel} · ${channel.name || '继电器'} · GPIO${channel.gpio ?? '?'}`,
    value: channel.channel,
  })),
)

const secretOptions = computed(() => [
  { label: '不使用机密 / 手动填写', value: '' },
  ...props.secrets.map((secret) => ({
    label: `${secret.name} (${secret.kind})${secret.hint ? ` · ${secret.hint}` : ''}`,
    value: secret.id,
  })),
])

function chooseNode(nodeId: string) {
  const node = props.nodes.find((item) => item.id === nodeId)
  const channel = node?.channels[0]
  if (!node || !channel) {
    patch({ node_id: nodeId })
    return
  }
  patch({
    node_id: nodeId,
    channel: channel.channel,
    active_level: channel.active_level,
    idle_level: channel.idle_level,
    pulse_ms: channel.pulse_ms,
    max_pulse_ms: Math.min(channel.max_pulse_ms, node.max_pulse_ms, 1000),
  })
}

function chooseChannel(channelNumber: number) {
  const channel = selectedNode.value?.channels.find((item) => item.channel === channelNumber)
  if (!channel) {
    patch({ channel: channelNumber })
    return
  }
  patch({
    channel: channel.channel,
    active_level: channel.active_level,
    idle_level: channel.idle_level,
    pulse_ms: channel.pulse_ms,
    max_pulse_ms: Math.min(
      channel.max_pulse_ms,
      selectedNode.value?.max_pulse_ms ?? channel.max_pulse_ms,
      1000,
    ),
  })
}

function numbersFromText(text: string, fallback: number[]) {
  const values = text
    .split(/[,\s，]+/)
    .map((part) => Number(part.trim()))
    .filter((part) => Number.isInteger(part) && part > 0)
  set('expect_status', values.length ? values : fallback)
}

function arrayFromLines(text: string) {
  set(
    'args',
    text
      .split('\n')
      .map((line) => line.trim())
      .filter(Boolean),
  )
}

function optionalByteArray(key: string, text: string) {
  if (!text.trim()) {
    setOptional(key, undefined)
    return
  }
  try {
    const parsed = JSON.parse(text)
    if (Array.isArray(parsed) && parsed.every((item) => Number.isInteger(item) && item >= 0 && item <= 255)) {
      set(key, parsed)
      return
    }
  } catch {
    // Invalid input is retained locally by the input; only valid arrays are persisted.
  }
}

function applyServerGpio(value: { gpiochip: string; line: number } | null) {
  if (!value) {
    patch({ gpiochip: '', line: null })
    return
  }
  patch({ gpiochip: value.gpiochip, line: value.line })
}

function levelOptions(forIdle = false) {
  return [
    { label: forIdle ? '低电平 (0) · 常态' : '低电平 (0) · 触发', value: 0 },
    { label: forIdle ? '高电平 (1) · 常态' : '高电平 (1) · 触发', value: 1 },
  ]
}
</script>

<template>
  <div class="driver-fields">
    <template v-if="driver === 'local_gpio'">
      <n-alert type="warning" :show-icon="false">
        使用 libgpiod 操作 gpiochip，不写死物理引脚。输出端必须接无源干接点，禁止与电脑主板共地。
      </n-alert>
      <server-gpio-field
        :gpiochip="config.gpiochip"
        :line="config.line"
        :device-id="deviceId"
        @change="applyServerGpio"
      />
      <div class="grid grid-2 field-grid">
        <label class="field">
          <span>gpiochip（手动，通常由上方引脚选择自动填写）</span>
          <n-input
            :value="config.gpiochip"
            placeholder="/dev/gpiochip0"
            @update:value="(value: string) => set('gpiochip', value)"
          />
        </label>
        <label class="field">
          <span>line（手动）</span>
          <n-input-number
            :value="config.line"
            :min="0"
            :precision="0"
            @update:value="(value: number | null) => set('line', value ?? 0)"
          />
        </label>
        <label class="field">
          <span>有效电平</span>
          <n-select
            :value="config.active_level"
            :options="levelOptions()"
            @update:value="(value: number) => set('active_level', value)"
          />
        </label>
        <label class="field">
          <span>常态电平</span>
          <n-select
            :value="config.idle_level"
            :options="levelOptions(true)"
            @update:value="(value: number) => set('idle_level', value)"
          />
        </label>
        <label class="field">
          <span>默认脉冲 (ms)</span>
          <n-input-number
            :value="config.pulse_ms"
            :min="10"
            :max="1000"
            @update:value="(value: number | null) => set('pulse_ms', value ?? 150)"
          />
        </label>
        <label class="field">
          <span>最大脉冲 (ms)</span>
          <n-input-number
            :value="config.max_pulse_ms"
            :min="10"
            :max="10000"
            @update:value="(value: number | null) => set('max_pulse_ms', value ?? 1000)"
          />
        </label>
      </div>
    </template>

    <template v-else-if="driver === 'esp32c3_node'">
      <n-alert v-if="nodes.length === 0" type="warning">
        尚未注册 ESP32-C3 节点。请先到“ESP32-C3 节点”页面添加节点和通道。
      </n-alert>
      <div class="grid grid-2 field-grid">
        <label class="field">
          <span>ESP32-C3 节点</span>
          <n-select
            :value="config.node_id || null"
            :options="nodeOptions"
            filterable
            placeholder="选择节点"
            @update:value="chooseNode"
          />
        </label>
        <label class="field">
          <span>继电器通道</span>
          <n-select
            :value="config.channel"
            :options="channelOptions"
            placeholder="选择通道"
            :disabled="!selectedNode"
            @update:value="chooseChannel"
          />
        </label>
        <label class="field">
          <span>有效电平（需与节点通道一致）</span>
          <n-select
            :value="config.active_level"
            :options="levelOptions()"
            @update:value="(value: number) => set('active_level', value)"
          />
        </label>
        <label class="field">
          <span>常态电平（需与节点通道一致）</span>
          <n-select
            :value="config.idle_level"
            :options="levelOptions(true)"
            @update:value="(value: number) => set('idle_level', value)"
          />
        </label>
        <label class="field">
          <span>默认脉冲 (ms)</span>
          <n-input-number
            :value="config.pulse_ms"
            :min="10"
            :max="1000"
            @update:value="(value: number | null) => set('pulse_ms', value ?? 150)"
          />
        </label>
        <label class="field">
          <span>最大脉冲 (ms)</span>
          <n-input-number
            :value="config.max_pulse_ms"
            :min="10"
            :max="1000"
            @update:value="(value: number | null) => set('max_pulse_ms', value ?? 1000)"
          />
        </label>
      </div>
      <div v-if="selectedNode" class="muted small-text">
        节点固件 {{ selectedNode.firmware_version || '未知版本' }} · 当前{{ selectedNode.online ? '在线' : '离线' }} · 节点最大脉冲 {{ selectedNode.max_pulse_ms }} ms
      </div>
    </template>

    <template v-else-if="driver === 'local_serial_relay'">
      <div class="grid grid-2 field-grid">
        <label class="field">
          <span>串口设备</span>
          <n-input :value="config.port" placeholder="/dev/ttyUSB0" @update:value="(v: string) => set('port', v)" />
        </label>
        <label class="field">
          <span>波特率</span>
          <n-input-number :value="config.baud" :min="300" @update:value="(v: number | null) => set('baud', v ?? 9600)" />
        </label>
        <label class="field">
          <span>协议</span>
          <n-input :value="config.protocol" disabled />
        </label>
        <label class="field">
          <span>LCUS 通道（从 1 开始）</span>
          <n-input-number :value="config.channel" :min="1" :precision="0" @update:value="(v: number | null) => set('channel', v ?? 1)" />
        </label>
        <label class="field">
          <span>有效电平</span>
          <n-select :value="config.active_level" :options="levelOptions()" @update:value="(v: number) => set('active_level', v)" />
        </label>
        <label class="field">
          <span>常态电平</span>
          <n-select :value="config.idle_level" :options="levelOptions(true)" @update:value="(v: number) => set('idle_level', v)" />
        </label>
        <label class="field">
          <span>默认脉冲 (ms)</span>
          <n-input-number :value="config.pulse_ms" :min="10" :max="1000" @update:value="(v: number | null) => set('pulse_ms', v ?? 150)" />
        </label>
        <label class="field">
          <span>最大脉冲 (ms)</span>
          <n-input-number :value="config.max_pulse_ms" :min="10" :max="5000" @update:value="(v: number | null) => set('max_pulse_ms', v ?? 1000)" />
        </label>
      </div>
    </template>

    <template v-else-if="driver === 'local_hid_relay'">
      <div class="grid grid-2 field-grid">
        <label class="field">
          <span>Vendor ID (hex)</span>
          <n-input :value="config.vendor_id" placeholder="16c0" @update:value="(v: string) => set('vendor_id', v)" />
        </label>
        <label class="field">
          <span>Product ID (hex)</span>
          <n-input :value="config.product_id" placeholder="05df" @update:value="(v: string) => set('product_id', v)" />
        </label>
        <label class="field">
          <span>序列号（可选）</span>
          <n-input :value="config.serial ?? ''" @update:value="(v: string) => setOptional('serial', v)" />
        </label>
        <label class="field">
          <span>通道</span>
          <n-input-number :value="config.channel" :min="0" :max="15" :precision="0" @update:value="(v: number | null) => set('channel', v ?? 0)" />
        </label>
        <label class="field">
          <span>有效电平</span>
          <n-select :value="config.active_level" :options="levelOptions()" @update:value="(v: number) => set('active_level', v)" />
        </label>
        <label class="field">
          <span>常态电平</span>
          <n-select :value="config.idle_level" :options="levelOptions(true)" @update:value="(v: number) => set('idle_level', v)" />
        </label>
        <label class="field">
          <span>默认脉冲 (ms)</span>
          <n-input-number :value="config.pulse_ms" :min="10" :max="1000" @update:value="(v: number | null) => set('pulse_ms', v ?? 150)" />
        </label>
        <label class="field">
          <span>最大脉冲 (ms)</span>
          <n-input-number :value="config.max_pulse_ms" :min="10" :max="5000" @update:value="(v: number | null) => set('max_pulse_ms', v ?? 1000)" />
        </label>
        <label class="field">
          <span>Report ID</span>
          <n-input-number :value="config.report_id ?? 0" :min="0" :max="255" :precision="0" @update:value="(v: number | null) => set('report_id', v ?? 0)" />
        </label>
        <label class="field">
          <span>自定义 ON 报告（字节数组 JSON，可选）</span>
          <n-input
            :value="config.on_report ? JSON.stringify(config.on_report) : ''"
            placeholder="[1, 1]"
            @update:value="(v: string) => optionalByteArray('on_report', v)"
          />
        </label>
        <label class="field">
          <span>自定义 OFF 报告（字节数组 JSON，可选）</span>
          <n-input
            :value="config.off_report ? JSON.stringify(config.off_report) : ''"
            placeholder="[1, 0]"
            @update:value="(v: string) => optionalByteArray('off_report', v)"
          />
        </label>
      </div>
    </template>

    <template v-else-if="driver === 'wol'">
      <div class="grid grid-3 field-grid">
        <label class="field">
          <span>目标 MAC</span>
          <n-input :value="config.mac" placeholder="AA:BB:CC:DD:EE:FF" @update:value="(v: string) => set('mac', v)" />
        </label>
        <label class="field">
          <span>广播地址</span>
          <n-input :value="config.broadcast" placeholder="255.255.255.255" @update:value="(v: string) => set('broadcast', v)" />
        </label>
        <label class="field">
          <span>UDP 端口</span>
          <n-input-number :value="config.port" :min="1" :max="65535" @update:value="(v: number | null) => set('port', v ?? 9)" />
        </label>
        <label class="field">
          <span>SecureOn 密码（6 字符，可选）</span>
          <n-input :value="config.secure_on ?? ''" @update:value="(v: string) => setOptional('secure_on', v)" />
        </label>
      </div>
    </template>

    <template v-else-if="driver === 'ssh'">
      <n-alert type="info" :show-icon="false">
        SSH 私钥通过“机密管理”加密保存，仅引用 secret_id。必须固定 host_key_sha256，避免中间人攻击。
      </n-alert>
      <div class="grid grid-2 field-grid">
        <label class="field">
          <span>主机</span>
          <n-input :value="config.host" placeholder="192.168.1.20" @update:value="(v: string) => set('host', v)" />
        </label>
        <label class="field">
          <span>端口</span>
          <n-input-number :value="config.port" :min="1" :max="65535" @update:value="(v: number | null) => set('port', v ?? 22)" />
        </label>
        <label class="field">
          <span>用户名</span>
          <n-input :value="config.user" @update:value="(v: string) => set('user', v)" />
        </label>
        <label class="field">
          <span>SSH 私钥机密引用</span>
          <n-select :value="config.auth_secret_id || ''" :options="secretOptions" @update:value="(v: string) => set('auth_secret_id', v)" />
        </label>
        <label class="field span-2">
          <span>固定主机密钥 SHA-256</span>
          <n-input :value="config.host_key_sha256 ?? ''" placeholder="SHA256:..." @update:value="(v: string) => setOptional('host_key_sha256', v)" />
        </label>
        <label class="field span-2">
          <span>远程命令</span>
          <n-input :value="config.command" placeholder="systemctl poweroff" @update:value="(v: string) => set('command', v)" />
        </label>
        <label class="field">
          <span>连接超时 (ms)</span>
          <n-input-number :value="config.connect_timeout_ms" :min="100" :max="60000" @update:value="(v: number | null) => set('connect_timeout_ms', v ?? 5000)" />
        </label>
        <label class="field">
          <span>命令超时 (ms)</span>
          <n-input-number :value="config.command_timeout_ms" :min="100" :max="120000" @update:value="(v: number | null) => set('command_timeout_ms', v ?? 10000)" />
        </label>
      </div>
    </template>

    <template v-else-if="driver === 'http_webhook'">
      <div class="grid grid-2 field-grid">
        <label class="field span-2">
          <span>URL</span>
          <n-input :value="config.url" placeholder="http://192.168.1.50/action" @update:value="(v: string) => set('url', v)" />
        </label>
        <label class="field">
          <span>方法</span>
          <n-select
            :value="config.method"
            :options="['GET', 'POST', 'PUT', 'PATCH', 'DELETE'].map((v) => ({ label: v, value: v }))"
            @update:value="(v: string) => set('method', v)"
          />
        </label>
        <label class="field">
          <span>认证机密（可选）</span>
          <n-select :value="config.auth_secret_id || ''" :options="secretOptions" @update:value="(v: string) => setOptional('auth_secret_id', v)" />
        </label>
        <label class="field">
          <span>期望状态码（逗号分隔）</span>
          <n-input
            :value="(config.expect_status ?? [200, 204]).join(', ')"
            @update:value="(v: string) => numbersFromText(v, [200, 204])"
          />
        </label>
        <label class="field switch-line">
          <span>校验 TLS 证书</span>
          <n-select
            :value="config.verify_tls === false ? 0 : 1"
            :options="[{ label: '校验', value: 1 }, { label: '跳过校验（仅可信网络）', value: 0 }]"
            @update:value="(v: number) => set('verify_tls', v === 1)"
          />
        </label>
        <label class="field span-2">
          <span>请求头（JSON 对象）</span>
          <json-field :model-value="config.headers ?? {}" :rows="2" @update:model-value="(v) => set('headers', v)" />
        </label>
        <label class="field span-2">
          <span>请求体（JSON）</span>
          <json-field :model-value="config.body ?? {}" :rows="3" @update:model-value="(v) => set('body', v)" />
        </label>
      </div>
    </template>

    <template v-else-if="driver === 'mqtt'">
      <n-alert type="info" :show-icon="false">当前版本仅启用 mqtt:// 与 tcp://，尚未启用 MQTT over TLS。</n-alert>
      <div class="grid grid-2 field-grid">
        <label class="field">
          <span>Broker</span>
          <n-input :value="config.broker" placeholder="mqtt://127.0.0.1" @update:value="(v: string) => set('broker', v)" />
        </label>
        <label class="field">
          <span>端口</span>
          <n-input-number :value="config.port" :min="1" :max="65535" @update:value="(v: number | null) => set('port', v ?? 1883)" />
        </label>
        <label class="field span-2">
          <span>Topic（禁止通配符）</span>
          <n-input :value="config.topic" placeholder="power/device/action" @update:value="(v: string) => set('topic', v)" />
        </label>
        <label class="field">
          <span>用户名（可选）</span>
          <n-input :value="config.username ?? ''" @update:value="(v: string) => setOptional('username', v)" />
        </label>
        <label class="field">
          <span>密码机密引用（可选）</span>
          <n-select :value="config.password_secret_id || ''" :options="secretOptions" @update:value="(v: string) => setOptional('password_secret_id', v)" />
        </label>
        <label class="field">
          <span>QoS</span>
          <n-select
            :value="config.qos"
            :options="[{ label: 'QoS 0', value: 0 }, { label: 'QoS 1', value: 1 }]"
            @update:value="(v: number) => set('qos', v)"
          />
        </label>
        <label class="field">
          <span>Retain</span>
          <n-select
            :value="config.retain ? 1 : 0"
            :options="[{ label: '否', value: 0 }, { label: '是', value: 1 }]"
            @update:value="(v: number) => set('retain', v === 1)"
          />
        </label>
        <label class="field span-2">
          <span>Payload（JSON）</span>
          <json-field :model-value="config.payload ?? {}" :rows="3" @update:model-value="(v) => set('payload', v)" />
        </label>
      </div>
    </template>

    <template v-else-if="driver === 'custom_script'">
      <n-alert type="warning">
        高风险：脚本可执行本机程序。默认禁用；仅允许绝对路径和结构化参数数组，禁止 shell 字符串拼接。开启前请确认脚本内容可信。
      </n-alert>
      <div class="grid grid-2 field-grid">
        <label class="field span-2">
          <span>程序绝对路径</span>
          <n-input :value="config.program" placeholder="/usr/local/libexec/power-on.sh" @update:value="(v: string) => set('program', v)" />
        </label>
        <label class="field span-2">
          <span>参数（每行一个，不经过 shell）</span>
          <n-input
            type="textarea"
            :rows="3"
            :value="(config.args ?? []).join('\n')"
            placeholder="--device&#10;pc-01"
            @update:value="arrayFromLines"
          />
        </label>
        <label class="field">
          <span>工作目录（可选）</span>
          <n-input :value="config.cwd ?? ''" @update:value="(v: string) => setOptional('cwd', v)" />
        </label>
        <label class="field">
          <span>超时 (ms)</span>
          <n-input-number :value="config.timeout_ms" :min="100" :max="120000" @update:value="(v: number | null) => set('timeout_ms', v ?? 5000)" />
        </label>
        <label class="field span-2">
          <span>环境变量（JSON 对象）</span>
          <json-field :model-value="config.env ?? {}" :rows="3" @update:model-value="(v) => set('env', v)" />
        </label>
      </div>
    </template>

    <n-alert v-else type="warning">未知驱动类型：{{ driver }}</n-alert>
  </div>
</template>

<style scoped>
.driver-fields {
  display: flex;
  flex-direction: column;
  gap: 14px;
}
.field-grid {
  gap: 14px;
}
.field {
  display: flex;
  flex-direction: column;
  gap: 6px;
  font-size: 12px;
  color: var(--pd-muted);
}
.field > span:first-child {
  font-weight: 600;
}
.span-2 {
  grid-column: 1 / -1;
}
.small-text {
  font-size: 11px;
}
@media (max-width: 700px) {
  .field-grid {
    grid-template-columns: minmax(0, 1fr);
  }
  .span-2 {
    grid-column: auto;
  }
}
</style>
