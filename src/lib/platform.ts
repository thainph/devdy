// Platform services: what a shared (Tauri-free) component may ask of the app
// around it — open a link, show a local file, open a session — without knowing
// whether it runs in the desktop app or the Remote Control web client.
//
// The desktop provides the Tauri implementation (src/platform/tauri.ts) once on
// the app in src/main.ts (every window boots from it); the web client's desktop
// layout provides its own (src/controller/desktop/platform.ts). Shared leaves
// call `usePlatform()` instead of importing `@tauri-apps/plugin-opener`,
// `convertFileSrc` or a `*Window.ts` helper.
//
// Pure: no Tauri / router / store imports.
import { inject, type InjectionKey } from 'vue'

export interface PlatformServices {
  /** Open a URL outside the app (desktop: the system browser; web: a new tab).
   * The desktop's returns the opener's promise (it rejects when the OS refuses)
   * for callers that tell the user; ignoring it is fine. */
  openExternal(url: string): void | Promise<void>
  /** A local file path as a loadable URL (desktop: `convertFileSrc`). Absent
   * on the web, where host-local files cannot be shown: hide the image. */
  resolveFileSrc?(path: string): string | null
  /** Open a local file with the OS default app; rejects when the OS refuses.
   * Absent on the web (no host-local files): hide the action. */
  openPath?(path: string): Promise<void>
  /** Show a session (desktop: its window or project tab; web: its project tab). */
  openSession(runId: string, projectId?: string): void
  /** Pop-out windows, docking and "Open in Finder / editor" exist (false on the web). */
  readonly canPopout: boolean
  /** Running in the Remote Control web client, driving a Host over the relay. */
  readonly isRemote: boolean
}

export const PLATFORM_KEY: InjectionKey<PlatformServices> = Symbol('platform')

/** What a plain browser can do; used when nothing was provided. */
export const BROWSER_PLATFORM: PlatformServices = {
  openExternal(url) {
    window.open(url, '_blank', 'noopener,noreferrer')
  },
  openSession() {
    // Nothing to navigate without an app shell.
  },
  canPopout: false,
  isRemote: false,
}

export function usePlatform(): PlatformServices {
  return inject(PLATFORM_KEY, BROWSER_PLATFORM)
}
