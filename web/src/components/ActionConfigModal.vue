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
import type { Device, DeviceAction, NodeView, SecretMeta } from '@/api/types'
import { ACTION_LABELS, DRIVER_OPTIONS } from '@/utils/catalog'
import { defaultDriverConfig } from '@/utils/driverConfigs'
import { parseJsonSafe, prettyJson } from '@/utils/format'
import DriverFields from './DriverFields.vue'

interface EditableStep {
  driver_type: string
  config: Record<string, any>
  wait_after_ms: number
  timeout_ms: number
  continue_on_error: boolean
}

interface DryRunStep {
  seq: number
  driver: string
  valid: boolean
  ok: boolean
  detail?: unknown
  error?: string
}

const props = defineProps<{
  show: boolean
  device: Device
  actionName: string
  existing: DeviceAction | null
  nodes: NodeView[]
  secrets: SecretMeta[]
  scriptsEnabled: boolean
}>()

const emit = defineEmits<{
  'update:show': [value: boolean]
  saved: []
}>()

const message = useMessage()
const saving = ref(false)
const testing = ref(false)
const dryRunResults = ref<DryRunStep[] | null>(null)
const dryRunOk = ref(false)

const form = reactive({
  enabled: true,
  confirm_required: true,
  timeout_ms: 20000,
  steps: [] as EditableStep[],
})

const title = computed(() => `配置动作 · ${ACTION_LABELS[props.actionName] ?? props.actionName}`)
const isForceOff = computed(() => props.actionName === 'force_power_off')

const driverOptions = computed(() =>
  DRIVER_OPTIONS.filter(
    (item) => item.value !== 'custom_script' || props.scriptsEnabled,
  ),
)

function defaultDriverForAction() {
  if (props.actionName === 'power_off' || props.actionName === 'restart') {
    return 'ssh'
  }
  if (props.nodes.some((node) => node.channels.length > 0)) {
    return 'esp32c3_node'
  }
  return props.actionName === 'hard_reset' ? 'local_gpio' : 'local_gpio'
}

function newStep(): EditableStep {
  const driver = defaultDriverForAction()
  const config = defaultDriverConfig(driver, props.nodes)
  if (driver === 'local_gpio') {
    const [gpiochip, line] =
      props.actionName === 'hard_reset'
        ? [props.device.reset_local_gpiochip, props.device.reset_local_line]
        : [props.device.power_local_gpiochip, props.device.power_local_line]
    if (gpiochip && line !== null) {
      config.gpiochip = gpiochip
      config.line = line
    }
  }
  return {
    driver_type: driver,
    config,
    wait_after_ms: 0,
    timeout_ms: 10000,
    continue_on_error: false,
  }
}

function initialize() {
  dryRunResults.value = null
  const existing = props.existing
  form.enabled = existing?.enabled ?? true
  form.confirm_required = existing?.confirm_required ?? true
  form.timeout_ms = existing?.timeout_ms ?? 20000
  if (existing && existing.steps.length > 0) {
    form.steps = existing.steps.map((step) => ({
      driver_type: step.driver_type,
      config: parseJsonSafe<Record<string, any>>(step.config, {}),
      wait_after_ms: step.wait_after_ms,
      timeout_ms: step.timeout_ms,
      continue_on_error: step.continue_on_error,
    }))
  } else {
    form.steps = [newStep()]
  }
  if (isForceOff.value) {
    form.confirm_required = true
    for (const step of form.steps) step.continue_on_error = false
  }
}

watch(
  () => props.show,
  (show) => {
    if (show) initialize()
  },
  { immediate: true },
)

function addStep() {
  if (form.steps.length >= 16) {
    message.warning('最多支持 16 个步骤')
    return
  }
  form.steps.push(newStep())
}

function removeStep(index: number) {
  form.steps.splice(index, 1)
}

function moveStep(index: number, direction: -1 | 1) {
  const target = index + direction
  if (target < 0 || target >= form.steps.length) return
  const [item] = form.steps.splice(index, 1)
  form.steps.splice(target, 0, item)
}

function changeDriver(step: EditableStep, driver: string) {
  step.driver_type = driver
  step.config = defaultDriverConfig(driver, props.nodes)
  if (driver === 'custom_script' && !props.scriptsEnabled) {
    step.driver_type = 'local_gpio'
    step.config = defaultDriverConfig('local_gpio', props.nodes)
    message.warning('自定义脚本当前已禁用，请先在系统设置中开启并确认风险')
  }
  if (isForceOff.value) step.continue_on_error = false
}

