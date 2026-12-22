<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import {
  NButton,
  NDrawer,
  NDrawerContent,
  NDropdown,
  NInput,
  NModal,
  NTooltip,
  useMessage,
} from 'naive-ui'
import { api } from '@/api/client'
import { useAuthStore } from '@/stores/auth'
import { useRealtimeStore } from '@/stores/realtime'
import { useUiStore } from '@/stores/ui'

const route = useRoute()
const router = useRouter()
const auth = useAuthStore()
const realtime = useRealtimeStore()
const ui = useUiStore()
const message = useMessage()

const drawerOpen = ref(false)
const passwordModal = ref(false)
const currentPassword = ref('')
const newPassword = ref('')
const confirmPassword = ref('')
const savingPassword = ref(false)

const navItems = computed(() => {
  const items = [
    { to: '/', label: '仪表盘', icon: '▦', exact: true },
    { to: '/devices', label: '设备管理', icon: '▣' },
    { to: '/nodes', label: 'ESP32-C3 节点', icon: '◈' },
    { to: '/topology', label: '网络与引脚拓扑', icon: '⌘' },
    { to: '/logs', label: '操作日志', icon: '☰' },
  ]
  if (auth.isAdmin) {
    items.push(
      { to: '/settings', label: '系统设置', icon: '⚙' },
      { to: '/users', label: '用户管理', icon: '◎' },
      { to: '/secrets', label: '机密管理', icon: '◇' },
    )
  }
  return items
})

const wsLabel = computed(() => {
  if (realtime.status === 'connected') return '实时连接'
  if (realtime.status === 'connecting') return '连接中'
  return '已断开'
})

const userMenu = [
  { label: '修改密码', key: 'password' },
  { label: '退出登录', key: 'logout' },
]

function isActive(to: string, exact?: boolean) {
  if (exact) return route.path === to
  return route.path === to || route.path.startsWith(`${to}/`)
}

function navigate(to: string) {
  drawerOpen.value = false
  void router.push(to)
}

async function handleUserMenu(key: string) {
  if (key === 'password') {
    passwordModal.value = true
    return
  }
  if (key === 'logout') {
    realtime.reset()
    await auth.logout()
    await router.push('/login')
  }
}

async function submitPassword() {
  if (newPassword.value.length < 8) {
    message.warning('新密码至少 8 个字符')
    return
  }
  if (newPassword.value !== confirmPassword.value) {
    message.warning('两次输入的新密码不一致')
    return
  }
  savingPassword.value = true
  try {
    await api.post('/auth/change-password', {
      current_password: currentPassword.value,
      new_password: newPassword.value,
    })
    message.success('密码已修改，其他会话已失效')
    passwordModal.value = false
    currentPassword.value = ''
    newPassword.value = ''
    confirmPassword.value = ''
  } catch (error) {
    message.error(error instanceof Error ? error.message : '修改密码失败')
  } finally {
    savingPassword.value = false
  }
}

watch(
  () => auth.user?.id,
  (id) => {
    if (id) {
      void realtime.connect()
    } else {
      realtime.reset()
    }
  },
  { immediate: true },
)

onMounted(() => {
  if (auth.isAuthenticated) void realtime.connect()
})
</script>

