// A choice remembered on this device (a list filter, a tab): what was stored,
// if it is still one of the choices, else the default. Pure so node:test can
// run it; `useStoredChoice` (controller) does the storage.

export function parseChoice<T extends string>(raw: unknown, choices: readonly T[], fallback: T): T {
  return typeof raw === 'string' && (choices as readonly string[]).includes(raw) ? (raw as T) : fallback
}
