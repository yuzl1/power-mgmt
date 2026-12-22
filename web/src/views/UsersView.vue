<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue'
import {
  NAlert,
  NButton,
  NInput,
  NModal,
  NSelect,
  NSkeleton,
  NSwitch,
  NTag,
  useDialog,
  useMessage,
} from 'naive-ui'
import { api } from '@/api/client'
import type { Role, User } from '@/api/types'
import { useAuthStore } from '@/stores/auth'
import { formatDateTime } from '@/utils/format'

const message = useMessage()
const dialog = useDialog()
const auth = useAuthStore()

const loading = ref(true)
const saving = ref(false)
const users = ref<User[]>([])

const editor = reactive({
  show: false,
  mode: 'create' as 'create' | 'edit',
  user: null as User | null,
  username: '',
  role: 'operator' as Role,
  disabled: false,
  password: '',
  confirmPassword: '',
})

const passwordModal = reactive({
  show: false,
  user: null as User | null,
  password: '',
  confirmPassword: '',
})

const roleOptions: Array<{ label: string; value: Role }> = [
  { label: '管理员 · 全部权限', value: 'admin' },
  { label: '操作员 · 执行电源动作', value: 'operator' },
  { label: '只读用户 · 查看状态与日志', value: 'viewer' },
]

const activeAdminCount = computed(
  () => users.value.filter((user) => user.role === 'admin' && !user.disabled).length,
)

function roleLabel(role: string) {
  return roleOptions.find((item) => item.value === role)?.label.split(' · ')[0] ?? role
}

function roleTagType(role: string): 'error' | 'warning' | 'info' {
  if (role === 'admin') return 'error'
  if (role === 'operator') return 'warning'
  return 'info'
}

async function loadUsers() {
  loading.value = true
  try {
    const result = await api.get<{ items: User[] }>('/users')
    users.value = result.items
  } catch (error) {
    message.error(error instanceof Error ? error.message : '加载用户失败')
  } finally {
    loading.value = false
  }
}

function resetEditor() {
  editor.user = null
  editor.username = ''
  editor.role = 'operator'
  editor.disabled = false
  editor.password = ''
  editor.confirmPassword = ''
}

function openCreate() {
  resetEditor()
  editor.mode = 'create'
  editor.show = true
}

function openEdit(user: User) {
  resetEditor()
  editor.mode = 'edit'
  editor.user = user
  editor.username = user.username
  editor.role = user.role
  editor.disabled = user.disabled
  editor.show = true
}

async function saveUser() {
  const password = editor.password
  if (editor.mode === 'create') {
    const username = editor.username.trim()
    if (!/^[A-Za-z0-9_.-]{3,64}$/.test(username)) {
      message.warning('用户名需为 3～64 位字母、数字、点、下划线或短横线')
      return
    }
    if (password.length < 8) {
      message.warning('密码至少 8 个字符')
      return
    }
    if (password !== editor.confirmPassword) {
      message.warning('两次输入的密码不一致')
      return
    }
  }

  saving.value = true
  try {
    if (editor.mode === 'create') {
      await api.post('/users', {
        username: editor.username.trim(),
        password,
        role: editor.role,
      })
      message.success('用户已创建')
    } else if (editor.user) {
      const target = editor.user
      await api.patch(`/users/${target.id}`, {
        role: editor.role,
        disabled: editor.disabled,
      })
      if (target.id === auth.user?.id) {
        await auth.refreshUser()
      }
      message.success('用户已更新')
    }
    editor.show = false
    resetEditor()
    await loadUsers()
  } catch (error) {
    message.error(error instanceof Error ? error.message : '保存用户失败')
  } finally {
    saving.value = false
  }
}

function openPasswordReset(user: User) {
  passwordModal.user = user
  passwordModal.password = ''
  passwordModal.confirmPassword = ''
  passwordModal.show = true
}

async function resetPassword() {
  if (!passwordModal.user) return
  if (passwordModal.password.length < 8) {
    message.warning('新密码至少 8 个字符')
    return
  }
  if (passwordModal.password !== passwordModal.confirmPassword) {
    message.warning('两次输入的新密码不一致')
    return
  }
  saving.value = true
  try {
    await api.patch(`/users/${passwordModal.user.id}`, {
      password: passwordModal.password,
    })
    passwordModal.password = ''
    passwordModal.confirmPassword = ''
    passwordModal.show = false
    message.success('密码已重置，该用户的所有会话已失效')
    if (passwordModal.user.id === auth.user?.id) {
      await auth.logout()
      window.location.assign('/login')
    }
  } catch (error) {
    message.error(error instanceof Error ? error.message : '重置密码失败')
  } finally {
    saving.value = false
  }
}

async function toggleDisabled(user: User, disabled: boolean) {
  if (user.id === auth.user?.id) {
    message.warning('不能在当前会话中禁用自己')
    return
  }
  try {
    await api.patch(`/users/${user.id}`, { disabled })
    message.success(disabled ? '用户已禁用，现有会话已失效' : '用户已启用')
    await loadUsers()
  } catch (error) {
    message.error(error instanceof Error ? error.message : '更新用户状态失败')
  }
}

function deleteUser(user: User) {
  dialog.warning({
    title: '删除用户',
    content: `确认永久删除用户“${user.username}”？其刷新令牌将被撤销。`,
    positiveText: '确认删除',
    negativeText: '取消',
    onPositiveClick: async () => {
      try {
        await api.delete(`/users/${user.id}`)
        message.success('用户已删除')
        await loadUsers()
      } catch (error) {
        message.error(error instanceof Error ? error.message : '删除用户失败')
      }
    },
  })
}

onMounted(() => {
  void loadUsers()
})
</script>

