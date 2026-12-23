<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from 'vue'
import { useRouter } from 'vue-router'
import {
  NAlert,
  NButton,
  NDropdown,
  NInput,
  NInputNumber,
  NModal,
  NSelect,
  NSkeleton,
  NSwitch,
  NTag,
  NUpload,
  NUploadDragger,
  useDialog,
  useMessage,
} from 'naive-ui'
import type { DropdownOption, UploadFileInfo, UploadInst } from 'naive-ui'
import { api } from '@/api/client'
import type {
  EnrollmentToken,
  EnrollmentTokenCreated,
  FirmwareImage,
  NodeChannel,
  NodeCreated,
  NodeRuntimeStatus,
  NodeView,
  OtaStatusResponse,
  TopologyPin,
  TopologyResponse,
} from '@/api/types'
import LocalNodeCard from '@/components/LocalNodeCard.vue'
import { useAuthStore } from '@/stores/auth'
import { useRealtimeStore } from '@/stores/realtime'
import { ACTION_LABELS } from '@/utils/catalog'
import { copyText, formatTime, prettyJson } from '@/utils/format'

interface ChannelDraft {
  channel: number
  name: string
  gpio: number | null
  idle_level: number
  active_level: number
  pulse_ms: number
  max_pulse_ms: number
}

interface RotateResponse {
  node_id: string
  token: string
  force_token?: string
  rotated_force_token: boolean
}

const router = useRouter()
const message = useMessage()
const dialog = useDialog()
const auth = useAuthStore()
const realtime = useRealtimeStore()

const loading = ref(true)
const nodes = ref<NodeView[]>([])
const enrollmentTokens = ref<EnrollmentToken[]>([])
const loadingEnrollments = ref(false)
const localTopology = ref<TopologyResponse | null>(null)
const loadingLocalNode = ref(true)
const localNodeError = ref('')
const firmwareImages = ref<FirmwareImage[]>([])
const query = ref('')
const busyNodeId = ref<string | null>(null)
const runtimeStatuses = reactive<Record<string, NodeRuntimeStatus>>({})

const enrollModal = reactive({
  show: false,
  submitting: false,
  name: '',
  allowedCidrsText: '',
  expiresHours: 168,
  maxUses: 100,
})
const enrollmentReveal = reactive({
  show: false,
  tokenId: '',
  token: '',
})

const nodeModal = reactive({
  show: false,
  editing: null as NodeView | null,
})
const nodeForm = reactive({
  name: '',
  base_url: '',
  allowCidrsText: '',
  max_pulse_ms: 1000,
  heartbeat_interval_ms: 5000,
  tls_verify: true,
  tls_fingerprint: '',
  enabled: true,
  channels: [] as ChannelDraft[],
})
const savingNode = ref(false)

const channelModal = reactive({
  show: false,
  node: null as NodeView | null,
})
const channelDrafts = ref<ChannelDraft[]>([])
const savingChannels = ref(false)

const secretReveal = reactive({
  show: false,
  title: '',
  nodeName: '',
  token: '',
  forceToken: '',
})
const rotateModal = reactive({
  show: false,
  node: null as NodeView | null,
  rotateForce: false,
})

const statusModal = reactive({
  show: false,
  node: null as NodeView | null,
  loading: false,
})

const relayModal = reactive({
  show: false,
  node: null as NodeView | null,
  channel: null as NodeChannel | null,
  duration_ms: 100,
  confirm: false,
  submitting: false,
  result: null as Record<string, unknown> | null,
})

const provisioningModal = reactive({
  show: false,
  loading: false,
  node: null as NodeView | null,
  data: null as Record<string, any> | null,
})

const wifiModal = reactive({
  show: false,
  node: null as NodeView | null,
  ssid: '',
  password: '',
  confirm: false,
  submitting: false,
  result: '',
})

const otaModal = reactive({
  show: false,
  node: null as NodeView | null,
  loading: false,
  status: null as OtaStatusResponse | null,
  message: '',
  firmwareId: '',
  uploading: false,
  uploadVersion: '',
  uploadNotes: '',
  uploadFile: null as File | null,
  triggering: false,
  refreshing: false,
})
let otaPollTimer: number | null = null

const filteredNodes = computed(() => {
  const needle = query.value.trim().toLowerCase()
  if (!needle) return nodes.value
  return nodes.value.filter((node) =>
    [
      node.name,
      node.base_url,
      node.firmware_version ?? '',
      node.ip_address ?? '',
      node.mac_address ?? '',
    ]
      .join(' ')
      .toLowerCase()
      .includes(needle),
  )
})

function isOnline(node: NodeView) {
  return realtime.nodeStatuses[node.id]?.online ?? node.online
}

const onlineCount = computed(() => nodes.value.filter((node) => isOnline(node)).length)
const channelCount = computed(() =>
  nodes.value.reduce((total, node) => total + node.channels.length, 0),
)
const activeTokenCount = computed(
  () =>
    enrollmentTokens.value.filter(
      (token) => !token.revoked_at && token.use_count < token.max_uses,
    ).length,
)

const topologyNodeMap = computed(
  () => new Map((localTopology.value?.nodes ?? []).map((node) => [node.id, node])),
)
const expandedGpio = reactive(new Set<string>())

function topologyNode(node: NodeView) {
  return topologyNodeMap.value.get(node.id)
}

function nodePins(node: NodeView): TopologyPin[] {
  const pins = topologyNode(node)?.pins ?? []
  return pins.filter((pin) => pin.gpio !== null && pin.gpio !== undefined)
}

function nodeBusyPins(node: NodeView): TopologyPin[] {
  return nodePins(node).filter(
    (pin) => pin.status === 'assigned' || pin.status === 'channel_only',
  )
}

function shownNodePins(node: NodeView) {
  return expandedGpio.has(node.id) ? nodePins(node) : nodeBusyPins(node)
}

function toggleNodeGpio(node: NodeView) {
  if (expandedGpio.has(node.id)) expandedGpio.delete(node.id)
  else expandedGpio.add(node.id)
}

function pinStatusLabel(pin: TopologyPin) {
  switch (pin.status) {
    case 'assigned':
      return '已绑定'
    case 'channel_only':
      return '仅通道'
    default:
      return pin.kind === 'reserved' ? '保留' : '空闲'
  }
}

function pinStatusType(pin: TopologyPin): 'success' | 'warning' | 'error' | 'default' {
  if (pin.status === 'assigned') return 'success'
  if (pin.status === 'channel_only') return 'warning'
  if (pin.kind === 'reserved') return 'error'
  return 'default'
}

function pinUseText(pin: TopologyPin) {
  if (!pin.assignments.length) return ''
  return pin.assignments
    .map((item) => {
      if (item.action === 'unassigned') {
        return `CH${item.channel ?? '?'} · 未绑定设备`
      }
      const channel = item.channel !== undefined ? ` · CH${item.channel}` : ''
      return `${item.device_name} · ${ACTION_LABELS[item.action] ?? item.action}${channel}`
    })
    .join('；')
}

function nodeMenu(node: NodeView): DropdownOption[] {
  const unreachable = !node.enabled || !isOnline(node)
  const syncItem: DropdownOption = {
    label: '同步通道',
    key: 'sync',
    disabled: busyNodeId.value === node.id,
  }
  if (!auth.isAdmin) return [syncItem]
  return [
    syncItem,
    { label: '编辑通道', key: 'channels' },
    { label: '下发通道', key: 'push', disabled: unreachable },
    { label: '配网说明', key: 'provision' },
    { label: '修改 Wi-Fi', key: 'wifi', disabled: unreachable },
    { label: '轮换 Token', key: 'rotate' },
    { label: 'OTA 升级', key: 'ota', disabled: unreachable },
    { type: 'divider', key: 'divider' },
    { label: '删除节点', key: 'delete' },
  ]
}

function handleNodeMenu(key: string, node: NodeView) {
  switch (key) {
    case 'sync':
      void syncNodeChannels(node)
      break
    case 'channels':
      openChannelEditor(node)
      break
    case 'push':
      void pushChannelsToNode(node)
      break
    case 'provision':
      void openProvisioningReal(node)
      break
    case 'wifi':
      openWifiModal(node)
      break
    case 'rotate':
      openRotate(node)
      break
    case 'ota':
      void openOta(node)
      break
    case 'delete':
      deleteNode(node)
      break
  }
}

function firmwareOf(node: NodeView) {
  return realtime.nodeStatuses[node.id]?.firmware_version ?? node.firmware_version
}

function ipOf(node: NodeView) {
  return realtime.nodeStatuses[node.id]?.ip_address ?? node.ip_address
}

function newChannel(existing: ChannelDraft[]): ChannelDraft | null {
  const usedChannels = new Set(existing.map((item) => item.channel))
  const usedGpios = new Set(existing.map((item) => item.gpio).filter((gpio): gpio is number => gpio !== null))
  let channel = 0
  while (channel <= 15 && usedChannels.has(channel)) channel += 1
  if (channel > 15) return null
  const reported = (channelModal.node?.gpios ?? [])
    .filter((item) => item.usable && !item.reserved)
    .map((item) => item.gpio)
  const candidates = reported.length
    ? reported
    : [4, 5, 6, 7, 10, 20, 21, 18, 19, 3, 2, 1, 0]
  const gpio = candidates.find((item) => !usedGpios.has(item)) ?? null
  return {
    channel,
    name: `继电器 ${channel + 1}`,
    gpio,
    idle_level: 1,
    active_level: 0,
    pulse_ms: 150,
    max_pulse_ms: 1000,
  }
}

function cloneChannels(channels: NodeChannel[]): ChannelDraft[] {
  return channels.map((channel) => ({
    channel: channel.channel,
    name: channel.name,
    gpio: channel.gpio,
    idle_level: channel.idle_level,
    active_level: channel.active_level,
    pulse_ms: channel.pulse_ms,
    max_pulse_ms: channel.max_pulse_ms,
  }))
}

async function loadNodes(silent = false) {
  if (!silent) loading.value = true
  try {
    const result = await api.get<{ items: NodeView[]; total: number }>('/nodes')
    nodes.value = result.items
  } catch (error) {
    message.error(error instanceof Error ? error.message : '加载节点失败')
  } finally {
    loading.value = false
  }
}

async function loadLocalNode(silent = false) {
  if (!silent) loadingLocalNode.value = true
  localNodeError.value = ''
  try {
    localTopology.value = await api.get<TopologyResponse>('/topology')
  } catch (error) {
    localNodeError.value =
      error instanceof Error ? error.message : '加载本机 GPIO 失败'
  } finally {
    loadingLocalNode.value = false
  }
}

function macOf(node: NodeView) {
  return node.mac_address ?? '—'
}

function rssiOf(node: NodeView) {
  const value = node.rssi
  return value === null || value === undefined ? '—' : `${value} dBm`
}

