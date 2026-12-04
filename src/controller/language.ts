// The Controller's UI language. By default it follows the desktop: the Host
// sends its language in `session_token.host_locale` (cached, so the next load
// and the link / OTP screens start in it); an older Host sends none and the
// browser's language is used. This device can pick a language instead
// (Settings → Language); the choice is kept on this device only.

import { readonly, ref } from 'vue'
import { setLocale } from '@/i18n/controller'
import {
  parseLanguageChoice,
  parseLocale,
  resolveControllerLocale,
  type ControllerLocale,
  type LanguageChoice,
} from '@/lib/controllerLocale'

export type { LanguageChoice }

const CHOICE_KEY = 'devdy.controller.language'
const HOST_LOCALE_KEY = 'devdy.controller.hostLocale'

function read(key: string): string | null {
  try {
    return localStorage.getItem(key)
  } catch {
    return null
  }
}

function write(key: string, value: string | null): void {
  try {
    if (value === null) localStorage.removeItem(key)
    else localStorage.setItem(key, value)
  } catch {
    /* storage unavailable */
  }
}

const choice = ref<LanguageChoice>(parseLanguageChoice(read(CHOICE_KEY)))
const host = ref<ControllerLocale | null>(parseLocale(read(HOST_LOCALE_KEY)))

/** This device's choice and the Host's language (null = unknown / older Host). */
export const languageChoice = readonly(choice)
export const hostLocale = readonly(host)

/** Apply the resolved language (call once at startup, then on every change). */
export function applyLanguage(): void {
  void setLocale(resolveControllerLocale(choice.value, host.value, navigator.languages))
}

export function setLanguageChoice(next: LanguageChoice): void {
  choice.value = next
  write(CHOICE_KEY, next === 'host' ? null : next)
  applyLanguage()
}

/** The Host's `session_token.host_locale` (absent from an older Host). */
export function setHostLocale(value: unknown): void {
  const next = parseLocale(value)
  if (host.value === next) return
  host.value = next
  write(HOST_LOCALE_KEY, next)
  applyLanguage()
}
