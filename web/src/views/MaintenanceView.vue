<script setup lang="ts">
import { computed, onMounted, onUnmounted, reactive, ref } from 'vue'
import {
  NAlert,
  NButton,
  NCheckbox,
  NInput,
  NModal,
  NSkeleton,
  NSwitch,
  NTag,
  NUpload,
  NUploadDragger,
  useDialog,
  useMessage,
} from 'naive-ui'
import type { UploadFileInfo, UploadInst } from 'naive-ui'
import { api, apiDownload } from '@/api/client'
import { formatBytes, formatDateTime } from '@/utils/format'
import AdminTabs from '@/components/AdminTabs.vue'

interface BackupInfo {
  id: string
  file_name: string
  size_bytes: number
  modified_at: string
}

interface HelperHandling {
  id: string
  action: string
  started_at_ms: number
}

interface HelperResult {
  id: string
  action: string
  ok: boolean
  message: string
  finished_at_ms: number
}

interface HelperStatus {
  updated_at_ms: number
  current_version: string
  installed_version: string | null
  auto_update: boolean
  interval_secs: number
  last_check_at_ms: number | null
  latest_version: string | null
  handling: HelperHandling | null
  last_result: HelperResult | null
}

interface PendingRestore {
  staged_at: string
  source: string
  backup_id: string | null
}

interface UpdatePayload {
  version: string
  helper: HelperStatus | null
  helper_fresh: boolean
  helper_running: boolean
  pending_restore: PendingRestore | null
  database_bytes: number
  auto_update_hint: string
}

interface StagedRestore {
  source: string
  backup_id: string | null
  staged_at: string
  service_version: string
  created_at: string
  database_bytes: number
  includes_master_key: boolean
  includes_jwt_key: boolean
}

interface RestoreResponse {
  staged: StagedRestore
  restart: unknown
  restart_error: string | null
  message: string
}

const message = useMessage()
const dialog = useDialog()

const loading = ref(true)
const status = ref<UpdatePayload | null>(null)
const backups = ref<BackupInfo[]>([])
const backupsLoading = ref(true)
const includeFirmware = ref(true)
const creating = ref(false)
const busyAction = ref('')
const deletingId = ref('')
const downloadingId = ref('')
const restoreNotice = ref('')
const restoreError = ref('')

const restore = reactive({
  show: false,
  source: '',
  backupId: null as string | null,
  file: null as File | null,
  confirmed: false,
  confirmText: '',
  submitting: false,
})

const uploadRef = ref<UploadInst | null>(null)
const MAX_UPLOAD_BYTES = 128 * 1024 * 1024

const helperReady = computed(() => status.value?.helper_fresh === true)
const helperBusy = computed(() => Boolean(status.value?.helper?.handling))
const canOperate = computed(() => helperReady.value && !helperBusy.value)

const helperStateLabel = computed(() => {
  if (!status.value) return '未知'
  if (status.value.helper_fresh) return '运行中'
  return '未运行或状态过期'
})

const helperStateType = computed<'success' | 'warning' | 'default'>(() => {
  if (!status.value) return 'default'
  return status.value.helper_fresh ? 'success' : 'warning'
})

function formatMs(value?: number | null) {
  if (!value) return '—'
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return '—'
  return formatDateTime(date.toISOString())
}

function actionLabel(action?: string | null) {
  const labels: Record<string, string> = {
    check: '检查更新',
    apply: '升级',
    rollback: '回退',
    restart: '重启服务',
  }
  return action ? labels[action] ?? action : '—'
}

async function loadStatus() {
  try {
    status.value = await api.get<UpdatePayload>('/system/update')
  } catch (error) {
    message.error(error instanceof Error ? error.message : '加载升级状态失败')
  } finally {
    loading.value = false
  }
}

async function loadBackups() {
  backupsLoading.value = true
  try {
    const result = await api.get<{ items: BackupInfo[]; total: number }>('/system/backups')
    backups.value = result.items
  } catch (error) {
    message.error(error instanceof Error ? error.message : '加载备份列表失败')
  } finally {
    backupsLoading.value = false
  }
}

async function createBackup() {
  creating.value = true
  try {
    const params = includeFirmware.value ? '?include_firmware=true' : '?include_firmware=false'
    const created = await api.post<BackupInfo>(`/system/backups${params}`)
    message.success(`备份 ${created.file_name} 已生成（${formatBytes(created.size_bytes)}）`)
    await loadBackups()
  } catch (error) {
    message.error(error instanceof Error ? error.message : '创建备份失败')
  } finally {
    creating.value = false
  }
}