function portSummary(node: NodeView) {
  if (!node.ports?.length) return '未上报'
  return node.ports
    .map((port) => `${port.transport.toUpperCase()} ${port.port}${port.service ? ` (${port.service})` : ''}`)
    .join(' · ')
}

async function loadEnrollmentTokens() {
  if (!auth.isAdmin) return
  loadingEnrollments.value = true
  try {
    const result = await api.get<{ items: EnrollmentToken[] }>('/nodes/enrollment-tokens')
    enrollmentTokens.value = result.items
  } catch (error) {
    message.error(error instanceof Error ? error.message : '加载自动注册令牌失败')
  } finally {
    loadingEnrollments.value = false
  }
}

function openEnrollToken() {
  enrollModal.name = `Auto-enroll ${new Date().toISOString().slice(0, 10)}`
  enrollModal.allowedCidrsText = ''
  enrollModal.expiresHours = 168
  enrollModal.maxUses = 100
  enrollModal.show = true
}

async function createEnrollmentToken() {
  if (!enrollModal.name.trim()) {
    message.warning('请填写自动注册令牌名称')
    return
  }
  enrollModal.submitting = true
  try {
    const created = await api.post<EnrollmentTokenCreated>('/nodes/enrollment-tokens', {
      name: enrollModal.name.trim(),
      allowed_cidrs: enrollModal.allowedCidrsText
        .split(/[,\s，]+/)
        .map((item) => item.trim())
        .filter(Boolean),
      expires_in_secs: Math.max(60, Math.round(enrollModal.expiresHours * 3600)),
      max_uses: enrollModal.maxUses,
    })
    enrollModal.show = false
    enrollmentReveal.tokenId = created.id
    enrollmentReveal.token = created.token
    enrollmentReveal.show = true
    message.success('自动注册令牌已创建，明文只显示一次')
    await loadEnrollmentTokens()
  } catch (error) {
    message.error(error instanceof Error ? error.message : '创建自动注册令牌失败')
  } finally {
    enrollModal.submitting = false
  }
}

function revokeEnrollmentToken(token: EnrollmentToken) {
  dialog.warning({
    title: '撤销自动注册令牌',
    content: `撤销“${token.name}”？撤销后尚未完成首次配网的新节点将无法再用它自动注册。`,
    positiveText: '确认撤销',
    negativeText: '取消',
    onPositiveClick: async () => {
      try {
        await api.delete(`/nodes/enrollment-tokens/${token.id}`)
        message.success('自动注册令牌已撤销')
        await loadEnrollmentTokens()
      } catch (error) {
        message.error(error instanceof Error ? error.message : '撤销失败')
      }
    },
  })
}

async function loadFirmwareImages() {
  try {
    const result = await api.get<{ items: FirmwareImage[] }>('/firmware')
    firmwareImages.value = result.items
    if (!otaModal.firmwareId && result.items.length > 0) {
      otaModal.firmwareId = result.items[0].id
    }
  } catch (error) {
    message.error(error instanceof Error ? error.message : '加载固件列表失败')
  }
}

const firmwareUploadRef = ref<UploadInst | null>(null)

function handleFirmwareUploadChange(options: { fileList: UploadFileInfo[] }) {
  const latest = options.fileList[options.fileList.length - 1]
  const file = latest?.file ?? null
  if (!file) {
    otaModal.uploadFile = null
    return
  }
  if (!file.name.toLowerCase().endsWith('.bin')) {
    message.warning('请选择 .bin 格式的固件镜像')
    otaModal.uploadFile = null
    firmwareUploadRef.value?.clear()
    return
  }
  otaModal.uploadFile = file
  if (!otaModal.uploadVersion.trim()) {
    const match = file.name.match(/(\d+\.\d+\.\d+)/)
    otaModal.uploadVersion = match ? match[1] : ''
  }
}

function clearFirmwareFile() {
  otaModal.uploadFile = null
  firmwareUploadRef.value?.clear()
}

async function uploadFirmware() {
  if (!otaModal.uploadFile) {
    message.warning('请选择 ESP32-C3 应用镜像 .bin 文件')
    return
  }
  if (!otaModal.uploadVersion.trim()) {
    message.warning('请填写固件版本号，例如 2.0.0')
    return
  }
  otaModal.uploading = true
  try {
    const form = new FormData()
    form.append('version', otaModal.uploadVersion.trim())
    form.append('notes', otaModal.uploadNotes.trim())
    form.append('file', otaModal.uploadFile)
    const created = await api.post<FirmwareImage>('/firmware', form)
    otaModal.firmwareId = created.id
    otaModal.uploadFile = null
    otaModal.uploadVersion = ''
    otaModal.uploadNotes = ''
    firmwareUploadRef.value?.clear()
    message.success(`固件 ${created.version} 已上传`)
    await loadFirmwareImages()
  } catch (error) {
    message.error(error instanceof Error ? error.message : '上传固件失败')
  } finally {
    otaModal.uploading = false
  }
}

function deleteFirmware(image: FirmwareImage) {
  dialog.warning({
    title: '删除固件镜像',
    content: `确认删除固件 ${image.version}（${image.filename}）？节点仍运行已下载的镜像不受影响。`,
    positiveText: '确认删除',
    negativeText: '取消',
    onPositiveClick: async () => {
      try {
        await api.delete(`/firmware/${image.id}`)
        if (otaModal.firmwareId === image.id) otaModal.firmwareId = ''
        message.success('固件镜像已删除')
        await loadFirmwareImages()
      } catch (error) {
        message.error(error instanceof Error ? error.message : '删除固件失败')
      }
    },
  })
}

function openWifiModal(node: NodeView) {
  wifiModal.node = node
  wifiModal.ssid = ''
  wifiModal.password = ''
  wifiModal.confirm = false
  wifiModal.result = ''
  wifiModal.show = true
}

async function submitWifi() {
  if (!wifiModal.node) return
  if (!wifiModal.ssid.trim()) {
    message.warning('请填写 Wi-Fi SSID')
    return
  }
  if (wifiModal.password && (wifiModal.password.length < 8 || wifiModal.password.length > 64)) {
    message.warning('Wi-Fi 密码需为 8～64 个字符，开放网络请留空')
    return
  }
  if (!wifiModal.confirm) {
    message.warning('请确认：节点会先保存候选配置，重启试连失败后自动回退')
    return
  }
  wifiModal.submitting = true
  wifiModal.result = ''
  try {
    const response = await api.post<{ message: string }>(`/nodes/${wifiModal.node.id}/wifi`, {
      ssid: wifiModal.ssid.trim(),
      password: wifiModal.password,
      confirm: true,
    })
    wifiModal.result = response.message
    wifiModal.password = ''
    wifiModal.confirm = false
    message.success('节点已接受新 Wi-Fi 配置，正在重启试连')
  } catch (error) {
    message.error(error instanceof Error ? error.message : '下发 Wi-Fi 配置失败')
  } finally {
    wifiModal.submitting = false
  }
}

function openCreate() {
  nodeModal.editing = null
  nodeForm.name = ''
  nodeForm.base_url = ''
  nodeForm.allowCidrsText = ''
  nodeForm.max_pulse_ms = 1000
  nodeForm.heartbeat_interval_ms = 5000
  nodeForm.tls_verify = true
  nodeForm.tls_fingerprint = ''
  nodeForm.enabled = true
  nodeForm.channels = [
    {
      channel: 0,
      name: 'POWER SW',
      gpio: 4,
      idle_level: 1,
      active_level: 0,
      pulse_ms: 150,
      max_pulse_ms: 1000,
    },
  ]
  nodeModal.show = true
}

function openEdit(node: NodeView) {
  nodeModal.editing = node
  nodeForm.name = node.name
  nodeForm.base_url = node.base_url
  nodeForm.allowCidrsText = node.allow_cidrs.join(', ')
  nodeForm.max_pulse_ms = node.max_pulse_ms
  nodeForm.heartbeat_interval_ms = node.heartbeat_interval_ms
  nodeForm.tls_verify = node.tls_verify
  nodeForm.tls_fingerprint = node.tls_fingerprint ?? ''
  nodeForm.enabled = node.enabled
  nodeForm.channels = cloneChannels(node.channels)
  nodeModal.show = true
}

function parseCidrs() {
  return nodeForm.allowCidrsText
    .split(/[,\s，]+/)
    .map((item) => item.trim())
    .filter(Boolean)
}

function validateChannelDraft(channel: ChannelDraft, nodeMaxPulse: number) {
  if (!Number.isInteger(channel.channel) || channel.channel < 0 || channel.channel > 15) {
    return '通道编号必须在 0～15 之间'
  }
  if (channel.gpio === null || !Number.isInteger(channel.gpio) || channel.gpio < 0 || channel.gpio > 21) {
    return 'GPIO 必须在 0～21 之间'
  }
  if (channel.gpio === 9) return 'GPIO9 是 BOOT 启动配置引脚，禁止分配给继电器'
  if (channel.idle_level === channel.active_level) return '常态电平与有效电平必须不同'
  if (channel.pulse_ms < 10 || channel.pulse_ms > 1000) return '默认脉冲必须在 10～1000 ms 之间'
  const maxAllowed = Math.min(nodeMaxPulse, 1000)
  if (channel.max_pulse_ms < 50 || channel.max_pulse_ms > maxAllowed) {
    return `最大脉冲必须在 50～${maxAllowed} ms 之间`
  }
  if (channel.pulse_ms > channel.max_pulse_ms) return '默认脉冲不能大于最大脉冲'
  return ''
}

function validateChannels(channels: ChannelDraft[], nodeMaxPulse: number) {
  if (channels.length === 0) return '至少需要一个继电器通道'
  if (channels.length > 16) return '一个节点最多支持 16 路通道'
  const channelsSeen = new Set<number>()
  const gpioSeen = new Set<number>()
  for (let index = 0; index < channels.length; index += 1) {
    const channel = channels[index]
    const error = validateChannelDraft(channel, nodeMaxPulse)
    if (error) return `通道 ${index + 1}：${error}`
    if (channelsSeen.has(channel.channel)) return `通道编号 ${channel.channel} 重复`
    channelsSeen.add(channel.channel)
    if (channel.gpio !== null && gpioSeen.has(channel.gpio)) {
      return `GPIO${channel.gpio} 被多个通道重复使用`
    }
    if (channel.gpio !== null) gpioSeen.add(channel.gpio)
  }
  return ''
}

