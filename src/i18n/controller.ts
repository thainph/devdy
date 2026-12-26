import { i18n, registerMessages, setLocale as applyLocale, type Locale } from './core'

/**
 * The phone Controller's messages: only the namespaces its own screens and the
 * shared components it renders (StreamLog, DiffView, the item/time helpers)
 * read, instead of the whole desktop app's strings. A namespace missing here
 * shows up as raw keys in the Controller — add it to both globs.
 *
 * English (the start and fallback locale) is bundled; Vietnamese is fetched
 * the first time it is selected (`setLocale`), like the desktop app's
 * `@/i18n`.
 */
export { i18n } from './core'

type LocaleModule = { default: Record<string, unknown> }
export type LazyLocaleFiles = Record<string, () => Promise<LocaleModule>>

// Vite needs literal glob patterns, so the list is spelled out twice.
registerMessages({
  en: import.meta.glob<LocaleModule>(
    './locales/en/{controller,controllerC3C5,controllerFiles,controllerSession,deviceSync,focus,item,misc,permission,prInbox,projects,recovery,run,settings,streamLog}.json',
    { eager: true },
  ),
})

/** Vietnamese namespaces registered but not fetched yet. */
const pendingVi: LazyLocaleFiles[] = [
  import.meta.glob<LocaleModule>(
    './locales/vi/{controller,controllerC3C5,controllerFiles,controllerSession,deviceSync,focus,item,misc,permission,prInbox,projects,recovery,run,settings,streamLog}.json',
  ),
]
let viChain: Promise<void> = Promise.resolve()
let requested: Locale = 'en'

/**
 * Messages merged into the locale already showing do not re-render what is on
 * screen (vue-i18n tracks the locale, not the message tree), so a batch that
 * lands after the switch (the desktop layout's chunk) would stay in English.
 * Flipping the locale ref re-renders every translated text; both writes land
 * before Vue flushes, so nothing paints in English meanwhile.
 */
function rerenderVietnamese(): void {
  const locale = i18n.global.locale as unknown as { value: Locale }
  if (locale.value !== 'vi') return
  locale.value = 'en'
  locale.value = 'vi'
}

/** Fetch every pending Vietnamese namespace (resolves once they are merged). */
function loadVietnamese(): Promise<void> {
  const batch = pendingVi.splice(0)
  if (!batch.length) return viChain
  const next = viChain.then(async () => {
    try {
      const entries = await Promise.all(
        batch.flatMap((files) => Object.entries(files)).map(async ([path, load]) => [path, await load()] as const),
      )
      registerMessages({ vi: Object.fromEntries(entries) })
      rerenderVietnamese()
    } catch (e) {
      // A failed fetch may succeed next time: put it back.
      pendingVi.push(...batch)
      throw e
    }
  })
  viChain = next.catch(() => {})
  return next
}

/**
 * More lazily loaded Vietnamese namespaces (the desktop layout's chunk). While
 * Vietnamese is showing they are fetched at once; English fills in meanwhile.
 */
export function addLazyVietnamese(files: LazyLocaleFiles): void {
  pendingVi.push(files)
  if (requested === 'vi') {
    loadVietnamese().catch((e) => console.error("[i18n] loading the 'vi' messages failed", e))
  }
}

/**
 * Switch the Controller's language. It switches only once the messages are
 * in, so nothing renders as raw keys meanwhile; the latest call wins.
 */
export async function setLocale(locale: string): Promise<void> {
  const next: Locale = locale === 'vi' ? 'vi' : 'en'
  requested = next
  if (next === 'vi') {
    try {
      await loadVietnamese()
    } catch (e) {
      console.error("[i18n] loading the 'vi' messages failed", e)
      return
    }
  }
  if (requested === next) applyLocale(next)
}