async function downloadBackup(backup: BackupInfo) {
  downloadingId.value = backup.id
  try {
    await apiDownload(`/system/backups/${backup.id}/download`, backup.file_name)
  } catch (error) {
    message.error(error instanceof Error ? error.message : '下载备份失败')
  } finally {
    downloadingId.value = ''
  }
}

function deleteBackup(backup: BackupInfo) {
  dialog.warning({
    title: '删除备份',
    content: `确认删除 ${backup.file_name}？该文件将从板子上移除，无法恢复。`,
    positiveText: '确认删除',
    negativeText: '取消',
    onPositiveClick: async () => {
      deletingId.value = backup.id
      try {
        await api.delete(`/system/backups/${backup.id}`)
        message.success('备份已删除')
        await loadBackups()
      } catch (error) {
        message.error(error instanceof Error ? error.message : '删除备份失败')
      } finally {
        deletingId.value = ''
      }
    },
  })
}

function openRestoreFromBackup(backup: BackupInfo) {
  restore.source = `备份 ${backup.id}`
  restore.backupId = backup.id
  restore.file = null
  restore.confirmed = false
  restore.confirmText = ''
  restoreError.value = ''
  restore.show = true
  uploadRef.value?.clear()
}

function handleRestoreFileChange(options: { fileList: UploadFileInfo[] }) {
  const latest = options.fileList[options.fileList.length - 1]
  const file = latest?.file ?? null
  if (!file) {
    restore.file = null
    return
  }
  const name = file.name.toLowerCase()
  if (!name.endsWith('.tar.gz') && !name.endsWith('.tgz')) {
    message.warning('请选择 powerd 生成的 .tar.gz 备份文件')
    restore.file = null
    uploadRef.value?.clear()
    return
  }
  if (file.size > MAX_UPLOAD_BYTES) {
    message.warning('备份文件不能超过 128 MiB')
    restore.file = null
    uploadRef.value?.clear()
    return
  }
  restore.file = file
}

function openRestoreFromUpload() {
  if (!restore.file) {
    message.warning('请先选择要恢复的备份文件')
    return
  }
  restore.source = `上传的备份文件 ${restore.file.name}`
  restore.backupId = null
  restore.confirmed = false
  restore.confirmText = ''
  restoreError.value = ''
  restore.show = true
}

function closeRestore() {
  restore.show = false
  restore.submitting = false
  restore.confirmed = false
  restore.confirmText = ''
}

async function submitRestore() {
  if (!restore.confirmed) {
    message.warning('请先确认已了解恢复会覆盖当前数据库')
    return
  }
  if (restore.confirmText.trim().toUpperCase() !== 'RESTORE') {
    message.warning('请输入 RESTORE 以确认执行恢复')
    return
  }
  restore.submitting = true
  restoreError.value = ''
  try {
    let result: RestoreResponse
    if (restore.backupId) {
      result = await api.post<RestoreResponse>(`/system/backups/${restore.backupId}/restore`)
    } else if (restore.file) {
      const form = new FormData()
      form.append('file', restore.file)
      form.append('confirm', 'true')
      result = await api.post<RestoreResponse>('/system/restore', form)
    } else {
      message.warning('没有可恢复的备份')
      restore.submitting = false
      return
    }
    closeRestore()
    restoreNotice.value = result.restart_error
      ? `${result.message}（${result.restart_error}）`
      : result.message
    message.success('恢复包已校验并暂存')
    await loadStatus()
  } catch (error) {
    restoreError.value = error instanceof Error ? error.message : '恢复失败'
    restore.submitting = false
  }
}

function confirmRestartOnly() {
  dialog.warning({
    title: '重启 powerd 服务',
    content:
      '服务会短暂离线（约数秒），正在进行的操作会中断；重启时如果存在已暂存的恢复包，会先应用恢复。',
    positiveText: '立即重启',
    negativeText: '取消',
    onPositiveClick: () => requestUpdate('restart', '重启请求已提交'),
  })
}

async function requestUpdate(action: 'check' | 'apply' | 'rollback' | 'restart', success: string) {
  busyAction.value = action
  try {
    const result = await api.post<{ message: string }>(`/system/update/${action}`)
    message.success(result.message || success)
    window.setTimeout(() => void loadStatus(), 1200)
  } catch (error) {
    message.error(error instanceof Error ? error.message : `${actionLabel(action)}请求失败`)
  } finally {
    busyAction.value = ''
  }
}