async function saveNode() {
  if (!nodeForm.name.trim()) {
    message.warning('请填写节点名称')
    return
  }
  if (!nodeForm.base_url.trim()) {
    message.warning('请填写节点 HTTP(S) 地址')
    return
  }
  if (nodeForm.max_pulse_ms < 50 || nodeForm.max_pulse_ms > 1000) {
    message.warning('节点最大脉冲必须在 50～1000 ms 之间')
    return
  }
  if (!nodeModal.editing) {
    const channelError = validateChannels(nodeForm.channels, nodeForm.max_pulse_ms)
    if (channelError) {
      message.warning(channelError)
      return
    }
  }
  savingNode.value = true
  try {
    if (nodeModal.editing) {
      const payload = {
        name: nodeForm.name.trim(),
        base_url: nodeForm.base_url.trim(),
        allow_cidrs: parseCidrs(),
        max_pulse_ms: nodeForm.max_pulse_ms,
        heartbeat_interval_ms: nodeForm.heartbeat_interval_ms,
        tls_verify: nodeForm.tls_verify,
        enabled: nodeForm.enabled,
      }
      if (nodeForm.tls_fingerprint.trim()) {
        ;(payload as Record<string, unknown>).tls_fingerprint = nodeForm.tls_fingerprint.trim()
      }
      await api.patch(`/nodes/${nodeModal.editing.id}`, payload)
      message.success('节点配置已保存')
      nodeModal.show = false
      await loadNodes(true)
    } else {
      const created = await api.post<NodeCreated>('/nodes', {
        name: nodeForm.name.trim(),
        base_url: nodeForm.base_url.trim(),
        allow_cidrs: parseCidrs(),
        max_pulse_ms: nodeForm.max_pulse_ms,
        heartbeat_interval_ms: nodeForm.heartbeat_interval_ms,
        tls_verify: nodeForm.tls_verify,
        tls_fingerprint: nodeForm.tls_fingerprint.trim() || null,
        enabled: nodeForm.enabled,
        channels: nodeForm.channels,
      })
      nodeModal.show = false
      openSecretReveal(
        `${created.name} 创建成功`,
        created.name,
        created.token,
        created.force_token,
      )
      message.success('节点已创建，Token 仅显示一次')
      await loadNodes(true)
    }
  } catch (error) {
    message.error(error instanceof Error ? error.message : '保存节点失败')
  } finally {
    savingNode.value = false
  }
}

function openSecretReveal(title: string, nodeName: string, token: string, forceToken = '') {
  secretReveal.title = title
  secretReveal.nodeName = nodeName
  secretReveal.token = token
  secretReveal.forceToken = forceToken
  secretReveal.show = true
}

function closeSecretReveal() {
  secretReveal.show = false
  secretReveal.token = ''
  secretReveal.forceToken = ''
}

async function copyValue(label: string, value: string) {
  if (!value) return
  try {
    await copyText(value)
    message.success(`${label}已复制`)
  } catch {
    message.error('复制失败，请手动选择文本复制')
  }
}

function openChannelEditor(node: NodeView) {
  channelModal.node = node
  channelDrafts.value = cloneChannels(node.channels)
  channelModal.show = true
}

function addChannelDraft() {
  if (!channelModal.node) return
  const created = newChannel(channelDrafts.value)
  if (!created) {
    message.warning('最多支持 16 路通道')
    return
  }
  created.max_pulse_ms = Math.min(created.max_pulse_ms, channelModal.node.max_pulse_ms, 1000)
  channelDrafts.value.push(created)
}

function removeChannelDraft(index: number) {
  if (channelDrafts.value.length <= 1) {
    message.warning('至少保留一路继电器通道')
    return
  }
  channelDrafts.value.splice(index, 1)
}

function changeLevel(item: ChannelDraft, field: 'idle_level' | 'active_level', value: number) {
  item[field] = value
  const other = field === 'idle_level' ? 'active_level' : 'idle_level'
  if (item[other] === value) item[other] = value === 1 ? 0 : 1
}

async function saveChannels() {
  if (!channelModal.node) return
  const channelError = validateChannels(channelDrafts.value, channelModal.node.max_pulse_ms)
  if (channelError) {
    message.warning(channelError)
    return
  }
  savingChannels.value = true
  try {
    const result = await api.put<{ items: unknown[]; pushed?: boolean; push_note?: string | null }>(
      `/nodes/${channelModal.node.id}/channels`,
      channelDrafts.value,
    )
    if (result.pushed === false && result.push_note) {
      message.warning(result.push_note, { duration: 6000 })
    } else {
      message.success('通道配置已保存并下发到节点')
    }
    channelModal.show = false
    await loadNodes(true)
  } catch (error) {
    message.error(error instanceof Error ? error.message : '保存通道失败')
  } finally {
    savingChannels.value = false
  }
}

async function pushChannelsToNode(node: NodeView) {
  busyNodeId.value = node.id
  try {
    await api.post(`/nodes/${node.id}/channels/push`)
    message.success(`通道配置已下发到节点 ${node.name}`)
    await loadNodes(true)
  } catch (error) {
    message.error(error instanceof Error ? error.message : '下发通道失败')
  } finally {
    busyNodeId.value = null
  }
}

async function testNode(node: NodeView, openModal = false) {
  busyNodeId.value = node.id
  if (openModal) {
    statusModal.node = node
    statusModal.show = true
    statusModal.loading = true
  }
  try {
    const result = await api.post<NodeRuntimeStatus>(`/nodes/${node.id}/test`)
    runtimeStatuses[node.id] = result
    message.success(`节点 ${node.name} 连接正常，固件 ${result.firmware}`)
    await loadNodes(true)
  } catch (error) {
    const text = error instanceof Error ? error.message : '测试节点连接失败'
    message.error(text)
    if (openModal) statusModal.show = false
  } finally {
    busyNodeId.value = null
    statusModal.loading = false
  }
}

function openStatus(node: NodeView) {
  statusModal.node = node
  statusModal.show = true
  if (!runtimeStatuses[node.id]) {
    void testNode(node, true)
  } else {
    statusModal.loading = false
  }
}

function syncNodeChannels(node: NodeView) {
  dialog.warning({
    title: '从节点同步通道',
    content: '将读取节点固件中的 GPIO、电平与最大脉冲配置，并覆盖管理端保存的通道列表。不会触发继电器。',
    positiveText: '确认同步',
    negativeText: '取消',
    onPositiveClick: async () => {
      busyNodeId.value = node.id
      try {
        const result = await api.post<{ status: NodeRuntimeStatus }>(`/nodes/${node.id}/sync`)
        runtimeStatuses[node.id] = result.status
        message.success('已从节点同步通道配置')
        await loadNodes(true)
      } catch (error) {
        message.error(error instanceof Error ? error.message : '同步通道失败')
      } finally {
        busyNodeId.value = null
      }
    },
  })
}

function openRelayTest(node: NodeView, channel: NodeChannel) {
  relayModal.node = node
  relayModal.channel = channel
  relayModal.duration_ms = Math.min(Math.max(channel.pulse_ms, 10), channel.max_pulse_ms, node.max_pulse_ms, 1000)
  relayModal.confirm = false
  relayModal.result = null
  relayModal.show = true
}

async function submitRelayTest() {
  if (!relayModal.node || !relayModal.channel) return
  if (!relayModal.confirm) {
    message.warning('请确认已连接真实设备并了解继电器将产生一次脉冲')
    return
  }
  relayModal.submitting = true
  try {
    const result = await api.post<Record<string, unknown>>(
      `/nodes/${relayModal.node.id}/channels/${relayModal.channel.channel}/test`,
      { confirm: true, duration_ms: relayModal.duration_ms },
    )
    relayModal.result = result
    message.success('继电器测试脉冲已执行完成')
    busyNodeId.value = relayModal.node.id
    await loadNodes(true)
  } catch (error) {
    message.error(error instanceof Error ? error.message : '继电器测试失败')
  } finally {
    relayModal.submitting = false
    busyNodeId.value = null
  }
}

function openRotate(node: NodeView) {
  rotateModal.node = node
  rotateModal.rotateForce = false
  rotateModal.show = true
}

async function rotateToken() {
  if (!rotateModal.node) return
  const node = rotateModal.node
  busyNodeId.value = node.id
  try {
    const result = await api.post<RotateResponse>(`/nodes/${node.id}/token/rotate`, {
      force: rotateModal.rotateForce,
    })
    rotateModal.show = false
    openSecretReveal(
      result.rotated_force_token ? '普通 Token 与 Force Token 已轮换' : '普通 Token 已轮换',
      node.name,
      result.token,
      result.force_token ?? '',
    )
    message.warning('旧 Token 已立即失效，请更新节点 NVS 配置')
    await loadNodes(true)
  } catch (error) {
    message.error(error instanceof Error ? error.message : '轮换 Token 失败')
  } finally {
    busyNodeId.value = null
  }
}

async function toggleNodeEnabled(node: NodeView, enabled: boolean) {
  busyNodeId.value = node.id
  try {
    await api.patch(`/nodes/${node.id}`, { enabled })
    message.success(enabled ? '节点已启用' : '节点已禁用')
    await loadNodes(true)
  } catch (error) {
    message.error(error instanceof Error ? error.message : '更新节点状态失败')
  } finally {
    busyNodeId.value = null
  }
}

function deleteNode(node: NodeView) {
  dialog.warning({
    title: '删除节点',
    content: `确认删除“${node.name}”？若仍有设备引用该节点，服务会拒绝删除。`,
    positiveText: '确认删除',
    negativeText: '取消',
    onPositiveClick: async () => {
      try {
        await api.delete(`/nodes/${node.id}`)
        nodes.value = nodes.value.filter((item) => item.id !== node.id)
        message.success('节点已删除')
      } catch (error) {
        message.error(error instanceof Error ? error.message : '删除节点失败')
      }
    },
  })
}

async function openProvisioningReal(node: NodeView) {
  provisioningModal.node = node
  provisioningModal.show = true
  provisioningModal.loading = true
  provisioningModal.data = null
  try {
    provisioningModal.data = await api.get<Record<string, any>>(`/nodes/${node.id}/provisioning`)
  } catch (error) {
    message.error(error instanceof Error ? error.message : '读取配网信息失败')
  } finally {
    provisioningModal.loading = false
  }
}

async function openOta(node: NodeView) {
  otaModal.node = node
  otaModal.show = true
  otaModal.loading = true
  otaModal.status = null
  otaModal.message = ''
  otaModal.firmwareId = ''
  otaModal.uploadFile = null
  otaModal.uploadVersion = ''
  otaModal.uploadNotes = ''
  firmwareUploadRef.value?.clear()
  try {
    await Promise.all([loadFirmwareImages(), refreshOtaStatus()])
    startOtaPolling()
  } catch (error) {
    otaModal.message = error instanceof Error ? error.message : '读取 OTA 状态失败'
  } finally {
    otaModal.loading = false
  }
}

async function refreshOtaStatus(silent = false) {
  if (!otaModal.node) return
  if (!silent) otaModal.refreshing = true
  try {
    otaModal.status = await api.get<OtaStatusResponse>(`/nodes/${otaModal.node.id}/ota/status`)
  } finally {
    otaModal.refreshing = false
  }
}

function stopOtaPolling() {
  if (otaPollTimer !== null) {
    window.clearInterval(otaPollTimer)
    otaPollTimer = null
  }
}

