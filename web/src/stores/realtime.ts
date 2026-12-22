import { computed, ref } from 'vue'
import { defineStore } from 'pinia'
import { api } from '@/api/client'

export interface DeviceStatusEvent {
  device_id: string
  status: string
  detail: Record<string, unknown>
  at: string
}

export interface NodeStatusEvent {
  node_id: string
  online: boolean
  firmware_version: string | null
  ip_address: string | null
  mac_address: string | null
  rssi: number | null
  channels: unknown[]
  ports: unknown[]
}

export interface RealtimeEvent {
  id: number
  type: string
  data: Record<string, any>
  receivedAt: number
}

export const useRealtimeStore = defineStore('realtime', () => {
  const status = ref<'disconnected' | 'connecting' | 'connected'>('disconnected')
  const deviceStatuses = ref<Record<string, DeviceStatusEvent>>({})
  const nodeStatuses = ref<Record<string, NodeStatusEvent>>({})
  const recentEvents = ref<RealtimeEvent[]>([])
  const logVersion = ref(0)
  const resyncVersion = ref(0)
  let socket: WebSocket | null = null
  let reconnectTimer: number | null = null
  let attempts = 0
  let shouldReconnect = false
  let eventId = 0

  const connected = computed(() => status.value === 'connected')

  function record(type: string, data: Record<string, any>) {
    const event: RealtimeEvent = { id: ++eventId, type, data, receivedAt: Date.now() }
    recentEvents.value = [event, ...recentEvents.value].slice(0, 100)
  }

  function applyMessage(payload: { type: string; data?: Record<string, any> }) {
    const data = payload.data ?? {}
    if (payload.type === 'device.status') {
      const event = data as DeviceStatusEvent
      deviceStatuses.value = { ...deviceStatuses.value, [event.device_id]: event }
    } else if (payload.type === 'node.status') {
      const event = data as unknown as NodeStatusEvent
      nodeStatuses.value = { ...nodeStatuses.value, [event.node_id]: event }
    } else if (payload.type === 'log.appended' || payload.type === 'device.action') {
      logVersion.value += 1
    } else if (payload.type === 'resync') {
      resyncVersion.value += 1
    }
    if (payload.type !== 'ping' && payload.type !== 'connected') {
      record(payload.type, data)
    }
  }

  function scheduleReconnect() {
    if (!shouldReconnect || reconnectTimer !== null) return
    const delay = Math.min(30_000, 1000 * 2 ** Math.min(attempts, 5))
    attempts += 1
    reconnectTimer = window.setTimeout(() => {
      reconnectTimer = null
      void connect()
    }, delay)
  }

  async function connect() {
    if (!shouldReconnect) shouldReconnect = true
    if (socket && (socket.readyState === WebSocket.OPEN || socket.readyState === WebSocket.CONNECTING)) {
      return
    }
    if (reconnectTimer !== null) {
      clearTimeout(reconnectTimer)
      reconnectTimer = null
    }
    status.value = 'connecting'
    try {
      const ticket = await api.post<{ ticket: string; expires_in: number }>('/auth/ws-ticket')
      const url = new URL('/api/v1/ws', window.location.href)
      url.protocol = window.location.protocol === 'https:' ? 'wss:' : 'ws:'
      url.searchParams.set('ticket', ticket.ticket)
      const ws = new WebSocket(url.toString())
      socket = ws
      ws.onopen = () => {
        if (socket !== ws) return
        status.value = 'connected'
        attempts = 0
      }
      ws.onmessage = (event) => {
        try {
          applyMessage(JSON.parse(String(event.data)))
        } catch {
          // Ignore malformed frames rather than killing the realtime channel.
        }
      }
      ws.onclose = () => {
        if (socket !== ws) return
        socket = null
        status.value = 'disconnected'
        scheduleReconnect()
      }
      ws.onerror = () => {
        if (socket === ws) ws.close()
      }
    } catch {
      status.value = 'disconnected'
      scheduleReconnect()
    }
  }

  function disconnect() {
    shouldReconnect = false
    attempts = 0
    if (reconnectTimer !== null) {
      clearTimeout(reconnectTimer)
      reconnectTimer = null
    }
    if (socket) {
      const old = socket
      socket = null
      old.close()
    }
    status.value = 'disconnected'
  }

  function reset() {
    disconnect()
    deviceStatuses.value = {}
    nodeStatuses.value = {}
    recentEvents.value = []
  }

  return {
    status,
    connected,
    deviceStatuses,
    nodeStatuses,
    recentEvents,
    logVersion,
    resyncVersion,
    connect,
    disconnect,
    reset,
  }
})
