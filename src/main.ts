import { createApp } from 'vue'
import { createPinia } from 'pinia'
import router from './router'
import { i18n } from './i18n'
import './assets/main.css'
import App from './App.vue'
import { installHomeEndKeys } from './lib/homeEndKeys'
import { installGlobalErrorLogging } from './lib/globalErrors'
import { describeError } from './lib/errorBoundary'
import { useToast } from './composables/useToast'
import { PLATFORM_KEY } from './lib/platform'
import { createTauriPlatform } from './platform/tauri'

installHomeEndKeys()

const app = createApp(App)
installGlobalErrorLogging(app, 'app', router)
// A screen whose chunk failed to load (or a guard that threw) leaves the
// navigation where it was: say so instead of a click that does nothing.
router.onError((err) => {
  useToast().toast.error(i18n.global.t('common.errorBoundary.loadFailed', { error: describeError(err) }))
})
app.use(createPinia())
app.use(router)
app.use(i18n)
// Shared components reach the opener / file URLs / session windows through this
// (lib/platform.ts); every window boots from this entry.
app.provide(PLATFORM_KEY, createTauriPlatform(router))
app.mount('#app')
