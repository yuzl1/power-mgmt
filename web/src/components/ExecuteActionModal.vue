<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { NAlert, NButton, NInput, NModal, useMessage } from 'naive-ui'
import { api } from '@/api/client'
import type { Device } from '@/api/types'
import { ACTION_LABELS } from '@/utils/catalog'
import { randomUuid } from '@/utils/id'
import { useAuthStore } from '@/stores/auth'

const props = withDefaults(
  defineProps<{
    show: boolean
    device: Device
    actionName: string
    confirmRequired?: boolean
  }>(),
  { confirmRequired: true },
)

const emit = defineEmits<{
  'update:show': [value: boolean]
  executed: []
}>()

const message = useMessage()
const auth = useAuthStore()
const reason = ref('')
const typedDeviceName = ref('')
const submitting = ref(false)

const actionLabel = computed(() => ACTION_LABELS[props.actionName] ?? props.actionName)
const isForceOff = computed(() => props.actionName === 'force_power_off')
const isAdmin = computed(() => auth.isAdmin)
const isHighRisk = computed(() =>
  ['power_off', 'restart', 'force_power_off', 'hard_reset'].includes(props.actionName),
)
const canSubmit = computed(() => {
  if (isForceOff.value) {
    return isAdmin.value && typedDeviceName.value === props.device.name
  }
  return true
})

watch(
  () => props.show,
  (show) => {
    if (show) {
      reason.value = ''
      typedDeviceName.value = ''
    }
  },
)

async function execute() {
  if (!canSubmit.value) return
  submitting.value = true
  try {
    const payload: Record<string, unknown> = {
      confirm: true,
    }
    if (reason.value.trim()) payload.reason = reason.value.trim()
    if (isForceOff.value) payload.confirm_device_name = typedDeviceName.value
    const result = await api.post<{ log_id: number; status: string }>(
      `/devices/${props.device.id}/actions/${props.actionName}/execute`,
      payload,
      {
        headers: {
          'Idempotency-Key': randomUuid(),
        },
      },
    )
    message.success(`${actionLabel.value}已提交（日志 #${result.log_id}）`)
    emit('update:show', false)
    emit('executed')
  } catch (error) {
    message.error(error instanceof Error ? error.message : `${actionLabel.value}失败`)
  } finally {
    submitting.value = false
  }
}
</script>

<template>
  <n-modal
    :show="show"
    preset="card"
    :title="`确认执行 · ${actionLabel}`"
    style="width: min(520px, 94vw)"
    :mask-closable="false"
    @update:show="(value: boolean) => emit('update:show', value)"
  >
    <div class="stack">
      <div class="target-card">
        <span class="muted">目标设备</span>
        <strong>{{ device.name }}</strong>
        <span class="muted">{{ device.description || '未填写描述' }}</span>
      </div>

      <n-alert v-if="isForceOff" type="error" title="不可逆的硬件长按">
        将绕过操作系统直接长按电源键，未保存的数据可能丢失。只有管理员可以执行此操作。
        请输入完整设备名称以确认。
      </n-alert>
      <n-alert v-else-if="isHighRisk" type="warning">
        此操作会影响设备当前运行状态。请确认没有正在进行的保存、构建或其他关键任务。
      </n-alert>
      <n-alert v-else type="info">
        将通过已配置的步骤执行“{{ actionLabel }}”。重复点击会受设备级互斥锁保护。
      </n-alert>

      <label v-if="isForceOff" class="field">
        <span>输入设备名称“{{ device.name }}”</span>
        <n-input
          v-model:value="typedDeviceName"
          :placeholder="device.name"
          autocomplete="off"
        />
      </label>

      <label class="field">
        <span>操作原因 / 工单号（可选，最多 500 字）</span>
        <n-input
          v-model:value="reason"
          type="textarea"
          :rows="2"
          :maxlength="500"
          show-count
          placeholder="例如：发布维护窗口 / OPS-1234"
        />
      </label>
    </div>

    <template #footer>
      <div class="row" style="justify-content: flex-end">
        <n-button @click="emit('update:show', false)">取消</n-button>
        <n-button
          :type="isForceOff ? 'error' : isHighRisk ? 'warning' : 'primary'"
          :loading="submitting"
          :disabled="!canSubmit"
          @click="execute"
        >
          确认{{ actionLabel }}
        </n-button>
      </div>
    </template>
  </n-modal>
</template>

<style scoped>
.target-card {
  display: flex;
  flex-direction: column;
  gap: 3px;
  padding: 13px 15px;
  border-radius: 10px;
  border: 1px solid var(--pd-border);
  background: color-mix(in srgb, var(--pd-panel-solid) 75%, transparent);
}
.target-card .muted {
  font-size: 11px;
}
.field {
  display: flex;
  flex-direction: column;
  gap: 6px;
  font-size: 12px;
  font-weight: 600;
  color: var(--pd-muted);
}
</style>
