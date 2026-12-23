<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { NAlert, NSelect, NTag } from 'naive-ui'
import { api } from '@/api/client'
import type { ServerGpioPin, ServerGpioPins } from '@/api/types'
import { ACTION_LABELS } from '@/utils/catalog'

const props = defineProps<{
  gpiochip?: string | null
  line?: number | null
  deviceId?: string | null
  label?: string
}>()

const emit = defineEmits<{
  change: [value: { gpiochip: string; line: number } | null]
}>()

const FALLBACK_NOTE =
  'RV06 排针同时提供 3.3V（引脚 1、17）与 5V（引脚 2、4）电源轨。GPIO 逻辑电平为 3.3V：5V 只能给继电器模块线圈供电，严禁接入 GPIO 或电脑主板；继电器触点侧必须保持无源干接点。'

let pinsPromise: Promise<ServerGpioPins> | null = null

function loadPins() {
  if (!pinsPromise) {
    pinsPromise = api.get<ServerGpioPins>('/system/gpio-pins').catch((error) => {
      pinsPromise = null
      throw error
    })
  }
  return pinsPromise
}

const data = ref<ServerGpioPins | null>(null)
const loadError = ref('')

onMounted(async () => {
  try {
    data.value = await loadPins()
  } catch (error) {
    loadError.value = error instanceof Error ? error.message : '未知错误'
  }
})

function normalizeChip(value: string | null | undefined): string {
  const trimmed = (value ?? '').trim()
  if (!trimmed) return ''
  return `/dev/${trimmed.replace(/^\/dev\//, '')}`
}

const currentKey = computed(() => {
  const chip = normalizeChip(props.gpiochip)
  if (!chip || props.line === null || props.line === undefined) return null
  return `${chip}:${props.line}`
})

function pinKey(pin: ServerGpioPin): string | null {
  if (!pin.gpiochip || pin.line === null) return null
  return `${normalizeChip(pin.gpiochip)}:${pin.line}`
}

function assignmentSummary(pin: ServerGpioPin): string {
  return pin.assignments
    .map((item) => {
      if (item.action === 'device_binding') {
        return `${item.device_name}（${item.slot === 'reset' ? '复位' : '电源'}绑定）`
      }
      const action = ACTION_LABELS[item.action] ?? item.action
      return `${item.device_name} · ${action}`
    })
    .filter((item, index, list) => list.indexOf(item) === index)
    .join('、')
}

function usedByOtherDevice(pin: ServerGpioPin): boolean {
  return pin.assignments.some(
    (item) =>
      Boolean(item.device_id) &&
      (!props.deviceId || item.device_id !== props.deviceId),
  )
}

function pinLabel(pin: ServerGpioPin): string {
  const base = `引脚 ${pin.pin ?? '?'} · ${pin.label} · ${pin.gpiochip}:${pin.line}`
  const assigned = assignmentSummary(pin)
  const verified = pin.line_verified ? '' : ' · 未实测'
  return `${base}${verified}${assigned ? ` · ${assigned}` : ''}`
}

const options = computed(() => {
  const pins = data.value?.pins ?? []
  const seen = new Set<string>()
  const items = pins
    .filter((pin) => pin.selectable)
    .map((pin) => {
      const key = pinKey(pin)
      if (!key || seen.has(key)) return null
      seen.add(key)
      return {
        label: pinLabel(pin),
        value: key,
        disabled: usedByOtherDevice(pin),
      }
    })
    .filter((item): item is { label: string; value: string; disabled: boolean } => item !== null)
  if (currentKey.value && !items.some((item) => item.value === currentKey.value)) {
    items.unshift({
      label: `自定义 · ${normalizeChip(props.gpiochip)} line ${props.line}（不在 RV06 引脚模板中）`,
      value: currentKey.value,
      disabled: false,
    })
  }
  return items
})

const selectedPin = computed(() => {
  if (!currentKey.value) return null
  return (data.value?.pins ?? []).find((pin) => pinKey(pin) === currentKey.value) ?? null
})

const selectedHint = computed(() => {
  const pin = selectedPin.value
  if (!pin) return ''
  const parts = [pin.function]
  if (!pin.line_verified) {
    parts.push('本机未实测到该 gpiochip/line，执行前请用 gpioinfo 确认')
  }
  const assigned = assignmentSummary(pin)
  if (assigned) parts.push(`已绑定：${assigned}`)
  return parts.join(' · ')
})

const rails = computed(() => {
  const groups = new Map<string, number[]>()
  for (const pin of data.value?.pins ?? []) {
    if (pin.pin === null || (pin.kind !== 'power' && pin.kind !== 'ground')) continue
    const list = groups.get(pin.label) ?? []
    list.push(pin.pin)
    groups.set(pin.label, list)
  }
  return [...groups.entries()].map(([label, pins]) => ({ label, pins }))
})

function choose(value: string | null) {
  if (!value) {
    emit('change', null)
    return
  }
  const pin = (data.value?.pins ?? []).find((item) => pinKey(item) === value)
  if (!pin || !pin.gpiochip || pin.line === null) {
    emit('change', null)
    return
  }
  emit('change', { gpiochip: normalizeChip(pin.gpiochip), line: pin.line })
}
</script>

<template>
  <div class="server-gpio">
    <n-alert type="info" :show-icon="false" class="logic-note">
      {{ data?.logic_note ?? FALLBACK_NOTE }}
    </n-alert>
    <n-alert v-if="loadError" type="warning" :show-icon="false">
      读取服务端引脚表失败：{{ loadError }}。可手动填写 gpiochip / line，并在设备上用 gpioinfo 确认。
    </n-alert>
    <div v-if="rails.length" class="rail-row">
      <n-tag v-for="rail in rails" :key="rail.label" size="small" :bordered="false">
        {{ rail.label }} · 引脚 {{ rail.pins.join('、') }}
      </n-tag>
    </div>
    <label class="field">
      <span>{{ label ?? '服务端 GPIO 引脚' }}</span>
      <n-select
        :value="currentKey"
        :options="options"
        :loading="!data && !loadError"
        filterable
        clearable
        placeholder="选择鲁班猫排针上的 GPIO（自动填写 gpiochip / line）"
        @update:value="choose"
      />
      <span v-if="selectedHint" class="field-hint">{{ selectedHint }}</span>
      <span v-else class="field-hint">
        3.3V/5V 只作电源轨参考：继电器线圈可接任一电源轨，但控制信号必须是 3.3V 逻辑。
        只列出排针上可自由使用的通用 GPIO（UART/SPI/I2C/PWM 复用引脚需先在设备树中释放）；
        已被其他设备占用的引脚不可重复选择。
      </span>
    </label>
  </div>
</template>

<style scoped>
.server-gpio {
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.logic-note {
  font-size: 12px;
}
.rail-row {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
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
.field-hint {
  font-size: 11px;
  line-height: 1.5;
}
</style>
