import { createApp } from 'vue'
import { createPinia } from 'pinia'
import router from './router'
import { i18n } from './i18n'
import './assets/main.css'
import App from './App.vue'
import { installHomeEndKeys } from './lib/homeEndKeys'
import { installGlobalErrorLogging } from './lib/globalErrors'

installHomeEndKeys()

const app = createApp(App)
installGlobalErrorLogging(app, 'app', router)
app.use(createPinia())
app.use(router)
app.use(i18n)
app.mount('#app')
