<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue'
import {
  NAlert,
  NButton,
  NInput,
  NModal,
  NSelect,
  NSkeleton,
  NTag,
  useDialog,
  useMessage,
} from 'naive-ui'
import { api } from '@/api/client'
import type { SecretMeta } from '@/api/types'
import { formatDateTime } from '@/utils/format'
import AdminTabs from '@/components/AdminTabs.vue'

const message = useMessage()
const dialog = useDialog()

const loading = ref(true)
const saving = ref(false)
const secrets = ref<SecretMeta[]>([])
const query = ref('')

const editor = reactive({
  show: false,
  mode: 'create' as 'create' | 'edit',
  secret: null as SecretMeta | null,
  name: '',
  kind: 'password',
  value: '',
})

const kindOptions = [
  { label: '密码 · password', value: 'password' },
  { label: 'SSH 私钥 · ssh_private_key', value: 'ssh_private_key' },
  { label: 'Token · token', value: 'token' },
  { label: '通用机密 · generic', value: 'generic' },
]

const filtered = computed(() => {
  const needle = query.value.trim().toLowerCase()
  if (!needle) return secrets.value
  return secrets.value.filter((secret) =>
    [secret.name, secret.kind, secret.hint ?? ''].join(' ').toLowerCase().includes(needle),
  )
})

function kindLabel(kind: string) {
  return kindOptions.find((item) => item.value === kind)?.label.split(' · ')[0] ?? kind
}

function kindTagType(kind: string): 'warning' | 'info' | 'success' | 'default' {
  if (kind === 'ssh_private_key') return 'warning'
  if (kind === 'token') return 'info'
  if (kind === 'password') return 'success'
  return 'default'
}

async function loadSecrets() {
  loading.value = true
  try {
    const result = await api.get<{ items: SecretMeta[] }>('/secrets')
    secrets.value = result.items
  } catch (error) {
    message.error(error instanceof Error ? error.message : '加载机密列表失败')
  } finally {
    loading.value = false
  }
}

function clearSensitiveState() {
  editor.value = ''
  editor.name = ''
  editor.secret = null
}

function openCreate() {
  clearSensitiveState()
  editor.mode = 'create'
  editor.kind = 'password'
  editor.show = true
}

function openEdit(secret: SecretMeta) {
  clearSensitiveState()
  editor.mode = 'edit'
  editor.secret = secret
  editor.name = secret.name
  editor.kind = secret.kind
  editor.show = true
}

function closeEditor() {
  editor.show = false
  clearSensitiveState()
}

async function saveSecret() {
  if (editor.mode === 'create') {
    const name = editor.name.trim()
    if (!name || name.length > 100) {
      message.warning('名称必须为 1～100 个字符')
      return
    }
    if (!editor.value) {
      message.warning('请输入机密值')
      return
    }
  } else if (!editor.value) {
    message.warning('请输入新的机密值')
    return
  }
  if (editor.value.length > 64 * 1024) {
    message.warning('机密值不能超过 64 KiB')
    return
  }

  saving.value = true
  try {
    if (editor.mode === 'create') {
      await api.post<SecretMeta>('/secrets', {
        name: editor.name.trim(),
        kind: editor.kind,
        value: editor.value,
      })
      message.success('机密已加密保存；服务端不会再次返回明文')
    } else if (editor.secret) {
      await api.patch<SecretMeta>(`/secrets/${editor.secret.id}`, {
        value: editor.value,
      })
      message.success('机密值已更新；服务端不会再次返回明文')
    }
    closeEditor()
    await loadSecrets()
  } catch (error) {
    message.error(error instanceof Error ? error.message : '保存机密失败')
  } finally {
    saving.value = false
  }
}

function deleteSecret(secret: SecretMeta) {
  dialog.warning({
    title: '删除机密',
    content: `确认删除“${secret.name}”？引用了该机密的驱动或探测配置将无法执行，直到重新绑定。`,
    positiveText: '确认删除',
    negativeText: '取消',
    onPositiveClick: async () => {
      try {
        await api.delete(`/secrets/${secret.id}`)
        message.success('机密已删除')
        await loadSecrets()
      } catch (error) {
        message.error(error instanceof Error ? error.message : '删除机密失败')
      }
    },
  })
}

onMounted(() => {
  void loadSecrets()
})
</script>