function startOtaPolling() {
  stopOtaPolling()
  otaPollTimer = window.setInterval(() => {
    if (!otaModal.show) {
      stopOtaPolling()
      return
    }
    void refreshOtaStatus(true).catch(() => undefined)
  }, 3000)
}

async function triggerOta() {
  if (!otaModal.node) return
  if (!otaModal.firmwareId) {
    message.warning('请先上传并选择固件镜像')
    return
  }
  otaModal.message = ''
  otaModal.triggering = true
  try {
    await api.post(`/nodes/${otaModal.node.id}/ota`, { firmware_id: otaModal.firmwareId })
    otaModal.message = 'OTA 流程已提交，节点正在下载并校验固件'
    message.success('OTA 已启动')
    await loadNodes(true)
    await refreshOtaStatus()
  } catch (error) {
    otaModal.message = error instanceof Error ? error.message : '启动 OTA 失败'
    message.error(otaModal.message)
  } finally {
    otaModal.triggering = false
  }
}

function closeOtaModal() {
  stopOtaPolling()
  otaModal.show = false
}

function formatUptime(ms?: number | null) {
  if (!ms && ms !== 0) return '—'
  const seconds = Math.floor(ms / 1000)
  const hours = Math.floor(seconds / 3600)
  const minutes = Math.floor((seconds % 3600) / 60)
  const remain = seconds % 60
  return `${hours} 时 ${minutes} 分 ${remain} 秒`
}

watch(
  () => realtime.resyncVersion,
  () => {
    void loadNodes(true)
    void loadLocalNode(true)
    if (auth.isAdmin) void loadEnrollmentTokens()
  },
)

onMounted(() => {
  void loadNodes()
  void loadLocalNode()
  void loadEnrollmentTokens()
})
</script>