<template>
  <div class="shell">
    <aside class="sidebar">
      <div class="brand">
        <div class="brand-mark">P</div>
        <div>
          <div class="brand-name">PowerDeck</div>
          <div class="brand-sub">ARM 电源控制台</div>
        </div>
      </div>

      <nav class="nav">
        <button
          v-for="item in navItems"
          :key="item.to"
          class="nav-item"
          :class="{ active: isActive(item.to, item.exact) }"
          type="button"
          @click="navigate(item.to)"
        >
          <span class="nav-icon">{{ item.icon }}</span>
          <span>{{ item.label }}</span>
        </button>
      </nav>

      <div class="sidebar-footer">
        <div class="safety-note">
          <strong>安全提示</strong>
          <span>继电器触点仅使用无源干接点，禁止向电脑主板或电源键注入电压。</span>
        </div>
        <div class="version">powerd v0.1.0</div>
      </div>
    </aside>

    <n-drawer v-model:show="drawerOpen" placement="left" :width="280">
      <n-drawer-content :native-scrollbar="false">
        <div class="brand drawer-brand">
          <div class="brand-mark">P</div>
          <div>
            <div class="brand-name">PowerDeck</div>
            <div class="brand-sub">ARM 电源控制台</div>
          </div>
        </div>
        <nav class="nav">
          <button
            v-for="item in navItems"
            :key="item.to"
            class="nav-item"
            :class="{ active: isActive(item.to, item.exact) }"
            type="button"
            @click="navigate(item.to)"
          >
            <span class="nav-icon">{{ item.icon }}</span>
            <span>{{ item.label }}</span>
          </button>
        </nav>
      </n-drawer-content>
    </n-drawer>

    <div class="main">
      <header class="topbar">
        <div class="row">
          <button class="menu-btn" type="button" aria-label="打开菜单" @click="drawerOpen = true">
            ☰
          </button>
          <div>
            <div class="topbar-title">{{ route.meta.title ?? 'PowerDeck' }}</div>
            <div class="topbar-sub">鲁班猫 RV1106 · 多设备远程电源管理</div>
          </div>
        </div>

        <div class="row topbar-actions">
          <n-tooltip>
            <template #trigger>
              <span class="ws-pill" :class="realtime.status">
                <span class="ws-dot" />
                {{ wsLabel }}
              </span>
            </template>
            实时事件使用一次性 WebSocket ticket，断线后指数退避重连
          </n-tooltip>
          <n-button quaternary circle :title="ui.dark ? '切换浅色' : '切换深色'" @click="ui.toggle">
            {{ ui.dark ? '☀' : '☾' }}
          </n-button>
          <n-dropdown :options="userMenu" trigger="click" @select="handleUserMenu">
            <n-button quaternary class="user-btn">
              <span class="avatar">{{ auth.user?.username?.slice(0, 1).toUpperCase() }}</span>
              <span class="user-meta">
                <span>{{ auth.user?.username }}</span>
                <span class="role-text">{{ auth.user?.role }}</span>
              </span>
            </n-button>
          </n-dropdown>
        </div>
      </header>

      <main class="content">
        <router-view />
      </main>
    </div>

    <n-modal v-model:show="passwordModal" preset="card" title="修改密码" style="width: min(440px, 92vw)">
      <div class="stack">
        <n-input
          v-model:value="currentPassword"
          type="password"
          show-password-on="click"
          placeholder="当前密码"
        />
        <n-input
          v-model:value="newPassword"
          type="password"
          show-password-on="click"
          placeholder="新密码（至少 8 位）"
        />
        <n-input
          v-model:value="confirmPassword"
          type="password"
          show-password-on="click"
          placeholder="确认新密码"
          @keyup.enter="submitPassword"
        />
        <div class="row" style="justify-content: flex-end">
          <n-button @click="passwordModal = false">取消</n-button>
          <n-button type="primary" :loading="savingPassword" @click="submitPassword">保存</n-button>
        </div>
      </div>
    </n-modal>
  </div>
</template>