function confirmApply() {
  dialog.warning({
    title: '升级 powerd',
    content:
      '升级助手会从 GitHub Releases 下载并校验新版本，替换 /usr/local/bin/powerd 后重启服务。升级失败会自动回退到上一版本。',
    positiveText: '检查并升级',
    negativeText: '取消',
    onPositiveClick: () => requestUpdate('apply', '升级请求已提交'),
  })
}

function confirmRollback() {
  dialog.warning({
    title: '回退到上一版本',
    content: '将使用 powerd.prev 覆盖当前二进制并重启服务；数据库不会回退，如需回退数据请使用备份恢复。',
    positiveText: '确认回退',
    negativeText: '取消',
    onPositiveClick: () => requestUpdate('rollback', '回退请求已提交'),
  })
}

let pollTimer: number | undefined

onMounted(() => {
  void loadStatus()
  void loadBackups()
  pollTimer = window.setInterval(() => {
    void loadStatus()
  }, 5000)
})

onUnmounted(() => {
  if (pollTimer !== undefined) window.clearInterval(pollTimer)
})
</script>

<template>
  <div class="page">
    <admin-tabs />

    <header class="page-header">
      <div>
        <h1 class="page-title">备份与升级</h1>
        <p class="page-subtitle">
          数据库与密钥的离线备份、整机恢复，以及 powerd 二进制的在线升级和回退
        </p>
      </div>
      <n-button :loading="loading" secondary @click="loadStatus">刷新状态</n-button>
    </header>

    <section class="stack">
      <n-alert v-if="restoreNotice" type="warning" :bordered="false" closable @close="restoreNotice = ''">
        {{ restoreNotice }}
      </n-alert>

      <div class="pd-card pd-card-pad stack">
        <div class="row-between">
          <div>
            <h2 class="card-title">版本与升级助手</h2>
            <p class="page-subtitle">
              {{ status?.auto_update_hint ?? '自动更新由 root 的 powerd self-update loop 负责' }}
            </p>
          </div>
          <n-tag :type="helperStateType" :bordered="false">助手：{{ helperStateLabel }}</n-tag>
        </div>

        <div v-if="loading && !status" class="stack">
          <n-skeleton text :repeat="4" />
        </div>
        <template v-else>
          <div class="maintenance-stat-grid">
            <div class="maintenance-stat">
              <span>当前版本</span>
              <strong class="mono">{{ status?.version ?? '—' }}</strong>
            </div>
            <div class="maintenance-stat">
              <span>已安装二进制版本</span>
              <strong class="mono">{{ status?.helper?.installed_version ?? '—' }}</strong>
            </div>
            <div class="maintenance-stat">
              <span>最新版本</span>
              <strong class="mono">{{ status?.helper?.latest_version ?? '未知' }}</strong>
            </div>
            <div class="maintenance-stat">
              <span>自动更新</span>
              <strong>{{ status?.helper ? (status.helper.auto_update ? '已开启' : '关闭') : '—' }}</strong>
            </div>
            <div class="maintenance-stat">
              <span>上次检查</span>
              <strong>{{ formatMs(status?.helper?.last_check_at_ms) }}</strong>
            </div>
            <div class="maintenance-stat">
              <span>数据库大小</span>
              <strong>{{ formatBytes(status?.database_bytes ?? 0) }}</strong>
            </div>
          </div>

          <n-alert v-if="!helperReady" type="warning" :bordered="false">
            升级助手未运行，或状态文件超过 2 分钟未更新。在线检查、升级、回退和重启都需要 root
            以 <code class="mono">powerd self-update loop</code> 常驻运行；其余功能不受影响。
          </n-alert>

          <div v-if="status?.helper?.handling" class="row helper-running">
            <n-tag size="small" type="info" :bordered="false">执行中</n-tag>
            <span class="small-text">
              {{ actionLabel(status.helper.handling.action) }} 开始于
              {{ formatMs(status.helper.handling.started_at_ms) }}，请等待助手完成
            </span>
          </div>

          <div v-if="status?.helper?.last_result" class="row helper-result">
            <n-tag
              size="small"
              :type="status.helper.last_result.ok ? 'success' : 'error'"
              :bordered="false"
            >
              {{ status.helper.last_result.ok ? '上次成功' : '上次失败' }}
            </n-tag>
            <span class="small-text">
              {{ actionLabel(status.helper.last_result.action) }} ·
              {{ formatMs(status.helper.last_result.finished_at_ms) }} ·
              {{ status.helper.last_result.message }}
            </span>
          </div>

          <div class="row">
            <n-button
              secondary
              :loading="busyAction === 'check'"
              :disabled="!canOperate"
              @click="requestUpdate('check', '检查请求已提交')"
            >
              检查更新
            </n-button>
            <n-button
              type="primary"
              :loading="busyAction === 'apply'"
              :disabled="!canOperate"
              @click="confirmApply"
            >
              检查并升级
            </n-button>
            <n-button
              secondary
              :loading="busyAction === 'rollback'"
              :disabled="!canOperate"
              @click="confirmRollback"
            >
              回退到上一版本
            </n-button>
            <n-button
              secondary
              type="warning"
              :loading="busyAction === 'restart'"
              :disabled="!canOperate"
              @click="confirmRestartOnly"
            >
              重启服务
            </n-button>
          </div>
        </template>
      </div>

      <div v-if="status?.pending_restore" class="pd-card pd-card-pad stack pending-restore">
        <div class="row-between">
          <div>
            <h2 class="card-title">已暂存的数据库恢复</h2>
            <p class="page-subtitle">
              {{ status.pending_restore.source }} · 暂存于
              {{ formatDateTime(status.pending_restore.staged_at) }}
            </p>
          </div>
          <n-tag type="warning" :bordered="false">等待重启应用</n-tag>
        </div>
        <p class="small-text muted">
          恢复包已通过完整性和迁移版本校验，将在 powerd 下次启动、打开数据库之前应用。当前数据库和密钥会先备份到
          <code class="mono">restore/previous-*</code>，可手动回滚。
        </p>
      </div>

      <div class="pd-card pd-card-pad stack">
        <div class="row-between">
          <div>
            <h2 class="card-title">服务端备份</h2>
            <p class="page-subtitle">
              包含 SQLite 一致性快照、master.key、jwt.key、系统设置，可选固件目录；密钥随备份保存，请妥善保管
            </p>
          </div>
          <div class="row">
            <label class="row small-text">
              <n-switch v-model:value="includeFirmware" />
              <span>包含固件</span>
            </label>
            <n-button type="primary" :loading="creating" @click="createBackup">
              立即备份
            </n-button>
          </div>
        </div>

        <n-alert v-if="backups.length > 0" type="warning" :bordered="false">
          备份文件含有加密密钥和数据库，等同于管理员凭据；下载后请放到加密存储中，不要提交到任何代码仓库。
        </n-alert>

        <div v-if="backupsLoading" class="stack">
          <n-skeleton text :repeat="4" />
        </div>
        <div v-else-if="backups.length === 0" class="empty-state">
          暂无备份。点击“立即备份”生成第一份服务端备份。
        </div>
        <div v-else class="backup-list">
          <article v-for="backup in backups" :key="backup.id" class="backup-row">
            <div class="backup-info">
              <strong class="mono">{{ backup.file_name }}</strong>
              <span class="muted small-text">
                {{ formatBytes(backup.size_bytes) }} · {{ formatDateTime(backup.modified_at) }}
              </span>
            </div>
            <div class="row">
              <n-button
                size="small"
                secondary
                :loading="downloadingId === backup.id"
                @click="downloadBackup(backup)"
              >
                下载
              </n-button>
              <n-button size="small" secondary type="warning" @click="openRestoreFromBackup(backup)">
                恢复
              </n-button>
              <n-button
                size="small"
                secondary
                type="error"
                :loading="deletingId === backup.id"
                @click="deleteBackup(backup)"
              >
                删除
              </n-button>
            </div>
          </article>
        </div>

        <hr class="soft-divider" />

        <div class="stack">
          <h3 class="card-title">从上传的备份恢复</h3>
          <p class="page-subtitle">
            用于把板子恢复到其他机器上的备份，或恢复已下载到本地的备份文件。仅接受 powerd 生成的
            .tar.gz，最大 128 MiB。
          </p>
          <n-upload
            ref="uploadRef"
            :show-file-list="false"
            :default-upload="false"
            accept=".gz,.tgz,application/gzip"
            @change="handleRestoreFileChange"
          >
            <n-upload-dragger class="restore-dragger">
              <div class="restore-dragger-title">点击选择文件，或把 powerd 备份 .tar.gz 拖到这里</div>
              <div class="restore-dragger-hint">
                上传后会先解包校验数据库完整性和迁移版本，通过后才暂存等待重启应用
              </div>
            </n-upload-dragger>
          </n-upload>
          <div v-if="restore.file" class="row">
            <span class="small-text">
              {{ restore.file.name }}（{{ formatBytes(restore.file.size) }}）
            </span>
            <n-button size="small" quaternary @click="restore.file = null; uploadRef?.clear()">
              清除
            </n-button>
          </div>
          <div class="row row-end">
            <n-button type="warning" secondary :disabled="!restore.file" @click="openRestoreFromUpload">
              校验并恢复上传的备份
            </n-button>
          </div>
        </div>
      </div>
    </section>

    <n-modal
      v-model:show="restore.show"
      preset="card"
      title="恢复数据库"
      style="width: min(560px, 94vw)"
      :mask-closable="false"
      @after-leave="closeRestore"
    >
      <div class="stack">
        <n-alert type="error" :bordered="false">
          恢复会用备份中的数据库和密钥覆盖当前数据，所有用户、设备、节点和设置都会回到备份时的状态。
          服务会在重启时应用恢复，当前数据库会先保存到
          <code class="mono">restore/previous-*</code> 以便手动回滚。
        </n-alert>
        <div class="small-text">
          <div>来源：{{ restore.source }}</div>
          <div v-if="restore.file">文件：{{ restore.file.name }}（{{ formatBytes(restore.file.size) }}）</div>
        </div>
        <n-checkbox v-model:checked="restore.confirmed">
          我了解这会覆盖当前数据库，并会重启 powerd 服务
        </n-checkbox>
        <label class="field">
          <span>输入 RESTORE 确认</span>
          <n-input v-model:value="restore.confirmText" placeholder="RESTORE" autocomplete="off" />
        </label>
        <n-alert v-if="restoreError" type="error" :bordered="false">{{ restoreError }}</n-alert>
        <div class="row row-end">
          <n-button :disabled="restore.submitting" @click="closeRestore">取消</n-button>
          <n-button
            type="error"
            :loading="restore.submitting"
            :disabled="!restore.confirmed || restore.confirmText.trim().toUpperCase() !== 'RESTORE'"
            @click="submitRestore"
          >
            校验、暂存并重启
          </n-button>
        </div>
      </div>
    </n-modal>
  </div>
