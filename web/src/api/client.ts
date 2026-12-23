import type { AuthResponse } from './types'

const TOKEN_KEY = 'powerd_access_token'
let accessToken: string | null = sessionStorage.getItem(TOKEN_KEY)
let refreshPromise: Promise<AuthResponse> | null = null
let unauthorizedHandler: (() => void) | null = null

export class ApiError extends Error {
  status: number
  code: string

  constructor(message: string, status: number, code = 'request_failed') {
    super(message)
    this.name = 'ApiError'
    this.status = status
    this.code = code
  }
}

export function setAccessToken(token: string | null) {
  accessToken = token
  if (token) {
    sessionStorage.setItem(TOKEN_KEY, token)
  } else {
    sessionStorage.removeItem(TOKEN_KEY)
  }
}

export function getAccessToken() {
  return accessToken
}

export function setUnauthorizedHandler(handler: (() => void) | null) {
  unauthorizedHandler = handler
}

async function parseError(response: Response) {
  let message = `请求失败（HTTP ${response.status}）`
  let code = 'request_failed'
  try {
    const payload = await response.json()
    if (payload?.error?.message) message = payload.error.message
    if (payload?.error?.code) code = payload.error.code
  } catch {
    const text = await response.text().catch(() => '')
    if (text) message = text.slice(0, 300)
  }
  return new ApiError(message, response.status, code)
}

async function refreshDirect(): Promise<AuthResponse> {
  const response = await fetch('/api/v1/auth/refresh', {
    method: 'POST',
    credentials: 'include',
  })
  if (!response.ok) {
    throw await parseError(response)
  }
  const payload = (await response.json()) as AuthResponse
  setAccessToken(payload.access_token)
  return payload
}

export async function refreshAccessToken(): Promise<AuthResponse> {
  if (!refreshPromise) {
    refreshPromise = refreshDirect().finally(() => {
      refreshPromise = null
    })
  }
  return refreshPromise
}

interface RequestOptions {
  method?: string
  body?: unknown
  auth?: boolean
  retryOnUnauthorized?: boolean
  headers?: Record<string, string>
}

export async function apiRequest<T>(path: string, options: RequestOptions = {}): Promise<T> {
  const {
    method = 'GET',
    body,
    auth = true,
    retryOnUnauthorized = true,
    headers = {},
  } = options
  const isFormData = typeof FormData !== 'undefined' && body instanceof FormData
  const requestHeaders: Record<string, string> = { Accept: 'application/json', ...headers }
  if (body !== undefined && !isFormData) requestHeaders['Content-Type'] = 'application/json'
  if (auth && accessToken) requestHeaders.Authorization = `Bearer ${accessToken}`

  let response: Response
  try {
    response = await fetch(`/api/v1${path}`, {
      method,
      headers: requestHeaders,
      credentials: 'include',
      body: body === undefined ? undefined : isFormData ? body : JSON.stringify(body),
    })
  } catch {
    throw new ApiError('无法连接 powerd 服务，请检查网络或服务状态', 0, 'network_error')
  }

  if (
    response.status === 401 &&
    auth &&
    retryOnUnauthorized &&
    path !== '/auth/login' &&
    path !== '/auth/refresh'
  ) {
    try {
      const refreshed = await refreshAccessToken()
      return apiRequest<T>(path, {
        method,
        body,
        auth,
        retryOnUnauthorized: false,
        headers: {
          ...headers,
          Authorization: `Bearer ${refreshed.access_token}`,
        },
      })
    } catch {
      setAccessToken(null)
      unauthorizedHandler?.()
      throw new ApiError('登录已过期，请重新登录', 401, 'unauthorized')
    }
  }

  if (!response.ok) {
    throw await parseError(response)
  }
  if (response.status === 204) return undefined as T
  return (await response.json()) as T
}

export const api = {
  get: <T>(path: string) => apiRequest<T>(path),
  post: <T>(path: string, body?: unknown, options: Omit<RequestOptions, 'method' | 'body'> = {}) =>
    apiRequest<T>(path, { ...options, method: 'POST', body }),
  put: <T>(path: string, body?: unknown) =>
    apiRequest<T>(path, { method: 'PUT', body }),
  patch: <T>(path: string, body?: unknown) =>
    apiRequest<T>(path, { method: 'PATCH', body }),
  delete: <T>(path: string) => apiRequest<T>(path, { method: 'DELETE' }),
}

function dispositionFileName(value: string | null) {
  if (!value) return null
  const match = /filename="?([^";]+)"?/i.exec(value)
  return match ? match[1].trim() : null
}

/**
 * Download a file from an authenticated endpoint and hand it to the browser.
 * Uses the same refresh-once behaviour as `apiRequest`.
 */
export async function apiDownload(path: string, fallbackName = 'download'): Promise<void> {
  const request = (token: string | null) =>
    fetch(`/api/v1${path}`, {
      headers: token ? { Authorization: `Bearer ${token}` } : {},
      credentials: 'include',
    })

  let response: Response
  try {
    response = await request(accessToken)
  } catch {
    throw new ApiError('无法连接 powerd 服务，请检查网络或服务状态', 0, 'network_error')
  }
  if (response.status === 401) {
    try {
      const refreshed = await refreshAccessToken()
      response = await request(refreshed.access_token)
    } catch {
      setAccessToken(null)
      unauthorizedHandler?.()
      throw new ApiError('登录已过期，请重新登录', 401, 'unauthorized')
    }
  }
  if (!response.ok) throw await parseError(response)

  const blob = await response.blob()
  const name = dispositionFileName(response.headers.get('content-disposition')) ?? fallbackName
  const url = URL.createObjectURL(blob)
  const link = document.createElement('a')
  link.href = url
  link.download = name
  document.body.appendChild(link)
  link.click()
  link.remove()
  window.setTimeout(() => URL.revokeObjectURL(url), 10_000)
}
