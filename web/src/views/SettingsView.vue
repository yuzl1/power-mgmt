<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import {
  NAlert,
  NButton,
  NInput,
  NInputNumber,
  NSelect,
  NSkeleton,
  NSwitch,
  useDialog,
  useMessage,
} from 'naive-ui'
import { api } from '@/api/client'
import AdminTabs from '@/components/AdminTabs.vue'

interface SettingsPayload {
  values: Record<string, string>
}

const message = useMessage()
const dialog = useDialog()

const loading = ref(true)
const saving = ref(false)
const original = ref<Record<string, string>>({})

const serverPublicUrl = ref('')
const scriptsEnabled = ref(false)
const requireConfirmForceOff = ref(true)
const forceOffRequireReauth = ref(false)
const maxPulse = ref<number | null>(1000)
const defaultPulse = ref<number | null>(150)
const forceOffMs = ref<number | null>(5000)
const probeInterval = ref<number | null>(15000)
const transitioningGrace = ref<number | null>(30000)
const heartbeatInterval = ref<number | null>(5000)
const offlineAfterFailures = ref<number | null>(3)
const retentionDays = ref<number | null>(90)
const uiTitle = ref('远程电源管理')
const uiTheme = ref('auto')
const scriptRiskAcknowledged = ref(false)

const themeOptions = [
  { label: '跟随系统', value: 'auto' },
  { label: '浅色', value: 'light' },
  { label: '深色', value: 'dark' },
]

const scriptChangePending = computed(
  () => scriptsEnabled.value && original.value['security.scripts_enabled'] !== 'true',
)

function populate(values: Record<string, string>) {
  original.value = { ...values }
  serverPublicUrl.value = values['server.public_url'] ?? ''
  scriptsEnabled.value = values['security.scripts_enabled'] === 'true'
  requireConfirmForceOff.value = values['security.require_confirm_force_off'] !== 'false'
  forceOffRequireReauth.value = values['security.force_off_require_reauth'] === 'true'
  maxPulse.value = Number(values['power.max_pulse_ms'] ?? 1000)
  defaultPulse.value = Number(values['power.default_pulse_ms'] ?? 150)
  forceOffMs.value = Number(values['power.force_off_ms'] ?? 5000)
  probeInterval.value = Number(values['probe.default_interval_ms'] ?? 15000)
  transitioningGrace.value = Number(values['probe.transitioning_grace_ms'] ?? 30000)
  heartbeatInterval.value = Number(values['node.heartbeat_interval_ms'] ?? 5000)
  offlineAfterFailures.value = Number(values['node.offline_after_failures'] ?? 3)
  retentionDays.value = Number(values['log.retention_days'] ?? 90)
  uiTitle.value = values['ui.title'] ?? '远程电源管理'
  uiTheme.value = values['ui.theme'] ?? 'auto'
  scriptRiskAcknowledged.value = false
}

async function loadSettings() {
  loading.value = true
  try {
    const result = await api.get<SettingsPayload>('/settings')
    populate(result.values)
  } catch (error) {
    message.error(error instanceof Error ? error.message : '加载系统设置失败')
  } finally {
    loading.value = false
  }
}

function requestScriptEnable(enabled: boolean) {
  if (!enabled) {
    scriptsEnabled.value = false
    scriptRiskAcknowledged.value = false
    return
  }
  if (original.value['security.scripts_enabled'] === 'true') {
    scriptsEnabled.value = true
    scriptRiskAcknowledged.value = true
    return
  }
  dialog.warning({
    title: '启用自定义脚本',
    content:
      '自定义脚本可执行预设的可执行文件并影响主机或受控设备。请确认脚本目录仅管理员可写、不接收来自不可信来源的参数，并了解错误脚本可能造成业务中断。参数将以结构化方式传递，但这不是沙箱隔离。',
    positiveText: '我了解风险并启用',
    negativeText: '保持禁用',
    onMaskClick: () => {
      scriptsEnabled.value = false
    },
    onPositiveClick: () => {
      scriptsEnabled.value = true
      scriptRiskAcknowledged.value = true
    },
  })
}

