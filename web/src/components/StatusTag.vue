<script setup lang="ts">
import { computed } from 'vue'
import { NTag } from 'naive-ui'
import { STATUS_LABELS } from '@/utils/catalog'

const props = defineProps<{ status?: string | null; size?: 'small' | 'medium' | 'large' }>()

const label = computed(() => STATUS_LABELS[props.status ?? ''] ?? props.status ?? '未知')
const type = computed(() => {
  switch (props.status) {
    case 'online':
    case 'success':
      return 'success'
    case 'reachable':
    case 'transitioning':
    case 'running':
      return 'info'
    case 'sleeping':
    case 'queued':
    case 'pending':
      return 'warning'
    case 'offline':
      return 'default'
    case 'error':
    case 'failed':
      return 'error'
    default:
      return 'default'
  }
})
</script>

<template>
  <n-tag :type="type" :size="size ?? 'small'" round :bordered="false">{{ label }}</n-tag>
</template>
