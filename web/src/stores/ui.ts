import { ref } from 'vue'
import { defineStore } from 'pinia'

const THEME_KEY = 'powerd_theme'

export const useUiStore = defineStore('ui', () => {
  const saved = localStorage.getItem(THEME_KEY)
  const dark = ref(
    saved === 'dark' ||
      (saved !== 'light' && window.matchMedia('(prefers-color-scheme: dark)').matches),
  )

  function applyTheme() {
    document.documentElement.classList.toggle('dark', dark.value)
  }

  function setDark(value: boolean) {
    dark.value = value
    localStorage.setItem(THEME_KEY, value ? 'dark' : 'light')
    applyTheme()
  }

  function toggle() {
    setDark(!dark.value)
  }

  return { dark, applyTheme, setDark, toggle }
})