</template>

<style scoped>
.maintenance-stat-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(160px, 1fr));
  gap: 10px;
}
.maintenance-stat {
  padding: 12px 13px;
  border: 1px solid var(--pd-border);
  border-radius: 11px;
  background: color-mix(in srgb, var(--pd-panel-solid) 70%, transparent);
  display: flex;
  flex-direction: column;
  gap: 5px;
}
.maintenance-stat span {
  color: var(--pd-muted);
  font-size: 10px;
  font-weight: 750;
  letter-spacing: 0.02em;
}
.maintenance-stat strong {
  font-size: 14px;
  overflow-wrap: anywhere;
}
.helper-running,
.helper-result {
  padding: 10px 12px;
  border: 1px solid var(--pd-border);
  border-radius: 10px;
  background: color-mix(in srgb, var(--pd-bg) 50%, transparent);
}
.pending-restore {
  border-color: color-mix(in srgb, #e0a04a 55%, var(--pd-border));
}
.backup-list {
  display: flex;
  flex-direction: column;
  gap: 9px;
}
.backup-row {
  padding: 12px 13px;
  border: 1px solid var(--pd-border);
  border-radius: 11px;
  background: color-mix(in srgb, var(--pd-panel-solid) 74%, transparent);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
}
.backup-info {
  display: flex;
  flex-direction: column;
  gap: 3px;
  min-width: 0;
}
.backup-info strong {
  overflow-wrap: anywhere;
}
.restore-dragger {
  padding: 18px 14px;
}
.restore-dragger-title {
  font-size: 13px;
  font-weight: 650;
}
.restore-dragger-hint {
  margin-top: 5px;
  color: var(--pd-muted);
  font-size: 11px;
  line-height: 1.5;
}
@media (max-width: 560px) {
  .backup-row {
    align-items: flex-start;
  }
}
</style>
