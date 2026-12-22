<script setup lang="ts">
import { ref, watch } from 'vue'
import { NInput } from 'naive-ui'

const props = withDefaults(
  defineProps<{
    modelValue: unknown
    placeholder?: string
    rows?: number
  }>(),
  { placeholder: '{}', rows: 3 },
)

const emit = defineEmits<{ 'update:modelValue': [value: unknown] }>()
const raw = ref('')
const error = ref('')
let lastEmitted = ''

function format(value: unknown) {
  if (value === undefined) return ''
  try {
    return JSON.stringify(value, null, 2)
  } catch {
    return ''
  }
}

watch(
  () => props.modelValue,
  (value) => {
    const next = format(value)
    if (next !== lastEmitted) raw.value = next
  },
  { immediate: true, deep: true },
)

function onInput(value: string) {
  raw.value = value
  if (!value.trim()) {
    error.value = ''
    lastEmitted = ''
    emit('update:modelValue', {})
    return
  }
  try {
    const parsed = JSON.parse(value)
    error.value = ''
    lastEmitted = format(parsed)
    emit('update:modelValue', parsed)
  } catch {
    error.value = 'JSON 格式无效，当前修改尚未写入配置'
  }
}
</script>

<template>
  <div class="json-field">
    <n-input
      type="textarea"
      :value="raw"
      :rows="rows"
      :placeholder="placeholder"
      class="mono"
      @update:value="onInput"
    />
    <div v-if="error" class="field-error">{{ error }}</div>
  </div>
</template>

<style scoped>
.json-field {
  width: 100%;
}
.field-error {
  margin-top: 4px;
  color: #dc2626;
  font-size: 12px;
}
</style>