<style scoped>
.shell {
  min-height: 100vh;
  display: flex;
}
.sidebar {
  width: 246px;
  flex: 0 0 246px;
  height: 100vh;
  position: sticky;
  top: 0;
  padding: 20px 14px;
  display: flex;
  flex-direction: column;
  background: var(--pd-panel);
  border-right: 1px solid var(--pd-border);
  backdrop-filter: blur(18px);
  z-index: 10;
}
.brand {
  display: flex;
  align-items: center;
  gap: 11px;
  padding: 6px 10px 20px;
}
.drawer-brand {
  padding: 0 0 18px;
}
.brand-mark {
  width: 38px;
  height: 38px;
  border-radius: 12px;
  display: grid;
  place-items: center;
  color: #fff;
  font-size: 20px;
  font-weight: 800;
  background: linear-gradient(145deg, #0f766e, #0891b2);
  box-shadow: 0 6px 16px rgba(15, 118, 110, 0.28);
}
.brand-name {
  font-size: 16px;
  font-weight: 800;
  letter-spacing: -0.02em;
}
.brand-sub {
  margin-top: 2px;
  color: var(--pd-muted);
  font-size: 11px;
}
.nav {
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.nav-item {
  width: 100%;
  border: 0;
  background: transparent;
  color: var(--pd-muted);
  text-align: left;
  padding: 11px 12px;
  border-radius: 10px;
  display: flex;
  align-items: center;
  gap: 10px;
  font-size: 13px;
  font-weight: 600;
  cursor: pointer;
  transition: 0.16s ease;
}
.nav-item:hover {
  color: var(--pd-text);
  background: rgba(148, 163, 184, 0.09);
}
.nav-item.active {
  color: var(--pd-accent);
  background: var(--pd-accent-soft);
}
.nav-icon {
  width: 20px;
  text-align: center;
  font-size: 15px;
}
.sidebar-footer {
  margin-top: auto;
  padding: 12px 8px 4px;
}
.safety-note {
  padding: 11px;
  border: 1px solid rgba(245, 158, 11, 0.28);
  border-radius: 10px;
  background: rgba(245, 158, 11, 0.07);
  font-size: 11px;
  line-height: 1.55;
  color: var(--pd-muted);
}
.safety-note strong {
  display: block;
  color: #d97706;
  margin-bottom: 3px;
}
.version {
  margin-top: 10px;
  text-align: center;
  color: var(--pd-muted);
  font-size: 10px;
}
.main {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
}
.topbar {
  height: 72px;
  padding: 0 28px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 14px;
  border-bottom: 1px solid var(--pd-border);
  background: color-mix(in srgb, var(--pd-bg) 80%, transparent);
  backdrop-filter: blur(14px);
  position: sticky;
  top: 0;
  z-index: 8;
}
.topbar-title {
  font-size: 15px;
  font-weight: 700;
}
.topbar-sub {
  margin-top: 2px;
  color: var(--pd-muted);
  font-size: 11px;
}
.topbar-actions {
  flex-wrap: nowrap;
  gap: 6px;
}
.menu-btn {
  display: none;
  border: 1px solid var(--pd-border);
  background: var(--pd-panel);
  color: var(--pd-text);
  width: 36px;
  height: 36px;
  border-radius: 9px;
  cursor: pointer;
}
.ws-pill {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 5px 9px;
  border-radius: 99px;
  font-size: 11px;
  color: var(--pd-muted);
  background: rgba(148, 163, 184, 0.12);
  white-space: nowrap;
}
.ws-dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: #94a3b8;
}
.ws-pill.connected {
  color: #059669;
  background: rgba(16, 185, 129, 0.12);
}
.ws-pill.connected .ws-dot {
  background: #10b981;
  box-shadow: 0 0 0 3px rgba(16, 185, 129, 0.14);
}
.ws-pill.connecting .ws-dot {
  background: #f59e0b;
}
.user-btn {
  height: 42px;
  padding: 0 8px;
}
.avatar {
  width: 28px;
  height: 28px;
  border-radius: 50%;
  display: inline-grid;
  place-items: center;
  background: var(--pd-accent-soft);
  color: var(--pd-accent);
  font-weight: 800;
  font-size: 12px;
}
.user-meta {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  line-height: 1.15;
  font-size: 12px;
}
.role-text {
  font-size: 10px;
  color: var(--pd-muted);
  text-transform: uppercase;
  margin-top: 2px;
}
.content {
  min-width: 0;
  flex: 1;
}
@media (max-width: 900px) {
  .sidebar {
    display: none;
  }
  .menu-btn {
    display: inline-grid;
    place-items: center;
  }
  .topbar {
    padding: 0 14px;
    height: 64px;
  }
  .topbar-sub {
    display: none;
  }
  .user-meta {
    display: none;
  }
  .ws-pill {
    font-size: 0;
    padding: 7px;
  }
}
</style>
