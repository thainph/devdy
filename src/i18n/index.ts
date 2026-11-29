import { registerMessages, setLocale as applyLocale, type Locale } from './core'

/**
 * App-wide i18n. Messages are split one JSON file per namespace (usually one
 * per view/domain) under `locales/<lang>/<namespace>.json`, then auto-merged
 * here via Vite glob. This keeps each screen's strings isolated so multiple
 * files can be edited without JSON merge conflicts.
 *
 * Namespace = the file's base name. So `locales/en/settings.json` becomes the
 * `settings.*` message tree, referenced as `t('settings.title')`.
 *
 * Importing this module registers EVERY namespace of English (the start and
 * fallback locale); any other language is fetched the first time it is
 * selected (`setLocale`). The phone Controller uses `./controller` instead
 * (see `./core`).
 */
export { i18n, SUPPORTED_LOCALES, type Locale } from './core'

type LocaleModule = { default: Record<string, unknown> }

registerMessages({
  en: import.meta.glob<LocaleModule>('./locales/en/*.json', { eager: true }),
})

const lazyLocales: Partial<Record<Locale, Record<string, () => Promise<LocaleModule>>>> = {
  vi: import.meta.glob<LocaleModule>('./locales/vi/*.json'),
}
const loading = new Map<Locale, Promise<void>>()

function ensureLocale(locale: Locale): Promise<void> {
  const files = lazyLocales[locale]
  if (!files) return Promise.resolve()
  let p = loading.get(locale)
  if (!p) {
    p = Promise.all(
      Object.entries(files).map(async ([path, load]) => [path, await load()] as const),
    ).then((entries) => registerMessages({ [locale]: Object.fromEntries(entries) }))
    // A failed fetch may succeed next time: don't cache it.
    p.catch(() => loading.delete(locale))
    loading.set(locale, p)
  }
  return p
}

let requested: Locale = 'en'

/**
 * Switch the active language app-wide. Safe to call with any string. The
 * language switches only once its messages are in, so nothing renders as raw
 * keys meanwhile (English, the fallback, shows until then); the latest call wins.
 */
export async function setLocale(locale: string): Promise<void> {
  const next: Locale = locale === 'vi' ? 'vi' : 'en'
  requested = next
  try {
    await ensureLocale(next)
  } catch (e) {
    console.error(`[i18n] loading the '${next}' messages failed`, e)
    return
  }
  if (requested === next) applyLocale(next)
}