function validateBeforeSave() {
  if (form.timeout_ms < 100 || form.timeout_ms > 120000) {
    return '动作超时必须在 100～120000 ms 之间'
  }
  if (form.steps.length === 0) return '至少需要一个执行步骤'
  if (form.steps.length > 16) return '最多支持 16 个步骤'
  for (let index = 0; index < form.steps.length; index += 1) {
    const step = form.steps[index]
    if (step.driver_type === 'esp32c3_node') {
      if (!step.config.node_id) return `步骤 ${index + 1}：请选择 ESP32-C3 节点`
      if (!props.nodes.some((node) => node.id === step.config.node_id)) {
        return `步骤 ${index + 1}：所选节点不存在，请重新选择`
      }
    }
    if (step.timeout_ms < 100 || step.timeout_ms > 120000) {
      return `步骤 ${index + 1}：超时必须在 100～120000 ms 之间`
    }
    if (step.wait_after_ms < 0 || step.wait_after_ms > 60000) {
      return `步骤 ${index + 1}：步骤后等待必须在 0～60000 ms 之间`
    }
  }
  return ''
}

async function save(showMessage = true) {
  const validation = validateBeforeSave()
  if (validation) {
    message.warning(validation)
    return false
  }
  saving.value = true
  dryRunResults.value = null
  try {
    await api.put(`/devices/${props.device.id}/actions/${props.actionName}`, {
      enabled: form.enabled,
      confirm_required: isForceOff.value ? true : form.confirm_required,
      timeout_ms: form.timeout_ms,
      steps: form.steps.map((step) => ({
        driver_type: step.driver_type,
        config: step.config,
        wait_after_ms: step.wait_after_ms,
        timeout_ms: step.timeout_ms,
        continue_on_error: isForceOff.value ? false : step.continue_on_error,
      })),
    })
    if (showMessage) message.success('动作配置已保存并热加载')
    emit('saved')
    return true
  } catch (error) {
    message.error(error instanceof Error ? error.message : '保存动作失败')
    return false
  } finally {
    saving.value = false
  }
}

async function saveAndTest() {
  const saved = await save(false)
  if (!saved) return
  testing.value = true
  try {
    const result = await api.post<{ ok: boolean; steps: DryRunStep[] }>(
      `/devices/${props.device.id}/actions/${props.actionName}/dry-run`,
    )
    dryRunResults.value = result.steps
    dryRunOk.value = result.ok
    if (result.ok) message.success('全部步骤自检通过（未触发实际脉冲）')
    else message.warning('自检完成，部分步骤未通过，请查看结果')
  } catch (error) {
    message.error(error instanceof Error ? error.message : '自检失败')
  } finally {
    testing.value = false
  }
}

function close() {
  emit('update:show', false)
}
</script>