<template>
  <div class="page nodes-view">
    <header class="page-header nodes-header">
      <div>
        <h1 class="page-title">节点管理</h1>
        <p class="page-subtitle">本机 GPIO 与 ESP32-C3 节点的在线状态、通道和固件</p>
      </div>
      <div class="row">
        <n-button quaternary @click="router.push('/topology')">引脚与端口拓扑 →</n-button>
        <n-button v-if="auth.isAdmin" type="primary" @click="openEnrollToken">＋ 创建自动注册令牌</n-button>
      </div>
    </header>

    <section class="summary-bar pd-card">
      <div class="summary-item">
        <span>本机节点</span>
        <strong class="ok">在线</strong>
      </div>
      <div class="summary-item">
        <span>ESP32-C3 节点</span>
        <strong :class="onlineCount === nodes.length ? 'ok' : 'warn'">
          {{ onlineCount }} / {{ nodes.length }}
        </strong>
      </div>
      <div class="summary-item">
        <span>继电器通道</span>
        <strong>{{ channelCount }}</strong>
      </div>
      <div v-if="auth.isAdmin" class="summary-item">
        <span>注册令牌</span>
        <strong>{{ activeTokenCount }} 可用</strong>
      </div>
      <div class="summary-item summary-hint">
        <span>固件上传</span>
        <strong>{{ firmwareImages.length }} 个可用</strong>
      </div>
    </section>

    <details class="safety-fold">
      <summary>接线与供电约束：GPIO 3.3V，继电器只用无源干接点</summary>
      <p>
        ESP32-C3 GPIO 为 3.3V 逻辑，禁止输入 5V；GPIO9 不分配给继电器。继电器输出端必须使用 COM/NO/NC
        无源干接点，禁止向电脑主板 POWER SW/RESET SW 注入电压，禁止与主板强制共地。
      </p>
    </details>

    <div class="nodes-grid" :class="{ 'no-aside': !auth.isAdmin }">
      <section class="stack nodes-main">
        <LocalNodeCard
          :topology="localTopology"
          :loading="loadingLocalNode"
          :error="localNodeError"
          @refresh="loadLocalNode()"
        />

        <section class="pd-card pd-card-pad stack nodes-panel">
          <div class="nodes-panel-head">
            <div>
              <h2 class="section-title">ESP32-C3 节点</h2>
              <p class="section-subtitle">
                {{ filteredNodes.length }} / {{ nodes.length }} 个 · 状态来自心跳与实时通道
              </p>
            </div>
            <n-input
              v-model:value="query"
              clearable
              size="small"
              placeholder="搜索名称、地址、IP 或固件"
              style="width: min(260px, 100%)"
            />
          </div>

          <div v-if="loading" class="stack">
            <n-skeleton text :repeat="8" />
          </div>
          <div v-else-if="filteredNodes.length === 0" class="empty-state">
            {{ nodes.length ? '没有符合搜索条件的节点。' : '尚未注册 ESP32-C3 节点。' }}
          </div>
          <div v-else class="node-list">
            <article
              v-for="node in filteredNodes"
              :key="node.id"
              class="node-card"
              :class="{ 'is-off': !node.enabled }"
            >
              <div class="node-head">
                <span class="node-dot" :class="{ online: isOnline(node) }" />
                <div class="node-title">
                  <div class="node-name">
                    <strong>{{ node.name }}</strong>
                    <n-tag size="small" :bordered="false" :type="isOnline(node) ? 'success' : 'default'">
                      {{ isOnline(node) ? '在线' : '离线' }}
                    </n-tag>
                    <n-tag v-if="!node.enabled" size="small" type="warning" :bordered="false">已禁用</n-tag>
                  </div>
                  <div class="muted small-text node-keyline">
                    {{ ipOf(node) || node.base_url }} · 固件 {{ firmwareOf(node) || '未上报' }} ·
                    {{ node.channels.length }} 路通道 · 心跳 {{ formatTime(node.last_seen) }}
                  </div>
                </div>
                <n-switch
                  :value="node.enabled"
                  :disabled="!auth.isAdmin || busyNodeId === node.id"
                  :loading="busyNodeId === node.id"
                  @update:value="(value: boolean) => toggleNodeEnabled(node, value)"
                />
              </div>

              <div v-if="node.channels.length" class="channel-rows">
                <div v-for="channel in node.channels" :key="channel.channel" class="channel-row">
                  <span class="ch-tag">CH{{ channel.channel }}</span>
                  <span class="ch-name">{{ channel.name || '未命名' }}</span>
                  <span class="muted small-text mono">
                    GPIO{{ channel.gpio ?? '—' }} · {{ channel.idle_level }}→{{ channel.active_level }}
                  </span>
                  <span class="muted small-text">{{ channel.pulse_ms }} / {{ channel.max_pulse_ms }} ms</span>
                  <n-button
                    v-if="auth.isAdmin"
                    class="ch-test"
                    size="tiny"
                    quaternary
                    type="warning"
                    :disabled="!node.enabled"
                    @click="openRelayTest(node, channel)"
                  >
                    脉冲测试
                  </n-button>
                </div>
              </div>
              <div v-else class="muted small-text">该节点尚未配置继电器通道。</div>

              <div v-if="nodePins(node).length" class="gpio-strip">
                <div class="gpio-strip-head">
                  <span class="gpio-strip-title">逻辑 GPIO</span>
                  <span class="muted small-text">
                    已用 {{ nodeBusyPins(node).length }} / {{ nodePins(node).length }}
                    <template v-if="topologyNode(node)">
                      · {{ topologyNode(node)!.board }}
                    </template>
                  </span>
                  <n-button size="tiny" quaternary @click="toggleNodeGpio(node)">
                    {{ expandedGpio.has(node.id) ? '收起' : `全部 GPIO（${nodePins(node).length}）` }}
                  </n-button>
                  <router-link class="gpio-topology-link" to="/topology">拓扑 →</router-link>
                </div>
                <div v-if="shownNodePins(node).length" class="gpio-chips">
                  <div
                    v-for="pin in shownNodePins(node)"
                    :key="`${pin.gpio}`"
                    class="gpio-chip"
                    :class="pin.status"
                  >
                    <span class="gpio-label mono">{{ pin.label }}</span>
                    <n-tag size="tiny" :type="pinStatusType(pin)" :bordered="false">
                      {{ pinStatusLabel(pin) }}
                    </n-tag>
                    <span v-if="pinUseText(pin)" class="gpio-use">{{ pinUseText(pin) }}</span>
                    <span v-else class="muted small-text gpio-use">{{ pin.function }}</span>
                  </div>
                </div>
                <div v-else class="muted small-text gpio-idle">
                  全部 {{ nodePins(node).length }} 路 GPIO 空闲，没有绑定设备动作。
                </div>
                <div
                  v-if="expandedGpio.has(node.id) && topologyNode(node)"
                  class="muted small-text gpio-note"
                >
                  {{ topologyNode(node)!.pin_note }}
                </div>
              </div>

              <div class="node-foot">
                <div class="row">
                  <n-button
                    v-if="auth.isOperator"
                    size="small"
                    secondary
                    :loading="busyNodeId === node.id"
                    @click="testNode(node)"
                  >
                    测试连接
                  </n-button>
                  <n-button size="small" secondary @click="openStatus(node)">实时状态</n-button>
                  <n-button v-if="auth.isAdmin" size="small" secondary @click="openEdit(node)">
                    编辑节点
                  </n-button>
                </div>
                <n-dropdown
                  v-if="auth.isOperator"
                  trigger="click"
                  :options="nodeMenu(node)"
                  @select="(key: string) => handleNodeMenu(key, node)"
                >
                  <n-button size="small" quaternary>更多 ▾</n-button>
                </n-dropdown>
              </div>

              <details class="node-details">
                <summary>技术详情</summary>
                <div class="node-meta">
                  <div>
                    <span>节点 ID</span>
                    <strong class="mono">{{ node.id }}</strong>
                  </div>
                  <div>
                    <span>访问地址</span>
                    <strong class="mono">{{ node.base_url }}</strong>
                  </div>
                  <div>
                    <span>节点 IP / 来源</span>
                    <strong class="mono">
                      {{ ipOf(node) || '未知' }}
                      <n-tag size="tiny" :bordered="false">{{ node.ip_source || 'unknown' }}</n-tag>
                    </strong>
                  </div>
                  <div>
                    <span>MAC / RSSI</span>
                    <strong class="mono">{{ macOf(node) }} · {{ rssiOf(node) }}</strong>
                  </div>
                  <div>
                    <span>监听端口</span>
                    <strong class="small-text">{{ portSummary(node) }}</strong>
                  </div>
                  <div>
                    <span>心跳周期 / 最大脉冲</span>
                    <strong>{{ node.heartbeat_interval_ms }} ms / {{ node.max_pulse_ms }} ms</strong>
                  </div>
                  <div>
                    <span>IP 更新时间</span>
                    <strong>{{ formatTime(node.ip_updated_at) }}</strong>
                  </div>
                  <div>
                    <span>Token 指纹（节点 / 强制）</span>
                    <strong class="mono">{{ node.token_hint || '—' }} / {{ node.force_token_hint || '—' }}</strong>
                  </div>
                </div>
              </details>
            </article>
          </div>
        </section>
      </section>

      <aside v-if="auth.isAdmin" class="stack nodes-aside">
        <section class="pd-card pd-card-pad stack enrollment-panel">
          <div class="row-between">
            <div>
              <h2 class="section-title">自动注册令牌</h2>
              <p class="section-subtitle">{{ activeTokenCount }} 个可用 · 固件首次配网填写一次</p>
            </div>
            <n-button size="tiny" quaternary :loading="loadingEnrollments" @click="loadEnrollmentTokens">
              刷新
            </n-button>
          </div>

          <details class="enroll-flow">
            <summary>配网流程</summary>
            <p>
              刷机 → 连接热点 <code>PowerNode-XXXXXX</code>（AP 无密码）→ 打开
              <code>http://192.168.4.1/manage</code> → 管理员密码（默认 <code>admin</code>）→
              扫描并点选 2.4GHz Wi-Fi（密码手动输入）→ 填写服务端 URL、下方一次性 Enrollment
              Token、节点名与通道 JSON。联网后可用 <code>http://powernode-xxxxxx.local/manage</code>
              或节点 IP 管理；GPIO9 短按可临时进入配网，不清除旧配置。
            </p>
          </details>

          <div v-if="enrollmentTokens.length === 0" class="muted small-text">
            尚未创建自动注册令牌。点击右上角「创建自动注册令牌」即可。
          </div>
          <div v-else class="token-list">
            <article
              v-for="token in enrollmentTokens"
              :key="token.id"
              class="token-row"
              :class="{ 'muted-token': Boolean(token.revoked_at || token.use_count >= token.max_uses) }"
            >
              <div class="token-head">
                <strong>{{ token.name }}</strong>
                <n-tag v-if="token.revoked_at" size="small" type="error" :bordered="false">已撤销</n-tag>
                <n-tag
                  v-else-if="token.use_count >= token.max_uses"
                  size="small"
                  type="warning"
                  :bordered="false"
                >
                  已用尽
                </n-tag>
                <n-tag v-else size="small" type="success" :bordered="false">可用</n-tag>
              </div>
              <div class="muted small-text">
                {{ token.use_count }} / {{ token.max_uses }} 次 · 有效期 {{ formatTime(token.expires_at) }}
              </div>
              <div class="muted small-text mono token-id">{{ token.id }}</div>
              <div class="muted small-text mono">
                {{ token.allowed_cidrs.length ? token.allowed_cidrs.join(', ') : '来源不限' }} ·
                {{ token.secret_hint || '—' }}
              </div>
              <div v-if="!token.revoked_at" class="row row-end">
                <n-button size="tiny" secondary type="error" @click="revokeEnrollmentToken(token)">
                  撤销令牌
                </n-button>
              </div>
            </article>
          </div>

          <div class="enroll-foot">
            <n-button size="tiny" quaternary @click="openCreate">手动登记节点（兼容方式）</n-button>
          </div>
        </section>
      </aside>
    </div>

    <n-modal
      v-model:show="nodeModal.show"
      preset="card"
      :title="nodeModal.editing ? '编辑节点' : '注册 ESP32-C3 节点'"
      style="width: min(820px, 96vw)"
      :mask-closable="false"
    >
      <div class="stack">
        <n-alert v-if="!nodeModal.editing" type="info">
          创建时由服务端生成独立节点 Token 与 Force Token，明文只在完成后显示一次。首次连接前，请把二者填入固件配网页面并保存到 NVS。
        </n-alert>
        <div class="form-grid">
          <label class="field">
            <span>节点名称 *</span>
            <n-input v-model:value="nodeForm.name" placeholder="例如：书房 PC 节点" />
          </label>
          <label class="field">
            <span>节点 Base URL *</span>
            <n-input v-model:value="nodeForm.base_url" placeholder="http://192.168.1.42" />
          </label>
          <label class="field">
            <span>允许来源 CIDR（逗号或空格分隔，可留空）</span>
            <n-input v-model:value="nodeForm.allowCidrsText" placeholder="192.168.1.0/24" />
          </label>
          <label class="field">
            <span>固件通道最大脉冲 (ms)</span>
            <n-input-number v-model:value="nodeForm.max_pulse_ms" :min="50" :max="1000" :step="50" />
          </label>
          <label class="field">
            <span>心跳周期 (ms)</span>
            <n-input-number v-model:value="nodeForm.heartbeat_interval_ms" :min="1000" :max="60000" :step="1000" />
          </label>
          <label class="field">
            <span>HTTPS 校验</span>
            <div class="row switch-field">
              <n-switch v-model:value="nodeForm.tls_verify" />
              <span class="small-text">
                {{ nodeForm.tls_verify ? '校验证书' : '跳过校验（仅可信局域网）' }}
              </span>
            </div>
          </label>
          <label class="field">
            <span>证书 SHA-256 指纹（可选）</span>
            <n-input v-model:value="nodeForm.tls_fingerprint" placeholder="AA:BB:..." />
          </label>
          <label class="field switch-field">
            <span>启用节点</span>
            <n-switch v-model:value="nodeForm.enabled" />
          </label>
        </div>

        <template v-if="!nodeModal.editing">
          <hr class="soft-divider" />
          <div class="row-between">
            <div>
              <h3 class="section-title">初始继电器通道</h3>
              <p class="section-subtitle">这些值将作为管理端期望配置；固件 NVS 中的通道需在首次配网页面填写</p>
            </div>
            <n-button size="small" secondary @click="nodeForm.channels.push(newChannel(nodeForm.channels) ?? nodeForm.channels[0])">
              ＋ 添加通道
            </n-button>
          </div>
          <div v-for="(channel, index) in nodeForm.channels" :key="index" class="channel-editor-row">
            <div class="channel-row-head">
              <strong>通道 {{ index + 1 }}</strong>
              <n-button size="tiny" quaternary type="error" @click="nodeForm.channels.splice(index, 1)">移除</n-button>
            </div>
            <div class="channel-fields">
              <label class="field">
                <span>通道号</span>
                <n-input-number v-model:value="channel.channel" :min="0" :max="15" :precision="0" />
              </label>
              <label class="field">
                <span>名称</span>
                <n-input v-model:value="channel.name" placeholder="POWER SW" />
              </label>
              <label class="field">
                <span>GPIO</span>
                <n-input-number v-model:value="channel.gpio" :min="0" :max="21" :precision="0" />
              </label>
              <label class="field">
                <span>常态电平</span>
                <n-select
                  :value="channel.idle_level"
                  :options="[{ label: '低 (0)', value: 0 }, { label: '高 (1)', value: 1 }]"
                  @update:value="(value: number) => changeLevel(channel, 'idle_level', value)"
                />
              </label>
              <label class="field">
                <span>有效电平</span>
                <n-select
                  :value="channel.active_level"
                  :options="[{ label: '低 (0)', value: 0 }, { label: '高 (1)', value: 1 }]"
                  @update:value="(value: number) => changeLevel(channel, 'active_level', value)"
                />
              </label>
              <label class="field">
                <span>默认脉冲 (ms)</span>
                <n-input-number v-model:value="channel.pulse_ms" :min="10" :max="1000" />
              </label>
              <label class="field">
                <span>最大脉冲 (ms)</span>
                <n-input-number v-model:value="channel.max_pulse_ms" :min="50" :max="nodeForm.max_pulse_ms" />
              </label>
            </div>
          </div>
        </template>
      </div>
      <template #footer>
        <div class="row row-end">
          <n-button @click="nodeModal.show = false">取消</n-button>
          <n-button type="primary" :loading="savingNode" @click="saveNode">
            {{ nodeModal.editing ? '保存节点' : '注册并生成 Token' }}
          </n-button>
        </div>
      </template>
    </n-modal>

    <n-modal
      v-model:show="enrollModal.show"
      preset="card"
      title="创建自动注册令牌"
      style="width: min(620px, 95vw)"
      :mask-closable="false"
    >
      <div class="stack">
        <n-alert type="info">
          固件首次配网只需填写此令牌一次。节点完成注册后会把 Enrollment Token 替换为独立的 Node Token 与 Force Token，并保存到 NVS。
        </n-alert>
        <label class="field">
          <span>令牌名称 *</span>
          <n-input v-model:value="enrollModal.name" placeholder="例如：宿舍批次 01" />
        </label>
        <div class="form-grid">
          <label class="field">
            <span>允许来源 CIDR（可留空）</span>
            <n-input
              v-model:value="enrollModal.allowedCidrsText"
              placeholder="192.168.1.0/24, 10.0.0.0/8"
            />
          </label>
          <label class="field">
            <span>有效时长（小时）</span>
            <n-input-number v-model:value="enrollModal.expiresHours" :min="1" :max="2160" />
          </label>
          <label class="field">
            <span>最大注册次数</span>
            <n-input-number v-model:value="enrollModal.maxUses" :min="1" :max="10000" />
          </label>
        </div>
      </div>
      <template #footer>
        <div class="row row-end">
          <n-button @click="enrollModal.show = false">取消</n-button>
          <n-button type="primary" :loading="enrollModal.submitting" @click="createEnrollmentToken">
            创建并显示一次性明文
          </n-button>
        </div>
      </template>
    </n-modal>

    <n-modal
      v-model:show="enrollmentReveal.show"
      preset="card"
      title="自动注册令牌已创建"
      style="width: min(640px, 95vw)"
      :mask-closable="false"
    >
      <div class="stack">
        <n-alert type="warning" title="明文只显示这一次">
          请立即复制 Enrollment Token ID 与 Token，并在节点本地管理页首次配网时填写。关闭后服务端不会再次显示明文。
        </n-alert>
        <div class="secret-box">
          <div class="row-between">
            <strong>Enrollment Token ID</strong>
            <n-button size="tiny" secondary @click="copyValue('Token ID', enrollmentReveal.tokenId)">复制</n-button>
          </div>
          <code>{{ enrollmentReveal.tokenId }}</code>
        </div>
        <div class="secret-box">
          <div class="row-between">
            <strong>Enrollment Token</strong>
            <n-button size="tiny" secondary @click="copyValue('Enrollment Token', enrollmentReveal.token)">复制</n-button>
          </div>
          <code>{{ enrollmentReveal.token }}</code>
        </div>
        <div class="muted small-text">
          手机或电脑连接 AP <code>PowerNode-XXXXXX</code>，打开 <code>http://192.168.4.1/manage</code>，
          使用管理员密码登录后填写上述两项、Wi-Fi、服务端 URL（默认已填
          <code>http://powerd.local</code>）与通道配置。
        </div>
      </div>
      <template #footer>
        <div class="row row-end">
          <n-button
            type="primary"
            @click="enrollmentReveal.show = false; enrollmentReveal.token = ''"
          >
            我已保存，关闭
          </n-button>
        </div>
      </template>
    </n-modal>

    <n-modal
      v-model:show="channelModal.show"
      preset="card"
      :title="`编辑通道 · ${channelModal.node?.name ?? ''}`"
      style="width: min(920px, 96vw)"
      :mask-closable="false"
    >
      <div class="stack">
        <n-alert type="warning">
          最多 16 路。通道号与 GPIO 不能重复，GPIO9 是 BOOT 启动配置引脚，禁止用于继电器。每路最大脉冲不超过节点上限
          {{ channelModal.node?.max_pulse_ms ?? 1000 }} ms。
        </n-alert>
        <div v-for="(channel, index) in channelDrafts" :key="index" class="channel-editor-row">
          <div class="channel-row-head">
            <strong>通道 {{ index + 1 }}</strong>
            <n-button size="tiny" quaternary type="error" @click="removeChannelDraft(index)">删除</n-button>
          </div>
          <div class="channel-fields">
            <label class="field">
              <span>通道号</span>
              <n-input-number v-model:value="channel.channel" :min="0" :max="15" :precision="0" />
            </label>
            <label class="field">
              <span>名称</span>
              <n-input v-model:value="channel.name" />
            </label>
            <label class="field">
              <span>GPIO</span>
              <n-input-number v-model:value="channel.gpio" :min="0" :max="21" :precision="0" />
            </label>
            <label class="field">
              <span>常态电平</span>
              <n-select
                :value="channel.idle_level"
                :options="[{ label: '低 (0)', value: 0 }, { label: '高 (1)', value: 1 }]"
                @update:value="(value: number) => changeLevel(channel, 'idle_level', value)"
              />
            </label>
            <label class="field">
              <span>有效电平</span>
              <n-select
                :value="channel.active_level"
                :options="[{ label: '低 (0)', value: 0 }, { label: '高 (1)', value: 1 }]"
                @update:value="(value: number) => changeLevel(channel, 'active_level', value)"
              />
            </label>
            <label class="field">
              <span>默认脉冲 (ms)</span>
              <n-input-number v-model:value="channel.pulse_ms" :min="10" :max="1000" />
            </label>
            <label class="field">
              <span>最大脉冲 (ms)</span>
              <n-input-number
                v-model:value="channel.max_pulse_ms"
                :min="50"
                :max="Math.min(channelModal.node?.max_pulse_ms ?? 1000, 1000)"
              />
            </label>
          </div>
        </div>
        <n-button secondary type="primary" :disabled="channelDrafts.length >= 16" @click="addChannelDraft">
          ＋ 添加通道
        </n-button>
      </div>
      <template #footer>
        <div class="row row-end">
          <n-button @click="channelModal.show = false">取消</n-button>
          <n-button type="primary" :loading="savingChannels" @click="saveChannels">保存通道</n-button>
        </div>
      </template>
    </n-modal>

    <n-modal
      :show="secretReveal.show"
      preset="card"
      :title="secretReveal.title"
      style="width: min(620px, 95vw)"
      :mask-closable="false"
      @update:show="(value: boolean) => { if (!value) closeSecretReveal() }"
    >
      <div class="stack">
        <n-alert type="warning" title="明文只显示这一次">
          请立即复制并写入 {{ secretReveal.nodeName }} 的 NVS 配网页面。关闭后服务端不会再次返回明文。
        </n-alert>
        <div class="secret-box">
          <div class="row-between">
            <strong>节点 Token</strong>
            <n-button size="tiny" secondary @click="copyValue('节点 Token', secretReveal.token)">复制</n-button>
          </div>
          <code>{{ secretReveal.token }}</code>
        </div>
        <div v-if="secretReveal.forceToken" class="secret-box">
          <div class="row-between">
            <strong>Force Token（强制关机独立权限）</strong>
            <n-button size="tiny" secondary @click="copyValue('Force Token', secretReveal.forceToken)">复制</n-button>
          </div>
          <code>{{ secretReveal.forceToken }}</code>
        </div>
        <div v-else class="muted small-text">
          本次未轮换 Force Token；节点继续使用既有 Force Token。
        </div>
      </div>
      <template #footer>
        <div class="row row-end">
          <n-button type="primary" @click="closeSecretReveal">我已保存，关闭</n-button>
        </div>
      </template>
    </n-modal>

    <n-modal
      v-model:show="rotateModal.show"
      preset="card"
      :title="`轮换 Token · ${rotateModal.node?.name ?? ''}`"
      style="width: min(560px, 95vw)"
      :mask-closable="false"
    >
      <div class="stack">
        <n-alert type="warning">
          轮换立即生效，旧 Token 随即失效。节点固件更新 NVS 前，所有签名请求都会失败。
        </n-alert>
        <label class="field switch-field">
          <span>同时轮换 Force Token（强制关机权限）</span>
          <n-switch v-model:value="rotateModal.rotateForce" />
        </label>
        <div class="muted small-text">
          新明文只在提交后显示一次。请准备好串口或临时 AP 配网方式。
        </div>
      </div>
      <template #footer>
        <div class="row row-end">
          <n-button @click="rotateModal.show = false">取消</n-button>
          <n-button type="warning" :loading="busyNodeId === rotateModal.node?.id" @click="rotateToken">
            确认轮换
          </n-button>
        </div>
      </template>
    </n-modal>

    <n-modal
      v-model:show="statusModal.show"
      preset="card"
      :title="`节点实时状态 · ${statusModal.node?.name ?? ''}`"
      style="width: min(860px, 96vw)"
    >
      <div v-if="statusModal.loading" class="stack">
        <n-skeleton text :repeat="8" />
      </div>
      <div v-else-if="statusModal.node && runtimeStatuses[statusModal.node.id]" class="stack">
        <div class="status-summary">
          <div><span>在线状态</span><strong class="ok-text">{{ runtimeStatuses[statusModal.node.id].ok ? '在线' : '异常' }}</strong></div>
          <div><span>固件版本</span><strong>{{ runtimeStatuses[statusModal.node.id].firmware }}</strong></div>
          <div><span>IP / RSSI</span><strong>{{ runtimeStatuses[statusModal.node.id].ip }}{{ runtimeStatuses[statusModal.node.id].rssi !== null && runtimeStatuses[statusModal.node.id].rssi !== undefined ? ` · ${runtimeStatuses[statusModal.node.id].rssi} dBm` : '' }}</strong></div>
          <div><span>运行时长</span><strong>{{ formatUptime(runtimeStatuses[statusModal.node.id].uptime_ms) }}</strong></div>
          <div><span>MAC</span><strong class="mono">{{ runtimeStatuses[statusModal.node.id].mac || '—' }}</strong></div>
          <div><span>看门狗</span><strong>{{ runtimeStatuses[statusModal.node.id].wdt?.enabled ? `启用 / ${runtimeStatuses[statusModal.node.id].wdt?.timeout_ms} ms` : '未上报' }}</strong></div>
          <div><span>当前 Wi-Fi</span><strong>{{ runtimeStatuses[statusModal.node.id].wifi_ssid || '未上报' }}</strong></div>
          <div><span>临时配网 AP</span><strong>{{ runtimeStatuses[statusModal.node.id].portal_active ? '已开启' : '关闭' }}</strong></div>
          <div>
            <span>节点端口</span>
            <strong>
              {{
                (runtimeStatuses[statusModal.node.id].ports ?? [])
                  .map((port) => `${port.transport.toUpperCase()} ${port.port} ${port.service ?? ''}`)
                  .join(' · ') || '未上报'
              }}
            </strong>
          </div>
        </div>
        <div class="runtime-channel-grid">
          <article
            v-for="channel in runtimeStatuses[statusModal.node.id].channels"
            :key="channel.channel"
            class="node-detail-card runtime-channel-card"
            :class="{ fault: channel.fault, busy: channel.busy }"
          >
            <div class="row-between">
              <div>
                <strong>CH{{ channel.channel }}</strong>
                <span class="muted small-text"> · {{ channel.name || '未命名' }}</span>
              </div>
              <n-tag size="small" :type="channel.fault ? 'error' : 'success'" :bordered="false">
                {{ channel.fault ? '故障' : '正常' }}
              </n-tag>
            </div>
            <div class="node-detail-grid">
              <div>
                <span>GPIO / 当前电平</span>
                <strong>GPIO{{ channel.gpio ?? '—' }} · {{ channel.level }}</strong>
              </div>
              <div>
                <span>常态 → 有效</span>
                <strong>{{ channel.idle_level }} → {{ channel.active_level }}</strong>
              </div>
              <div>
                <span>忙碌状态</span>
                <strong>{{ channel.busy ? `是（至 ${channel.busy_until_ms}）` : '否' }}</strong>
              </div>
              <div>
                <span>累计脉冲</span>
                <strong>{{ channel.pulses }} 次</strong>
              </div>
              <div>
                <span>最近脉冲</span>
                <strong>{{ channel.last_pulse_ms }} ms</strong>
              </div>
            </div>
          </article>
        </div>
        <div class="row row-end">
          <n-button secondary @click="statusModal.node && testNode(statusModal.node, true)">重新测试</n-button>
        </div>
      </div>
      <div v-else class="empty-state">暂无实时状态，请先测试节点连接。</div>
    </n-modal>

    <n-modal
      v-model:show="relayModal.show"
      preset="card"
      :title="`继电器脉冲测试 · ${relayModal.node?.name ?? ''} / CH${relayModal.channel?.channel ?? ''}`"
      style="width: min(560px, 95vw)"
      :mask-closable="false"
    >
      <div v-if="relayModal.channel" class="stack">
        <n-alert type="error" title="会触发真实硬件动作">
          这将向 ESP32-C3 发送一次真实脉冲，节点上的继电器会短暂吸合。请确认目标设备已正确接入无源干接点，且当前允许测试。
        </n-alert>
        <div class="channel-summary">
          GPIO{{ relayModal.channel.gpio }} · 常态 {{ relayModal.channel.idle_level }} → 有效
          {{ relayModal.channel.active_level }} · 通道上限 {{ relayModal.channel.max_pulse_ms }} ms
        </div>
        <label class="field">
          <span>测试脉冲时长 (ms)</span>
          <n-input-number
            v-model:value="relayModal.duration_ms"
            :min="10"
            :max="Math.min(relayModal.channel.max_pulse_ms, relayModal.node?.max_pulse_ms ?? 1000, 1000)"
          />
        </label>
        <label class="row small-text">
          <n-switch v-model:value="relayModal.confirm" />
          <span>我确认执行真实继电器脉冲测试</span>
        </label>
        <pre v-if="relayModal.result" class="code-block">{{ prettyJson(relayModal.result) }}</pre>
      </div>
      <template #footer>
        <div class="row row-end">
          <n-button @click="relayModal.show = false">关闭</n-button>
          <n-button
            type="warning"
            :disabled="!relayModal.confirm"
            :loading="relayModal.submitting"
            @click="submitRelayTest"
          >
            执行测试脉冲
          </n-button>
        </div>
      </template>
    </n-modal>

    <n-modal
      v-model:show="provisioningModal.show"
      preset="card"
      :title="`配网与恢复说明 · ${provisioningModal.node?.name ?? ''}`"
      style="width: min(760px, 96vw)"
    >
      <div v-if="provisioningModal.loading" class="stack">
        <n-skeleton text :repeat="7" />
      </div>
      <div v-else-if="provisioningModal.data" class="stack">
        <n-alert type="info" title="推荐：自动注册完成首次配网">
          1. 通过 USB 刷入 <code>powernode-c3-4mb-*.bin</code>；2. 手机/电脑连接
          <code>PowerNode-XXXXXX</code> 开放热点（AP 无密码）；3. 打开
          <code>http://192.168.4.1/manage</code> 并使用设备管理员密码登录（默认 <code>admin</code>）；4. 点击“扫描附近 2.4GHz Wi-Fi”选择 SSID 自动填入（密码手动输入），再填写服务端 URL
          （默认已填 <code>http://powerd.local</code>）、自动注册令牌、节点名与通道 JSON；5. 节点联网后自动注册并换取独立 Token。
        </n-alert>
        <n-alert type="warning" title="已注册节点兼容方式">
          已注册节点仍可在本地管理页或串口 CLI 中重置 Wi-Fi、临时进入配网 AP 或恢复出厂。GPIO9 短按
          50 ms～2 s 只进入临时配网，不清除旧配置；长按 5 秒释放继电器、清除 NVS 并重启。串口 CLI
          <code>help</code> 可查看恢复命令，不输出任何 Token 或密码。
        </n-alert>
        <pre class="code-block">{{ prettyJson({ ...provisioningModal.data, token: '<不返回明文>', force_token: '<不返回明文>' }) }}</pre>
        <div class="muted small-text">
          本地管理页同时支持 Captive Portal 跳转与 <code>http://powernode-xxxxxx.local/manage</code> mDNS
          地址（设备联网后）；若无线连接失败约 60 秒会自动临时开启配网 AP，5 分钟内无操作自动恢复原 Wi-Fi。
        </div>
      </div>
    </n-modal>

    <n-modal
      v-model:show="wifiModal.show"
      preset="card"
      :title="`远程修改 Wi-Fi · ${wifiModal.node?.name ?? ''}`"
      style="width: min(620px, 95vw)"
      :mask-closable="false"
    >
      <div class="stack">
        <n-alert type="warning" title="候选配置与自动回退">
          节点会把新 SSID 和密码保存为 NVS 候选配置，重启后先试连新 Wi-Fi，旧配置保持不动。约 25 秒仍连接失败会自动回退旧 Wi-Fi；成功后才提升为正式配置。密码不会回显或写入日志。
        </n-alert>
        <label class="field">
          <span>新 Wi-Fi SSID *</span>
          <n-input v-model:value="wifiModal.ssid" maxlength="32" placeholder="例如：HomeWiFi" />
        </label>
        <label class="field">
          <span>新 Wi-Fi 密码（开放网络留空）</span>
          <n-input
            v-model:value="wifiModal.password"
            type="password"
            show-password-on="click"
            maxlength="64"
            placeholder="8～64 个字符"
          />
        </label>
        <label class="row small-text">
          <n-switch v-model:value="wifiModal.confirm" />
          <span>我确认下发配置，节点将短暂断开当前连接并重启试连</span>
        </label>
        <n-alert v-if="wifiModal.result" type="success">{{ wifiModal.result }}</n-alert>
      </div>
      <template #footer>
        <div class="row row-end">
          <n-button @click="wifiModal.show = false">关闭</n-button>
          <n-button
            type="warning"
            :disabled="!wifiModal.confirm"
            :loading="wifiModal.submitting"
            @click="submitWifi"
          >
            下发并重启试连
          </n-button>
        </div>
      </template>
    </n-modal>

    <n-modal
      v-model:show="otaModal.show"
      preset="card"
      :title="`固件升级 / OTA · ${otaModal.node?.name ?? ''}`"
      style="width: min(820px, 96vw)"
      :mask-closable="false"
      @update:show="(value: boolean) => { if (!value) closeOtaModal() }"
    >
      <div class="stack">
        <div class="ota-version">
          <span>当前固件版本 / 节点在线状态</span>
          <strong>
            {{ otaModal.node ? firmwareOf(otaModal.node) || '未上报' : '—' }}
            · {{ otaModal.node && isOnline(otaModal.node) ? '在线' : '离线' }}
          </strong>
        </div>
        <n-alert v-if="otaModal.message" type="info">{{ otaModal.message }}</n-alert>
        <n-alert v-if="otaModal.node && !isOnline(otaModal.node)" type="warning">
          节点当前离线，无法下发 OTA；请先恢复节点网络。
        </n-alert>
        <div v-if="otaModal.loading" class="stack"><n-skeleton text :repeat="4" /></div>
        <template v-else>
          <div class="ota-upload">
            <div>
              <strong>上传 ESP32-C3 应用镜像</strong>
              <p>
                仅接受 0xE9 开头的 OTA app 镜像（<code>powernode.bin</code> 或
                <code>powernode-c3-4mb-*.bin</code> 中的 app bin），服务端按 SHA-256 去重并保存。
              </p>
            </div>
            <n-tag :type="otaModal.status?.supported ? 'success' : 'warning'" :bordered="false">
              {{ otaModal.status?.supported ? 'OTA 可用' : '未上报' }}
            </n-tag>
          </div>
          <div class="form-grid">
            <label class="field">
              <span>版本号 *</span>
              <n-input v-model:value="otaModal.uploadVersion" placeholder="例如 2.0.0" />
            </label>
            <label class="field">
              <span>发布说明</span>
              <n-input v-model:value="otaModal.uploadNotes" placeholder="可选" />
            </label>
            <div class="field span-2">
              <span>固件文件（.bin）</span>
              <n-upload
                ref="firmwareUploadRef"
                :show-file-list="false"
                :default-upload="false"
                accept=".bin,application/octet-stream"
                :disabled="otaModal.uploading"
                @change="handleFirmwareUploadChange"
              >
                <n-upload-dragger class="firmware-dragger">
                  <div class="firmware-dragger-title">点击选择文件，或把 .bin 拖到这里</div>
                  <div class="firmware-dragger-hint">
                    powernode.bin · 仅接受 0xE9 开头的 OTA app 镜像
                  </div>
                </n-upload-dragger>
              </n-upload>
              <div v-if="otaModal.uploadFile" class="row firmware-selected">
                <span class="small-text">
                  {{ otaModal.uploadFile.name }}（{{ Math.ceil(otaModal.uploadFile.size / 1024) }} KB）
                </span>
                <n-button size="small" quaternary @click="clearFirmwareFile">清除</n-button>
              </div>
            </div>
          </div>
          <div class="row">
            <n-button secondary :loading="otaModal.uploading" @click="uploadFirmware">
              上传固件镜像
            </n-button>
          </div>

          <hr class="soft-divider" />
          <div v-if="firmwareImages.length === 0" class="muted small-text">
            暂无已上传固件。请先上传 OTA 应用镜像。
          </div>
          <template v-else>
            <label class="field">
              <span>选择要下发的固件</span>
              <n-select
                v-model:value="otaModal.firmwareId"
                :options="firmwareImages.map((image) => ({
                  label: `${image.version} · ${image.filename} · ${Math.ceil(image.size_bytes / 1024)} KB`,
                  value: image.id,
                }))"
              />
            </label>
            <div class="firmware-card-grid">
              <article v-for="image in firmwareImages" :key="image.id" class="node-detail-card">
                <div class="row-between">
                  <div>
                    <strong>{{ image.version }}</strong>
                    <div class="muted small-text mono">{{ image.filename }}</div>
                  </div>
                  <n-button
                    size="tiny"
                    secondary
                    type="error"
                    @click="deleteFirmware(image)"
                  >
                    删除
                  </n-button>
                </div>
                <div class="node-detail-grid">
                  <div>
                    <span>文件大小</span>
                    <strong>{{ Math.ceil(image.size_bytes / 1024) }} KB</strong>
                  </div>
                  <div>
                    <span>上传时间</span>
                    <strong>{{ formatTime(image.created_at) }}</strong>
                  </div>
                  <div class="span-2">
                    <span>SHA-256</span>
                    <strong class="mono small-text" :title="image.sha256">
                      {{ image.sha256.slice(0, 16) }}…
                    </strong>
                  </div>
                </div>
              </article>
            </div>
          </template>

          <hr class="soft-divider" />
          <div class="ota-version">
            <span>最近一次 OTA 任务</span>
            <strong>
              {{
                otaModal.status?.job
                  ? `${otaModal.status.job.state} · ${otaModal.status.job.message}`
                  : '暂无任务'
              }}
            </strong>
          </div>
          <div v-if="otaModal.status?.job" class="muted small-text">
            任务更新：{{ formatTime(otaModal.status.job.updated_at) }}；节点返回：
            <code>{{ prettyJson(otaModal.status.node_status) || '连接失败/未上报' }}</code>
          </div>
          <n-alert type="info">
            节点会通过一次性 capability URL 下载固件，边下载边计算 SHA-256，校验通过后写入非活动 OTA slot 并重启。
            请确保节点能访问管理端地址；建议在系统设置中配置 <code>server.public_url</code>。
          </n-alert>
        </template>
      </div>
      <template #footer>
        <div class="row row-end">
          <n-button @click="closeOtaModal">关闭</n-button>
          <n-button
            secondary
            :loading="otaModal.refreshing"
            @click="refreshOtaStatus()"
          >
            刷新状态
          </n-button>
          <n-button
            type="primary"
            :disabled="!otaModal.firmwareId || !otaModal.node || !isOnline(otaModal.node)"
            :loading="otaModal.triggering"
            @click="triggerOta"
          >
            下发 OTA
          </n-button>
        </div>
      </template>
    </n-modal>
  </div>
