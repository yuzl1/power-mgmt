<script setup lang="ts">
import { computed, onMounted } from 'vue'
import {
  NConfigProvider,
  NDialogProvider,
  NGlobalStyle,
  NMessageProvider,
  NNotificationProvider,
  darkTheme,
  dateZhCN,
  zhCN,
  type GlobalThemeOverrides,
} from 'naive-ui'
import { useRoute } from 'vue-router'
import { useAuthStore } from '@/stores/auth'
import { useUiStore } from '@/stores/ui'
import AppShell from '@/components/AppShell.vue'

const route = useRoute()
const auth = useAuthStore()
const ui = useUiStore()

const theme = computed(() => (ui.dark ? darkTheme : null))
const themeOverrides: GlobalThemeOverrides = {
  common: {
    primaryColor: '#0f766e',
    primaryColorHover: '#0d9488',
    primaryColorPressed: '#115e59',
    primaryColorSuppl: '#14b8a6',
    borderRadius: '8px',
  },
  Button: {
    borderRadiusMedium: '8px',
    fontWeight: '600',
  },
  Card: {
    borderRadius: '14px',
  },
  DataTable: {
    borderRadius: '10px',
  },
}

onMounted(() => {
  ui.applyTheme()
})
</script>

<template>
  <n-config-provider
    :theme="theme"
    :theme-overrides="themeOverrides"
    :locale="zhCN"
    :date-locale="dateZhCN"
  >
    <n-global-style />
    <n-notification-provider placement="top-right">
      <n-message-provider>
        <n-dialog-provider>
          <router-view v-if="route.meta.public" />
          <app-shell v-else />
        </n-dialog-provider>
      </n-message-provider>
    </n-notification-provider>
  </n-config-provider>
</template>
