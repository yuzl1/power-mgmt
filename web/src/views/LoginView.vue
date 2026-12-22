<script setup lang="ts">
import { computed, ref } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { NAlert, NButton, NInput } from 'naive-ui'
import { useAuthStore } from '@/stores/auth'

const route = useRoute()
const router = useRouter()
const auth = useAuthStore()

const username = ref('')
const password = ref('')
const submitting = ref(false)
const errorMessage = ref('')

const redirectTarget = computed(() => {
  const value = route.query.redirect
  if (typeof value === 'string' && value.startsWith('/') && !value.startsWith('//')) {
    return value
  }
  return '/'
})

async function submit() {
  if (!username.value.trim() || !password.value) {
    errorMessage.value = '请输入用户名和密码'
    return
  }
  submitting.value = true
  errorMessage.value = ''
  try {
    await auth.login(username.value.trim(), password.value)
    await router.replace(redirectTarget.value)
  } catch (error) {
    errorMessage.value = error instanceof Error ? error.message : '登录失败'
  } finally {
    submitting.value = false
  }
}
</script>

<template>
  <main class="login-page">
    <section class="login-hero">
      <div class="login-brand">
        <div class="brand-mark">P</div>
        <span>PowerDeck</span>
      </div>
      <div class="hero-copy">
        <span class="eyebrow">ARM LINUX POWER CONTROL</span>
        <h1>把机房里零散的电源按钮，<br />变成一套可控、可审计的系统。</h1>
        <p>
          鲁班猫 RV1106 统一管理本地 GPIO、USB 继电器与分布式 ESP32-C3 节点。
          每个动作独立配置，每次脉冲都有互斥保护、最大时长限制和操作日志。
        </p>
      </div>
      <div class="safety-grid">
        <div>
          <strong>干接点隔离</strong>
          <span>继电器触点不向主板 POWER SW 注入电压</span>
        </div>
        <div>
          <strong>4～6 秒强关</strong>
          <span>独立管理员权限与设备名二次确认</span>
        </div>
        <div>
          <strong>热加载与实时推送</strong>
          <span>配置生效无需重启，状态通过 WebSocket 更新</span>
        </div>
      </div>
    </section>

    <section class="login-panel">
      <div class="login-card">
        <div>
          <h2>登录管理台</h2>
          <p class="muted">使用本地账号访问远程电源控制服务</p>
        </div>

        <n-alert v-if="errorMessage" type="error" :show-icon="false">
          {{ errorMessage }}
        </n-alert>

        <form class="stack" @submit.prevent="submit">
          <label class="field">
            <span>用户名</span>
            <n-input
              v-model:value="username"
              size="large"
              placeholder="管理员或操作员账号"
              autocomplete="username"
              autofocus
            />
          </label>
          <label class="field">
            <span>密码</span>
            <n-input
              v-model:value="password"
              size="large"
              type="password"
              show-password-on="click"
              placeholder="输入密码"
              autocomplete="current-password"
              @keyup.enter="submit"
            />
          </label>
          <n-button
            type="primary"
            size="large"
            block
            attr-type="submit"
            :loading="submitting"
            @click="submit"
          >
            登录
          </n-button>
        </form>

        <div class="login-foot muted small-text">
          首次部署由 <code>powerd init</code> 创建管理员账号。登录态使用短期 JWT 与可轮换
          HttpOnly Refresh Cookie。
        </div>
      </div>
    </section>
  </main>
</template>

<style scoped>
.login-page {
  min-height: 100vh;
  display: grid;
  grid-template-columns: minmax(0, 1.15fr) minmax(420px, 0.85fr);
}
.login-hero {
  position: relative;
  overflow: hidden;
  min-height: 100vh;
  padding: clamp(28px, 5vw, 72px);
  display: flex;
  flex-direction: column;
  justify-content: space-between;
  color: #effffc;
  background:
    radial-gradient(circle at 80% 18%, rgba(45, 212, 191, 0.34), transparent 19rem),
    radial-gradient(circle at 8% 90%, rgba(59, 130, 246, 0.25), transparent 22rem),
    linear-gradient(145deg, #071a1b 0%, #0c3431 52%, #092521 100%);
}
.login-hero::after {
  content: '';
  position: absolute;
  inset: 0;
  pointer-events: none;
  opacity: 0.22;
  background-image:
    linear-gradient(rgba(255, 255, 255, 0.07) 1px, transparent 1px),
    linear-gradient(90deg, rgba(255, 255, 255, 0.07) 1px, transparent 1px);
  background-size: 42px 42px;
  mask-image: linear-gradient(to bottom, black, transparent 86%);
}
.login-brand,
.hero-copy,
.safety-grid {
  position: relative;
  z-index: 1;
}
.login-brand {
  display: flex;
  align-items: center;
  gap: 12px;
  font-size: 19px;
  font-weight: 800;
  letter-spacing: -0.02em;
}
.brand-mark {
  width: 38px;
  height: 38px;
  border-radius: 11px;
  display: grid;
  place-items: center;
  color: #07312e;
  background: #5eead4;
  box-shadow: 0 8px 24px rgba(45, 212, 191, 0.25);
  font-weight: 900;
}
.hero-copy {
  max-width: 690px;
  margin: 70px 0;
}
.eyebrow {
  display: inline-block;
  margin-bottom: 16px;
  color: #99f6e4;
  font-size: 11px;
  font-weight: 800;
  letter-spacing: 0.18em;
}
.hero-copy h1 {
  margin: 0;
  font-size: clamp(32px, 4.4vw, 58px);
  line-height: 1.18;
  letter-spacing: -0.04em;
}
.hero-copy p {
  max-width: 610px;
  margin: 22px 0 0;
  color: rgba(226, 255, 250, 0.72);
  font-size: 15px;
  line-height: 1.85;
}
.safety-grid {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 12px;
}
.safety-grid > div {
  padding: 14px;
  border-radius: 12px;
  border: 1px solid rgba(153, 246, 228, 0.18);
  background: rgba(3, 27, 26, 0.36);
  backdrop-filter: blur(10px);
}
.safety-grid strong,
.safety-grid span {
  display: block;
}
.safety-grid strong {
  margin-bottom: 5px;
  font-size: 12px;
}
.safety-grid span {
  color: rgba(226, 255, 250, 0.62);
  font-size: 11px;
  line-height: 1.55;
}
.login-panel {
  min-height: 100vh;
  padding: 30px;
  display: grid;
  place-items: center;
}
.login-card {
  width: min(410px, 100%);
  padding: 30px;
  display: flex;
  flex-direction: column;
  gap: 22px;
  border-radius: 18px;
  border: 1px solid var(--pd-border);
  background: var(--pd-panel);
  box-shadow: var(--pd-shadow);
  backdrop-filter: blur(16px);
}
.login-card h2 {
  margin: 0;
  font-size: 24px;
  letter-spacing: -0.025em;
}
.login-card p {
  margin: 7px 0 0;
  font-size: 13px;
}
.login-foot {
  padding-top: 17px;
  border-top: 1px solid var(--pd-border);
}
.login-foot code {
  color: var(--pd-accent);
  font-family: "SFMono-Regular", Consolas, monospace;
}
@media (max-width: 880px) {
  .login-page {
    grid-template-columns: 1fr;
  }
  .login-hero {
    min-height: auto;
    padding: 26px 22px 32px;
  }
  .hero-copy {
    margin: 46px 0 38px;
  }
  .safety-grid {
    grid-template-columns: 1fr;
  }
  .login-panel {
    min-height: auto;
    padding: 24px 16px 44px;
  }
  .login-card {
    padding: 22px;
  }
}
</style>