</template>

<style scoped>
.nodes-view {
  padding-bottom: 24px;
}
.nodes-view .page-header {
  margin-bottom: 14px;
}
.summary-bar {
  display: flex;
  flex-wrap: wrap;
  gap: 8px 28px;
  padding: 12px 18px;
  margin-bottom: 12px;
}
.summary-item {
  display: flex;
  align-items: baseline;
  gap: 8px;
  min-width: 118px;
}
.summary-item span {
  color: var(--pd-muted);
  font-size: 12px;
}
.summary-item strong {
  font-size: 15px;
  font-weight: 750;
  letter-spacing: -0.01em;
}
.summary-item strong.ok {
  color: #059669;
}
.summary-item strong.warn {
  color: #d97706;
}
.summary-hint {
  margin-left: auto;
}

.safety-fold {
  margin-bottom: 16px;
  border: 1px solid rgba(217, 119, 6, 0.26);
  border-radius: 10px;
  background: rgba(217, 119, 6, 0.05);
  font-size: 12px;
}
.safety-fold summary {
  display: flex;
  align-items: center;
  gap: 7px;
  padding: 9px 14px;
  color: #b45309;
  font-weight: 650;
  cursor: pointer;
  list-style: none;
}
.safety-fold summary::-webkit-details-marker {
  display: none;
}
.safety-fold summary::before {
  content: '⚠';
}
.safety-fold p {
  margin: 0;
  padding: 0 14px 11px;
  color: var(--pd-muted);
  line-height: 1.6;
}

