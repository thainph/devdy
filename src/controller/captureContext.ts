/**
 * Phone-layout capture context: Slack threads, notes and todos the session
 * composer can insert as references. Provided once by App.vue (after runId is
 * set) so the phone composer can inject it without prop-threading.
 */
import { type ComputedRef, type InjectionKey } from 'vue'
import type { LinkKind } from '@/lib/linkReference'

export interface PhoneCaptureItem {
  id: string
  title: string
  preview?: string
}

export interface PhoneCaptureContext {
  /** True when the host has at least one of `data` or `slack_threads`. */
  available: ComputedRef<boolean>
  threads: ComputedRef<PhoneCaptureItem[]>
  notes: ComputedRef<PhoneCaptureItem[]>
  todos: ComputedRef<PhoneCaptureItem[]>
  /** Re-fetches all three lists (called when the capture sheet opens). */
  refresh: () => void
  /** Links the picked item to the open run (best-effort, ignored if no run). */
  link: (kind: LinkKind, id: string) => Promise<string | null>
}

export const CAPTURE_KEY: InjectionKey<PhoneCaptureContext> = Symbol('controller-phone-capture')
