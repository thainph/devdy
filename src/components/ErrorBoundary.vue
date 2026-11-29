<script setup lang="ts">
// Keeps one broken screen from blanking the window: an error thrown while its
// content sets up or renders (or its lazy chunk fails to load) shows a small
// fallback with Retry instead, which mounts the content afresh. Errors that
// leave the screen usable (a click handler, a watcher…) pass through to the
// app's errorHandler (main.ts). See lib/errorBoundary.
import { onErrorCaptured, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { AlertTriangle, RotateCw } from 'lucide-vue-next'
import { Button } from '@/components/ui'
import { describeError, isFatalRenderError } from '@/lib/errorBoundary'

const { t } = useI18n()
const error = ref<string | null>(null)
// Bumped by Retry: a new slot key remounts the content from scratch.
const attempt = ref(0)

onErrorCaptured((err, _instance, info) => {
  if (!isFatalRenderError(info)) return
  console.error(`[ErrorBoundary] ${info}`, err)
  error.value = describeError(err)
  return false
})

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
