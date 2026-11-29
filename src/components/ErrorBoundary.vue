<script setup lang="ts">
// Keeps one broken screen from blanking the window: an error thrown while the
// screen itself sets up or renders (or its lazy chunk fails to load) shows a
// small fallback with Retry instead, which mounts it afresh. A component deeper
// inside the screen that fails is left to Vue, which drops just that one, and
// errors that leave the screen usable (a click handler, a watcher…) pass
// through to the app's errorHandler (main.ts). See lib/errorBoundary.
//
// `resetKey`: what the slot shows (a route, a tab); the fallback clears when it
// changes, so navigating away from a broken screen shows the next one.
import { getCurrentInstance, onErrorCaptured, ref, watch, type ComponentInternalInstance } from 'vue'
import { useI18n } from 'vue-i18n'
import { AlertTriangle, RotateCw } from 'lucide-vue-next'
import { Button } from '@/components/ui'
import { describeError, isFatalRenderError, isScreenLevel, type ComponentNode } from '@/lib/errorBoundary'

const props = defineProps<{ resetKey?: string }>()

const { t } = useI18n()
const error = ref<string | null>(null)
// Bumped by Retry: a new slot key remounts the content from scratch.
const attempt = ref(0)

const self = getCurrentInstance() as ComponentNode | null

onErrorCaptured((err, instance, info) => {
  if (!isFatalRenderError(info)) return
  const node = (instance?.$ ?? null) as ComponentInternalInstance | null
  if (!self || !node || !isScreenLevel(node as ComponentNode, self)) return
  console.error(`[ErrorBoundary] ${info}`, err)
  error.value = describeError(err)
  return false
})

watch(
  () => props.resetKey,
  () => {
    error.value = null
  },
)

function retry() {
  error.value = null
  attempt.value++
}
</script>

<template>
  <div
    v-if="error"
    role="alert"
    class="flex h-full min-h-0 flex-1 flex-col items-center justify-center gap-3 p-6 text-center"
  >
    <AlertTriangle class="h-6 w-6 text-destructive" :stroke-width="1.75" />
    <p class="text-sm font-medium text-foreground">{{ t('common.errorBoundary.title') }}</p>
    <p class="max-w-md text-xs text-muted-foreground">{{ t('common.errorBoundary.body') }}</p>
    <p class="max-w-md break-words font-mono text-[11px] text-muted-foreground/80">{{ error }}</p>
    <Button variant="outline" size="sm" @click="retry">
      <RotateCw class="h-3.5 w-3.5" :stroke-width="2" />
      {{ t('common.errorBoundary.retry') }}
    </Button>
  </div>
  <slot v-else :key="`attempt-${attempt}`" />
</template>