.nodes-grid {
  display: grid;
  grid-template-columns: minmax(0, 1fr) 320px;
  align-items: start;
  gap: 16px;
}
.nodes-grid.no-aside {
  grid-template-columns: minmax(0, 1fr);
}
.nodes-main,
.nodes-aside {
  min-width: 0;
}
.nodes-panel {
  gap: 14px;
}
.nodes-panel-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
}
.nodes-panel-head .section-title {
  margin: 0;
  font-size: 15px;
}
.nodes-panel-head .section-subtitle {
  margin: 2px 0 0;
}

.enrollment-panel {
  gap: 12px;
}
.enroll-flow {
  padding: 8px 11px;
  border: 1px dashed var(--pd-border);
  border-radius: 9px;
  font-size: 12px;
}
.enroll-flow summary {
  color: var(--pd-text);
  font-weight: 650;
  cursor: pointer;
  list-style: none;
}
.enroll-flow summary::-webkit-details-marker {
  display: none;
}
.enroll-flow summary::before {
  content: '▸ ';
  color: var(--pd-muted);
}
.enroll-flow[open] summary::before {
  content: '▾ ';
}
.enroll-flow p {
  margin: 8px 0 0;
  color: var(--pd-muted);
  line-height: 1.6;
}
.enroll-flow code {
  font-family: "SFMono-Regular", Consolas, monospace;
}
.token-list {
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.token-row {
  padding: 10px 12px;
  border: 1px solid var(--pd-border);
  border-radius: 10px;
  background: color-mix(in srgb, var(--pd-panel-solid) 72%, transparent);
  display: flex;
  flex-direction: column;
  gap: 5px;
}
.token-row.muted-token {
  opacity: 0.68;
}
.token-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}
.token-id {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.enroll-foot {
  display: flex;
  justify-content: flex-end;
  padding-top: 8px;
  border-top: 1px dashed var(--pd-border);
}

.node-list {
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.node-card {
  padding: 14px 16px;
  border: 1px solid var(--pd-border);
  border-radius: 13px;
  display: flex;
  flex-direction: column;
  gap: 11px;
  background: color-mix(in srgb, var(--pd-panel-solid) 72%, transparent);
}
.node-card.is-off {
  opacity: 0.72;
}
.node-head {
  display: flex;
  align-items: center;
  gap: 10px;
}
.node-dot {
  flex: 0 0 9px;
  width: 9px;
  height: 9px;
  border-radius: 50%;
  background: #94a3b8;
}
.node-dot.online {
  background: #10b981;
  box-shadow: 0 0 0 4px rgba(16, 185, 129, 0.15);
}
.node-title {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 3px;
}
.node-name {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.node-name strong {
  font-size: 15px;
  letter-spacing: -0.01em;
}
.node-keyline {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.channel-rows {
  border: 1px solid var(--pd-border);
  border-radius: 10px;
  overflow: hidden;
  background: color-mix(in srgb, var(--pd-bg) 45%, transparent);
}
.channel-row {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-wrap: wrap;
  padding: 8px 12px;
  font-size: 12px;
}
.channel-row + .channel-row {
  border-top: 1px solid var(--pd-border);
}
.ch-tag {
  padding: 2px 7px;
  border-radius: 6px;
  background: var(--pd-accent-soft);
  color: var(--pd-accent);
  font-size: 11px;
  font-weight: 750;
}
.ch-name {
  min-width: 84px;
  font-weight: 650;
}
.ch-test {
  margin-left: auto;
}

.gpio-strip {
  display: flex;
  flex-direction: column;
  gap: 7px;
  padding: 9px 11px;
  border: 1px solid var(--pd-border);
  border-radius: 10px;
  background: color-mix(in srgb, var(--pd-bg) 45%, transparent);
}
.gpio-strip-head {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.gpio-strip-title {
  font-size: 11px;
  font-weight: 750;
  letter-spacing: 0.04em;
  color: var(--pd-muted);
  text-transform: uppercase;
}
.gpio-topology-link {
  margin-left: auto;
  color: var(--pd-accent);
  font-size: 12px;
  font-weight: 650;
  text-decoration: none;
  white-space: nowrap;
}
.gpio-topology-link:hover {
  text-decoration: underline;
}
.gpio-chips {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}
.gpio-chip {
  display: flex;
  align-items: center;
  gap: 6px;
  min-width: 0;
  padding: 4px 8px;
  border: 1px solid var(--pd-border);
  border-radius: 8px;
  background: color-mix(in srgb, var(--pd-panel-solid) 78%, transparent);
  font-size: 11px;
}
.gpio-chip.assigned {
  border-color: rgba(16, 185, 129, 0.34);
  background: rgba(16, 185, 129, 0.08);
}
.gpio-chip.channel_only {
  border-color: rgba(217, 119, 6, 0.34);
  background: rgba(217, 119, 6, 0.08);
}
.gpio-label {
  font-weight: 750;
}
.gpio-use {
  overflow: hidden;
  max-width: 340px;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.gpio-idle {
  line-height: 1.5;
}
.gpio-note {
  line-height: 1.5;
}

.node-foot {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-wrap: wrap;
}
.node-details {
  padding-top: 10px;
  border-top: 1px dashed var(--pd-border);
}
.node-details summary {
  color: var(--pd-muted);
  font-size: 12px;
  font-weight: 650;
  cursor: pointer;
  list-style: none;
}
.node-details summary::-webkit-details-marker {
  display: none;
}
.node-details summary::before {
  content: '▸ ';
}
.node-details[open] summary::before {
  content: '▾ ';
}
.node-details[open] summary {
  margin-bottom: 10px;
}
.node-meta {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 10px 16px;
}
.node-meta div {
  min-width: 0;
}
.node-meta span,
.node-meta strong {
  display: block;
}
.node-meta span {
  margin-bottom: 2px;
  color: var(--pd-muted);
  font-size: 10px;
  font-weight: 700;
  text-transform: uppercase;
  letter-spacing: 0.04em;
}
.node-meta strong {
  overflow: hidden;
  text-overflow: ellipsis;
  font-size: 12px;
  font-weight: 650;
}
.runtime-channel-grid,
.firmware-card-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(280px, 1fr));
  gap: 11px;
}
.node-detail-card {
  padding: 13px 14px;
  border: 1px solid var(--pd-border);
  border-radius: 11px;
  background: color-mix(in srgb, var(--pd-panel-solid) 72%, transparent);
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.node-detail-grid {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 7px;
}
.node-detail-grid > div {
  min-width: 0;
  padding: 7px 9px;
  border-radius: 8px;
  background: color-mix(in srgb, var(--pd-bg) 55%, transparent);
}
.node-detail-grid .span-2 {
  grid-column: 1 / -1;
}
.node-detail-grid span,
.node-detail-grid strong {
  display: block;
  overflow: hidden;
  text-overflow: ellipsis;
}
.node-detail-grid span {
  margin-bottom: 2px;
  color: var(--pd-muted);
  font-size: 9px;
  font-weight: 750;
}
.node-detail-grid strong,
.channel-facts strong {
  font-size: 11px;
}
.runtime-channel-card.fault {
  border-color: rgba(220, 38, 38, 0.45);
  background: color-mix(in srgb, var(--pd-danger) 5%, var(--pd-panel-solid));
}
.runtime-channel-card.busy {
  border-color: rgba(217, 119, 6, 0.45);
}
.channel-editor-row {
  padding: 14px;
  border: 1px solid var(--pd-border);
  border-radius: 11px;
  background: color-mix(in srgb, var(--pd-panel-solid) 66%, transparent);
}
.channel-row-head {
  margin-bottom: 10px;
  display: flex;
  align-items: center;
  justify-content: space-between;
}
.channel-fields {
  display: grid;
  grid-template-columns: 0.75fr 1.3fr 0.8fr 0.8fr 0.8fr 0.9fr 0.9fr;
  gap: 10px;
}
.secret-box {
  padding: 13px;
  border: 1px solid var(--pd-border);
  border-radius: 10px;
  background: color-mix(in srgb, var(--pd-bg) 60%, transparent);
}
.secret-box code {
  display: block;
  margin-top: 10px;
  padding: 10px;
  border-radius: 7px;
  background: rgba(15, 23, 42, 0.08);
  font-family: "SFMono-Regular", Consolas, monospace;
  font-size: 12px;
  white-space: pre-wrap;
  word-break: break-all;
  user-select: all;
}
.status-summary {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 10px;
}
.status-summary > div {
  padding: 11px 12px;
  border: 1px solid var(--pd-border);
  border-radius: 9px;
  background: color-mix(in srgb, var(--pd-bg) 55%, transparent);
}
.status-summary span,
.status-summary strong {
  display: block;
}
.status-summary span {
  margin-bottom: 4px;
  color: var(--pd-muted);
  font-size: 10px;
  font-weight: 700;
}
.ok-text {
  color: #059669;
}
.channel-summary {
  padding: 10px 12px;
  border-radius: 8px;
  background: var(--pd-accent-soft);
  color: var(--pd-accent);
  font-size: 12px;
  font-weight: 650;
}
.ota-version {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 12px 14px;
  border: 1px solid var(--pd-border);
  border-radius: 9px;
}
.ota-version span {
  color: var(--pd-muted);
  font-size: 12px;
}
.firmware-dragger {
  padding: 16px 12px;
  text-align: center;
}
.firmware-dragger-title {
  color: var(--pd-text);
  font-size: 13px;
}
.firmware-dragger-hint {
  margin-top: 4px;
  color: var(--pd-muted);
  font-size: 12px;
}
.firmware-selected {
  margin-top: 8px;
}
.ota-upload {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 13px;
  border: 1px dashed var(--pd-border);
  border-radius: 10px;
}
.ota-upload p {
  margin: 4px 0 0;
  color: var(--pd-muted);
  font-size: 11px;
}
@media (max-width: 1240px) {
  .nodes-grid {
    grid-template-columns: minmax(0, 1fr);
  }
}
@media (max-width: 1100px) {
  .channel-fields {
    grid-template-columns: repeat(3, minmax(0, 1fr));
  }
}
@media (max-width: 760px) {
  .summary-hint {
    margin-left: 0;
  }
  .node-meta,
  .status-summary,
  .channel-fields {
    grid-template-columns: 1fr;
  }
  .runtime-channel-grid,
  .firmware-card-grid,
  .node-detail-grid {
    grid-template-columns: 1fr;
  }
  .ch-test {
    margin-left: 0;
  }
}
</style>
