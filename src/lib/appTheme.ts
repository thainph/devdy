// Light / Dark / System appearance of a desktop window (`.dark` on <html>).
//
// One `prefers-color-scheme` listener per window, registered on first use: it
// follows the OS only while the chosen theme is 'system', so an explicit Light
// or Dark is never overridden, and switching themes never stacks listeners.

let mode = 'system'
let listening = false

function systemDark(): boolean {
  return window.matchMedia('(prefers-color-scheme: dark)').matches
}

/** Apply the Light / Dark / System setting ('light' | 'dark' | anything else = system). */
export function applyTheme(theme: string): void {
  mode = theme === 'dark' || theme === 'light' ? theme : 'system'
  document.documentElement.classList.toggle('dark', mode === 'dark' || (mode === 'system' && systemDark()))
  if (!listening) {
    listening = true
    window.matchMedia('(prefers-color-scheme: dark)').addEventListener('change', (e) => {
      if (mode === 'system') document.documentElement.classList.toggle('dark', e.matches)
    })
  }
}
