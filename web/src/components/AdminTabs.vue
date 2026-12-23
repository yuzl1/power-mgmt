<script setup lang="ts">
import { useRoute, useRouter } from 'vue-router'

const route = useRoute()
const router = useRouter()

const tabs = [
  { path: '/settings', label: '系统设置' },
  { path: '/users', label: '用户' },
  { path: '/secrets', label: '机密' },
  { path: '/maintenance', label: '维护' },
]
</script>

<template>
  <nav class="admin-tabs" aria-label="管理设置">
    <button
      v-for="tab in tabs"
      :key="tab.path"
      type="button"
      class="admin-tab"
      :class="{ active: route.path === tab.path }"
      @click="router.push(tab.path)"
    >
      {{ tab.label }}
    </button>
  </nav>
</template>

<style scoped>
.admin-tabs {
  display: inline-flex;
  gap: 4px;
  padding: 4px;
  margin-bottom: 18px;
  border-radius: 11px;
  border: 1px solid var(--pd-border);
  background: color-mix(in srgb, var(--pd-panel-solid) 70%, transparent);
}
.admin-tab {
  border: 0;
  background: transparent;
  color: var(--pd-muted);
  padding: 7px 15px;
  border-radius: 8px;
  font-size: 13px;
  font-weight: 650;
  cursor: pointer;
  transition: 0.15s ease;
}
.admin-tab:hover {
  color: var(--pd-text);
}
.admin-tab.active {
  color: var(--pd-accent);
  background: var(--pd-accent-soft);
}
</style>
