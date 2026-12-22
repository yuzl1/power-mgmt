import { computed, ref } from 'vue'
import { defineStore } from 'pinia'
import { api, apiRequest, getAccessToken, refreshAccessToken, setAccessToken, setUnauthorizedHandler } from '@/api/client'
import type { AuthResponse, User } from '@/api/types'

export const useAuthStore = defineStore('auth', () => {
  const user = ref<User | null>(null)
  const ready = ref(false)
  let bootstrapPromise: Promise<void> | null = null

  const isAuthenticated = computed(() => Boolean(user.value))
  const isAdmin = computed(() => user.value?.role === 'admin')
  const isOperator = computed(() => user.value?.role === 'admin' || user.value?.role === 'operator')

  function applySession(payload: AuthResponse) {
    setAccessToken(payload.access_token)
    user.value = payload.user
  }

  async function login(username: string, password: string) {
    const payload = await apiRequest<AuthResponse>('/auth/login', {
      method: 'POST',
      body: { username, password },
      auth: false,
      retryOnUnauthorized: false,
    })
    applySession(payload)
    ready.value = true
  }

  async function bootstrap() {
    if (ready.value) return
    if (bootstrapPromise) return bootstrapPromise
    bootstrapPromise = (async () => {
      try {
        if (getAccessToken()) {
          const me = await apiRequest<{ user: User }>('/auth/me', {
            retryOnUnauthorized: false,
          })
          user.value = me.user
        } else {
          const payload = await refreshAccessToken()
          user.value = payload.user
        }
      } catch {
        try {
          const payload = await refreshAccessToken()
          user.value = payload.user
        } catch {
          setAccessToken(null)
          user.value = null
        }
      } finally {
        ready.value = true
        bootstrapPromise = null
      }
    })()
    return bootstrapPromise
  }

  async function refreshUser() {
    const payload = await api.get<{ user: User }>('/auth/me')
    user.value = payload.user
  }

  async function logout() {
    try {
      await apiRequest<void>('/auth/logout', {
        method: 'POST',
        auth: false,
        retryOnUnauthorized: false,
      })
    } finally {
      setAccessToken(null)
      user.value = null
      ready.value = true
    }
  }

  setUnauthorizedHandler(() => {
    user.value = null
  })

  return {
    user,
    ready,
    isAuthenticated,
    isAdmin,
    isOperator,
    login,
    bootstrap,
    refreshUser,
    logout,
  }
})