<template>
  <n-modal
    :show="show"
    preset="card"
    :title="title"
    style="width: min(920px, 96vw)"
    :mask-closable="false"
    @update:show="(value: boolean) => emit('update:show', value)"
  >
    <div class="stack">
      <n-alert v-if="actionName === 'force_power_off'" type="error" title="高风险硬件长按">
        强制关机会让 POWER SW 连续保持有效 4～6 秒，绕过操作系统正常关机流程，可能导致未保存数据丢失。
        必须在设备基础配置中设置独立的安全长按时长，并且仅管理员可执行。
      </n-alert>
      <n-alert v-if="actionName === 'power_off' || actionName === 'restart'" type="info">
        正常关机 / 正常重启优先使用 SSH 系统命令；硬件脉冲只作为独立配置的兜底步骤。
      </n-alert>
      <n-alert v-if="actionName === 'power_on'" type="info">
        短按默认 100～300 ms；节点和本地驱动均会限制最大脉冲，并在超时、异常或请求结束后恢复常态电平。
      </n-alert>

      <div class="base-grid">
        <label class="field switch-field">
          <span>启用该动作</span>
          <n-switch v-model:value="form.enabled" />
        </label>
        <label class="field switch-field">
          <span>执行前二次确认</span>
          <n-switch v-model:value="form.confirm_required" :disabled="isForceOff" />
        </label>
        <label class="field">
          <span>动作总超时 (ms)</span>
          <n-input-number v-model:value="form.timeout_ms" :min="100" :max="120000" />
        </label>
      </div>

      <div class="row-between">
        <div>
          <div class="card-title">顺序执行步骤</div>
          <div class="muted small">按顺序执行；每步可设置独立驱动、超时与后续等待。当前 {{ form.steps.length }} 步。</div>
        </div>
        <n-button secondary type="primary" @click="addStep">＋ 添加步骤</n-button>
      </div>

      <div v-if="form.steps.length === 0" class="empty-state pd-card">尚未添加步骤。</div>

      <div v-for="(step, index) in form.steps" :key="index" class="step-card">
        <div class="row-between step-head">
          <div class="row">
            <span class="step-index">{{ index + 1 }}</span>
            <strong>步骤 {{ index + 1 }}</strong>
            <n-tag size="small" :bordered="false">{{ DRIVER_OPTIONS.find((d) => d.value === step.driver_type)?.label ?? step.driver_type }}</n-tag>
          </div>
          <div class="row">
            <n-button size="tiny" quaternary :disabled="index === 0" @click="moveStep(index, -1)">上移</n-button>
            <n-button size="tiny" quaternary :disabled="index === form.steps.length - 1" @click="moveStep(index, 1)">下移</n-button>
            <n-button size="tiny" quaternary type="error" @click="removeStep(index)">删除</n-button>
          </div>
        </div>

        <div class="grid grid-2">
          <label class="field">
            <span>驱动类型</span>
            <n-select
              :value="step.driver_type"
              :options="driverOptions"
              @update:value="(value: string) => changeDriver(step, value)"
            />
          </label>
          <label class="field">
            <span>步骤超时 (ms)</span>
            <n-input-number v-model:value="step.timeout_ms" :min="100" :max="120000" />
          </label>
        </div>

        <driver-fields
          :driver="step.driver_type"
          :model-value="step.config"
          :nodes="nodes"
          :secrets="secrets"
          :device-id="device.id"
          @update:model-value="(value) => (step.config = value)"
        />

        <div class="step-options">
          <label class="field">
            <span>步骤完成后等待 (ms)</span>
            <n-input-number v-model:value="step.wait_after_ms" :min="0" :max="60000" />
          </label>
          <label class="field switch-field">
            <span>失败后继续下一步</span>
            <n-switch v-model:value="step.continue_on_error" :disabled="isForceOff" />
          </label>
        </div>
      </div>

      <div v-if="dryRunResults" class="dry-run-box" :class="{ ok: dryRunOk }">
        <div class="card-title">{{ dryRunOk ? '自检通过' : '自检存在异常' }}</div>
        <div v-for="item in dryRunResults" :key="item.seq" class="dry-run-item">
          <span class="dry-status">{{ item.valid && item.ok ? '✓' : '✕' }}</span>
          <div>
            <strong>步骤 {{ item.seq + 1 }} · {{ DRIVER_OPTIONS.find((d) => d.value === item.driver)?.label ?? item.driver }}</strong>
            <pre v-if="item.error" class="code-block">{{ item.error }}</pre>
            <pre v-else class="code-block">{{ prettyJson(item.detail) }}</pre>
          </div>
        </div>
      </div>
    </div>

    <template #footer>
      <div class="row-between modal-footer">
        <n-button tertiary :loading="testing" :disabled="saving" @click="saveAndTest">
          保存并自检
        </n-button>
        <div class="row">
          <n-button @click="close">取消</n-button>
          <n-button type="primary" :loading="saving" @click="save()">保存动作</n-button>
        </div>
      </div>
    </template>
  </n-modal>
</template>

<style scoped>
.base-grid {
  display: grid;
  grid-template-columns: 1fr 1fr 1.2fr;
  gap: 14px;
  align-items: end;
}
.field {
  display: flex;
  flex-direction: column;
  gap: 6px;
  color: var(--pd-muted);
  font-size: 12px;
  font-weight: 600;
}
.switch-field {
  min-height: 34px;
  justify-content: flex-end;
  align-items: flex-start;
}
.small {
  font-size: 12px;
  margin-top: 3px;
}
.step-card {
  padding: 16px;
  border: 1px solid var(--pd-border);
  border-radius: 12px;
  display: flex;
  flex-direction: column;
  gap: 14px;
  background: color-mix(in srgb, var(--pd-panel-solid) 72%, transparent);
}
.step-head {
  padding-bottom: 10px;
  border-bottom: 1px dashed var(--pd-border);
}
.step-index {
  width: 24px;
  height: 24px;
  border-radius: 50%;
  display: grid;
  place-items: center;
  background: var(--pd-accent-soft);
  color: var(--pd-accent);
  font-size: 12px;
  font-weight: 800;
}
.step-options {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 14px;
  align-items: end;
}
.dry-run-box {
  padding: 14px;
  border-radius: 12px;
  border: 1px solid rgba(220, 38, 38, 0.25);
  background: rgba(220, 38, 38, 0.05);
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.dry-run-box.ok {
  border-color: rgba(16, 185, 129, 0.3);
  background: rgba(16, 185, 129, 0.06);
}
.dry-run-item {
  display: grid;
  grid-template-columns: 22px 1fr;
  gap: 8px;
}
.dry-status {
  font-weight: 800;
  color: var(--pd-accent);
}
.modal-footer {
  width: 100%;
}
@media (max-width: 680px) {
  .base-grid,
  .step-options {
    grid-template-columns: minmax(0, 1fr);
  }
}
</style>