function validateForm() {
  if (!uiTitle.value.trim() || uiTitle.value.trim().length > 100) {
    return '界面标题必须为 1～100 个字符'
  }
  if (serverPublicUrl.value.trim()) {
    try {
      const parsed = new URL(serverPublicUrl.value.trim())
      if (!['http:', 'https:'].includes(parsed.protocol)) return '公网地址必须使用 http 或 https'
    } catch {
      return '公网地址格式无效'
    }
  }
  const values = [
    ['全局最大脉冲', maxPulse.value, 10, 5000],
    ['默认脉冲', defaultPulse.value, 10, 5000],
    ['强制关机长按', forceOffMs.value, 4000, 6000],
    ['默认探测周期', probeInterval.value, 1000, 3600000],
    ['状态过渡宽限', transitioningGrace.value, 1000, 600000],
    ['节点心跳周期', heartbeatInterval.value, 1000, 60000],
    ['离线判定失败次数', offlineAfterFailures.value, 1, 20],
    ['日志保留天数', retentionDays.value, 1, 3650],
  ] as const
  for (const [label, value, min, max] of values) {
    if (value === null || !Number.isInteger(value) || value < min || value > max) {
      return `${label}必须在 ${min}～${max} 之间`
    }
  }
  if ((defaultPulse.value ?? 0) > (maxPulse.value ?? 0)) {
    return '默认脉冲不能大于全局最大脉冲'
  }
  if (scriptChangePending.value && !scriptRiskAcknowledged.value) {
    return '启用自定义脚本前必须确认风险'
  }
  return ''
}

async function saveSettings() {
  const error = validateForm()
  if (error) {
    message.warning(error)
    return
  }
  saving.value = true
  try {
    const result = await api.put<SettingsPayload>('/settings', {
      values: {
        'server.public_url': serverPublicUrl.value.trim(),
        'security.scripts_enabled': String(scriptsEnabled.value),
        'security.require_confirm_force_off': String(requireConfirmForceOff.value),
        'security.force_off_require_reauth': String(forceOffRequireReauth.value),
        'power.max_pulse_ms': String(maxPulse.value),
        'power.default_pulse_ms': String(defaultPulse.value),
        'power.force_off_ms': String(forceOffMs.value),
        'probe.default_interval_ms': String(probeInterval.value),
        'probe.transitioning_grace_ms': String(transitioningGrace.value),
        'node.heartbeat_interval_ms': String(heartbeatInterval.value),
        'node.offline_after_failures': String(offlineAfterFailures.value),
        'log.retention_days': String(retentionDays.value),
        'ui.title': uiTitle.value.trim(),
        'ui.theme': uiTheme.value,
      },
      acknowledge_script_risk: scriptRiskAcknowledged.value,
    })
    populate(result.values)
    message.success('系统设置已保存并热加载')
  } catch (err) {
    message.error(err instanceof Error ? err.message : '保存系统设置失败')
  } finally {
    saving.value = false
  }
}

onMounted(() => {
  void loadSettings()
})
</script>