<template>
  <div class="page">
    <header class="page-header">
      <div>
        <h1 class="page-title">用户管理</h1>
        <p class="page-subtitle">本地账号与角色权限；系统会阻止删除自己或移除最后一个有效管理员</p>
      </div>
      <n-button type="primary" @click="openCreate">＋ 新增用户</n-button>
    </header>

    <section class="pd-card pd-card-pad stack">
      <n-alert type="info" :bordered="false">
        管理员可管理节点、用户和系统设置；操作员可执行电源动作；只读用户仅可查看。
        强制关机仅管理员可执行，并受独立确认策略保护。
      </n-alert>

      <div v-if="loading" class="stack">
        <n-skeleton text :repeat="8" />
      </div>
      <div v-else-if="users.length === 0" class="empty-state">暂无用户。</div>
      <div v-else class="table-wrap">
        <table class="pd-table">
          <thead>
            <tr>
              <th>用户名</th>
              <th>角色</th>
              <th>状态</th>
              <th>最后登录</th>
              <th>创建时间</th>
              <th>操作</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="user in users" :key="user.id">
              <td>
                <strong>{{ user.username }}</strong>
                <n-tag v-if="user.id === auth.user?.id" size="tiny" :bordered="false">
                  当前用户
                </n-tag>
              </td>
              <td>
                <n-tag size="small" :type="roleTagType(user.role)" :bordered="false">
                  {{ roleLabel(user.role) }}
                </n-tag>
              </td>
              <td>
                <div class="row">
                  <n-switch
                    :value="!user.disabled"
                    :disabled="user.id === auth.user?.id"
                    @update:value="(enabled: boolean) => toggleDisabled(user, !enabled)"
                  />
                  <span class="muted small-text">{{ user.disabled ? '已禁用' : '已启用' }}</span>
                </div>
              </td>
              <td>{{ formatDateTime(user.last_login_at) }}</td>
              <td>{{ formatDateTime(user.created_at) }}</td>
              <td>
                <div class="row">
                  <n-button size="small" secondary @click="openEdit(user)">编辑</n-button>
                  <n-button size="small" secondary @click="openPasswordReset(user)">重置密码</n-button>
                  <n-button
                    size="small"
                    secondary
                    type="error"
                    :disabled="user.id === auth.user?.id"
                    @click="deleteUser(user)"
                  >
                    删除
                  </n-button>
                </div>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
      <div class="muted small-text">当前有效管理员：{{ activeAdminCount }} 人</div>
    </section>

    <n-modal
      v-model:show="editor.show"
      preset="card"
      :title="editor.mode === 'create' ? '新增用户' : `编辑用户 · ${editor.username}`"
      style="width: min(520px, 94vw)"
    >
      <div class="stack">
        <label v-if="editor.mode === 'create'" class="field">
          <span>用户名</span>
          <n-input
            v-model:value="editor.username"
            placeholder="3～64 位字母、数字、点、下划线或短横线"
            autocomplete="off"
          />
        </label>
        <label class="field">
          <span>角色</span>
          <n-select v-model:value="editor.role" :options="roleOptions" />
        </label>
        <div v-if="editor.mode === 'edit'" class="row-between">
          <div>
            <strong>允许登录</strong>
            <p class="section-subtitle">禁用后立即撤销该用户的刷新令牌。</p>
          </div>
          <n-switch
            :value="!editor.disabled"
            :disabled="editor.user?.id === auth.user?.id"
            @update:value="(enabled: boolean) => (editor.disabled = !enabled)"
          />
        </div>
        <template v-if="editor.mode === 'create'">
          <label class="field">
            <span>初始密码</span>
            <n-input
              v-model:value="editor.password"
              type="password"
              show-password-on="click"
              placeholder="至少 8 个字符"
              autocomplete="new-password"
            />
          </label>
          <label class="field">
            <span>确认密码</span>
            <n-input
              v-model:value="editor.confirmPassword"
              type="password"
              show-password-on="click"
              autocomplete="new-password"
              @keyup.enter="saveUser"
            />
          </label>
        </template>
        <n-alert
          v-if="editor.mode === 'edit' && editor.user?.role === 'admin' && editor.role !== 'admin'"
          type="warning"
          :bordered="false"
        >
          降级管理员会立即失去管理权限；系统会拒绝移除最后一个有效管理员。
        </n-alert>
        <div class="row row-end">
          <n-button @click="editor.show = false">取消</n-button>
          <n-button type="primary" :loading="saving" @click="saveUser">保存</n-button>
        </div>
      </div>
    </n-modal>

    <n-modal
      v-model:show="passwordModal.show"
      preset="card"
      :title="`重置密码 · ${passwordModal.user?.username ?? ''}`"
      style="width: min(460px, 94vw)"
    >
      <div class="stack">
        <n-alert type="warning" :bordered="false">
          重置后该用户的所有会话会立即失效，需要重新登录。
        </n-alert>
        <label class="field">
          <span>新密码</span>
          <n-input
            v-model:value="passwordModal.password"
            type="password"
            show-password-on="click"
            placeholder="至少 8 个字符"
            autocomplete="new-password"
          />
        </label>
        <label class="field">
          <span>确认新密码</span>
          <n-input
            v-model:value="passwordModal.confirmPassword"
            type="password"
            show-password-on="click"
            autocomplete="new-password"
            @keyup.enter="resetPassword"
          />
        </label>
        <div class="row row-end">
          <n-button @click="passwordModal.show = false">取消</n-button>
          <n-button type="primary" :loading="saving" @click="resetPassword">确认重置</n-button>
        </div>
      </div>
    </n-modal>
  </div>
</template>
