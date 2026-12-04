/**
 * The Controller's UI language: this device's choice (Settings → Language),
 * either following the desktop (`session_token.host_locale`) or fixed here.
 * An older Host sends no locale; the Controller then follows the browser's
 * preferred languages. Pure, so it is unit-tested.
 */
export type ControllerLocale = 'en' | 'vi'

/** `host` = follow the desktop's language. */
export type LanguageChoice = 'host' | ControllerLocale

export const LANGUAGE_CHOICES: readonly LanguageChoice[] = ['host', 'en', 'vi']

export function parseLanguageChoice(value: unknown): LanguageChoice {
  return value === 'en' || value === 'vi' ? value : 'host'
}

/** A Host's locale, or null when it is missing / not one the Controller has. */
export function parseLocale(value: unknown): ControllerLocale | null {
  return value === 'en' || value === 'vi' ? value : null
}

/** The first of the browser's preferred languages the Controller speaks (`en` otherwise). */
export function browserLocale(languages: readonly string[] | null | undefined): ControllerLocale {
  for (const tag of languages ?? []) {
    const primary = tag.toLowerCase().split(/[-_]/)[0]
    if (primary === 'vi' || primary === 'en') return primary
  }
  return 'en'
}

export function resolveControllerLocale(
  choice: LanguageChoice,
  hostLocale: ControllerLocale | null,
  languages: readonly string[] | null | undefined,
): ControllerLocale {
  if (choice !== 'host') return choice
  return hostLocale ?? browserLocale(languages)
}
