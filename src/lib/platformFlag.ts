/**
 * Browser-environment flags used by shared components (list-detail panes,
 * sidebars, headers) that run in both the Tauri desktop and the browser-based
 * Remote Control layout.
 *
 * Keep this file free of any `@tauri-apps/*` and store imports so that the
 * controller bundle guard stays happy.
 */

/** True when the browser's user-agent string reports macOS or iOS. */
export const IS_MAC = /mac/i.test(navigator.userAgent)