<template>
  <div class="page">
    <admin-tabs />

    <header class="page-header">
      <div>
        <h1 class="page-title">机密管理</h1>
        <p class="page-subtitle">加密保存密码、SSH 私钥和 Token；列表只返回元数据与不可逆指纹提示</p>
      </div>
      <n-button type="primary" @click="openCreate">＋ 新增机密</n-button>
    </header>

    <section class="stack">
      <n-alert type="info" :bordered="false">
        机密值只在创建或更新时从浏览器传给服务端一次，之后不会再返回页面或写入操作日志。
        驱动和探测器通过机密 ID 引用，不能直接读取明文。
      </n-alert>

      <div class="pd-card pd-card-pad stack">
        <div class="toolbar">
          <n-input
            v-model:value="query"
            clearable
            placeholder="搜索名称、类型或指纹提示"
            style="width: min(360px, 100%)"
          />
          <span class="muted small-text">共 {{ filtered.length }} / {{ secrets.length }} 项</span>
        </div>

        <div v-if="loading" class="stack">
          <n-skeleton text :repeat="7" />
        </div>
        <div v-else-if="filtered.length === 0" class="empty-state">
          {{ secrets.length ? '没有符合搜索条件的机密。' : '尚未保存任何机密。' }}
        </div>
        <div v-else class="secret-card-grid">
          <article v-for="secret in filtered" :key="secret.id" class="secret-card">
            <div class="row-between">
              <div class="row">
                <span class="secret-icon">KEY</span>
                <div>
                  <strong>{{ secret.name }}</strong>
                  <div class="muted small-text mono">{{ secret.id }}</div>
                </div>
              </div>
              <n-tag size="small" :type="kindTagType(secret.kind)" :bordered="false">
                {{ kindLabel(secret.kind) }}
              </n-tag>
            </div>
            <div class="secret-hint">
              <span>不可逆指纹提示</span>
              <code class="mono">{{ secret.hint || '—' }}</code>
            </div>
            <div class="secret-card-footer">
              <span class="muted small-text">更新于 {{ formatDateTime(secret.updated_at) }}</span>
              <div class="row">
                <n-button size="small" secondary @click="openEdit(secret)">更新值</n-button>
                <n-button size="small" secondary type="error" @click="deleteSecret(secret)">
                  删除
                </n-button>
              </div>
            </div>
          </article>
        </div>
      </div>
    </section>

    <n-modal
      v-model:show="editor.show"
      preset="card"
      :title="editor.mode === 'create' ? '新增机密' : `更新机密 · ${editor.name}`"
      style="width: min(620px, 94vw)"
      :mask-closable="false"
      @after-leave="clearSensitiveState"
    >
      <div class="stack">
        <template v-if="editor.mode === 'create'">
          <label class="field">
            <span>名称</span>
            <n-input
              v-model:value="editor.name"
              :maxlength="100"
              placeholder="例如：书房台式机 SSH 私钥"
              autocomplete="off"
            />
          </label>
          <label class="field">
            <span>类型</span>
            <n-select v-model:value="editor.kind" :options="kindOptions" />
          </label>
        </template>
        <label class="field">
          <span>{{ editor.mode === 'create' ? '机密值' : '新的机密值' }}</span>
          <n-input
            v-model:value="editor.value"
            type="textarea"
            show-password-on="click"
            :autosize="{ minRows: editor.kind === 'ssh_private_key' ? 8 : 3, maxRows: 18 }"
            :placeholder="
              editor.kind === 'ssh_private_key'
                ? '粘贴 PEM/OpenSSH 私钥，不会从服务端回显'
                : '输入机密值，保存后不可回读'
            "
            autocomplete="off"
            spellcheck="false"
          />
        </label>
        <n-alert v-if="editor.mode === 'edit'" type="warning" :bordered="false">
          当前值和指纹提示不可读取；留空不会保存。提交后将覆盖旧值，引用该 ID 的配置会自动使用新值。
        </n-alert>
        <div class="row row-end">
          <n-button @click="closeEditor">取消</n-button>
          <n-button type="primary" :loading="saving" @click="saveSecret">
            {{ editor.mode === 'create' ? '加密保存' : '覆盖并保存' }}
          </n-button>
        </div>
      </div>
    </n-modal>
  </div>
</template>

<style scoped>
.secret-card-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(310px, 1fr));
  gap: 13px;
}
.secret-card {
  padding: 15px;
  border: 1px solid var(--pd-border);
  border-radius: 12px;
  background: color-mix(in srgb, var(--pd-panel-solid) 74%, transparent);
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.secret-icon {
  width: 36px;
  height: 36px;
  flex: 0 0 36px;
  display: grid;
  place-items: center;
  border-radius: 10px;
  color: var(--pd-accent);
  background: var(--pd-accent-soft);
  font-size: 8px;
  font-weight: 850;
  letter-spacing: 0.04em;
}
.secret-hint {
  padding: 10px 11px;
  border-radius: 9px;
  background: color-mix(in srgb, var(--pd-bg) 55%, transparent);
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.secret-hint span {
  color: var(--pd-muted);
  font-size: 9px;
  font-weight: 750;
}
.secret-hint code {
  overflow-wrap: anywhere;
}
.secret-card-footer {
  margin-top: auto;
  padding-top: 11px;
  border-top: 1px solid var(--pd-border);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-wrap: wrap;
}
@media (max-width: 560px) {
  .secret-card-grid {
    grid-template-columns: 1fr;
  }
}
</style>