<template>
  <div class="page">
    <admin-tabs />

    <header class="page-header">
      <div>
        <h1 class="page-title">系统设置</h1>
        <p class="page-subtitle">仅开放白名单配置项；保存后由服务热加载，无需重启</p>
      </div>
      <div class="row">
        <n-button secondary :loading="loading" @click="loadSettings">重新读取</n-button>
        <n-button type="primary" :loading="saving" :disabled="loading" @click="saveSettings">
          保存设置
        </n-button>
      </div>
    </header>

    <div v-if="loading" class="pd-card pd-card-pad">
      <n-skeleton text :repeat="14" />
    </div>

    <div v-else class="settings-layout">
      <section class="pd-card pd-card-pad stack">
        <div>
          <h2 class="section-title">界面与访问地址</h2>
          <p class="section-subtitle">用于页面标题、主题和节点配网页面展示的外部服务地址</p>
        </div>
        <div class="form-grid">
          <label class="field">
            <span>界面标题</span>
            <n-input v-model:value="uiTitle" :maxlength="100" placeholder="远程电源管理" />
          </label>
          <label class="field">
            <span>界面主题默认值</span>
            <n-select v-model:value="uiTheme" :options="themeOptions" />
          </label>
          <label class="field span-2">
            <span>服务公网地址（可选）</span>
            <n-input
              v-model:value="serverPublicUrl"
              placeholder="例如 http://powerd.local 或 https://power.example.com"
            />
          </label>
        </div>
      </section>

      <section class="pd-card pd-card-pad stack">
        <div>
          <h2 class="section-title">安全策略</h2>
          <p class="section-subtitle">强制关机始终需要管理员权限；前端二次确认可进一步收紧</p>
        </div>
        <div class="setting-row">
          <div>
            <strong>启用自定义脚本驱动</strong>
            <p class="section-subtitle">
              默认禁用。开启后允许管理员配置结构化脚本步骤，不经过 shell 字符串拼接。
            </p>
          </div>
          <n-switch :value="scriptsEnabled" @update:value="requestScriptEnable" />
        </div>
        <n-alert v-if="scriptsEnabled" type="warning" :bordered="false">
          自定义脚本不具备沙箱隔离能力。请限制脚本目录权限，并避免把不可信输入传给脚本。
        </n-alert>
        <n-alert v-if="scriptChangePending" type="error" :bordered="false">
          此操作将开放脚本执行能力，保存前必须明确确认风险。
        </n-alert>
        <div class="setting-row">
          <div>
            <strong>强制关机要求输入设备名称</strong>
            <p class="section-subtitle">在确认弹窗中要求操作者输入完整设备名，降低误操作概率。</p>
          </div>
          <n-switch v-model:value="requireConfirmForceOff" />
        </div>
        <div class="setting-row">
          <div>
            <strong>强制关机要求重新认证</strong>
            <p class="section-subtitle">要求最近完成过密码认证的会话才能执行长按强制关机。</p>
          </div>
          <n-switch v-model:value="forceOffRequireReauth" />
        </div>
      </section>

      <section class="pd-card pd-card-pad stack">
        <div>
          <h2 class="section-title">电源脉冲保护</h2>
          <p class="section-subtitle">所有驱动同时受服务端、节点端和设备配置三层上限约束</p>
        </div>
        <div class="form-grid form-grid-3">
          <label class="field">
            <span>全局最大脉冲 (ms)</span>
            <n-input-number v-model:value="maxPulse" :min="10" :max="5000" :step="50" />
          </label>
          <label class="field">
            <span>默认短脉冲 (ms)</span>
            <n-input-number v-model:value="defaultPulse" :min="10" :max="5000" :step="10" />
          </label>
          <label class="field">
            <span>强制关机长按 (ms)</span>
            <n-input-number v-model:value="forceOffMs" :min="4000" :max="6000" :step="100" />
          </label>
        </div>
        <n-alert type="info" :bordered="false">
          短按开机建议 100～300 ms。强制关机必须为 4000～6000 ms，越界请求直接拒绝，不做静默夹紧。
          ESP32-C3 固件自身仍限制最大 1000 ms 短脉冲。
        </n-alert>
      </section>

      <section class="pd-card pd-card-pad stack">
        <div>
          <h2 class="section-title">状态探测与节点心跳</h2>
          <p class="section-subtitle">调整定时探测、状态过渡和节点离线判定参数</p>
        </div>
        <div class="form-grid">
          <label class="field">
            <span>默认探测周期 (ms)</span>
            <n-input-number v-model:value="probeInterval" :min="1000" :max="3600000" :step="1000" />
          </label>
          <label class="field">
            <span>状态过渡宽限 (ms)</span>
            <n-input-number
              v-model:value="transitioningGrace"
              :min="1000"
              :max="600000"
              :step="1000"
            />
          </label>
          <label class="field">
            <span>节点心跳周期 (ms)</span>
            <n-input-number
              v-model:value="heartbeatInterval"
              :min="1000"
              :max="60000"
              :step="1000"
            />
          </label>
          <label class="field">
            <span>离线判定失败次数</span>
            <n-input-number v-model:value="offlineAfterFailures" :min="1" :max="20" />
          </label>
        </div>
      </section>

      <section class="pd-card pd-card-pad stack">
        <div>
          <h2 class="section-title">日志保留</h2>
          <p class="section-subtitle">日志清理任务按天保留操作记录；机密值不会写入日志</p>
        </div>
        <div class="form-grid">
          <label class="field">
            <span>日志保留天数</span>
            <n-input-number v-model:value="retentionDays" :min="1" :max="3650" />
          </label>
        </div>
      </section>
    </div>
  </div>
</template>

<style scoped>
.settings-layout {
  display: grid;
  gap: 16px;
}

.setting-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 24px;
  padding: 12px 0;
  border-bottom: 1px solid var(--pd-border);
}

.setting-row:last-child {
  border-bottom: 0;
}

.setting-row strong {
  font-size: 13px;
}

.setting-row .section-subtitle {
  max-width: 720px;
}

@media (max-width: 760px) {
  .setting-row {
    align-items: flex-start;
  }
}
</style>
