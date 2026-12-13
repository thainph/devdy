<script setup lang="ts">
// Banner shown above the run composer when the session's engine is not ready.
// Three variants: updating (info), missing (warn), error (err).
// The input stays editable; only the Send button is locked.
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { Download } from 'lucide-vue-next'
import { Banner, Button } from '@/components/ui'
import type { EngineState, EngineId, InstallProgress } from '@/stores/engines'
import { engineDisplayName } from '@/lib/engines'

const props = defineProps<{
  engine: EngineId
  state: EngineState
  version?: string
  /** Install progress, if currently installing. */
  progress?: InstallProgress | null
  /** Remaining seconds for updating state (best-effort estimate). */
  secsLeft?: number | null
  errorCode?: string | null
}>()

defineEmits<{
  install: [engine: EngineId]
  retry: [engine: EngineId]
  openEngines: []
}>()

const { t } = useI18n()

const displayName = computed(() => engineDisplayName(props.engine))

const variant = computed((): 'updating' | 'missing' | 'error' | 'unsupported' | null => {
  if (props.errorCode === 'engine_unsupported_platform') return 'unsupported'
  if (props.state === 'installing' || props.state === 'outdated') return 'updating'
  if (props.state === 'missing') return 'missing'
  if (props.state === 'broken' || props.state === 'error') return 'error'
  return null
})

const tone = computed(() => {
  switch (variant.value) {
    case 'updating': return 'info' as const
    case 'missing': return 'warning' as const
    case 'error': return 'destructive' as const
    case 'unsupported': return 'warning' as const
    default: return 'info' as const
  }
})

const progressPercent = computed(() => {
  const p = props.progress
  if (!p || p.totalBytes === null || p.totalBytes === 0) return null
  return Math.min(100, Math.round((p.downloadedBytes / p.totalBytes) * 100))
})
</script>

<template>
  <Banner v-if="variant" :tone="tone" class="mx-4 mb-2">
    <!-- updating -->
    <template v-if="variant === 'updating'">
      <p class="font-semibold">
        {{ t('engines.banner.updating.title', { engine: displayName, version: version ?? '' }) }}
      </p>
      <p class="mt-0.5 text-xs text-muted-foreground">
        {{ secsLeft != null ? t('engines.banner.updating.descWithSecs', { secs: secsLeft }) : t('engines.banner.updating.desc') }}
      </p>
      <div
        v-if="progressPercent !== null"
        class="mt-1.5 h-1 rounded-full bg-info/20 overflow-hidden"
        role="progressbar"
        :aria-valuenow="progressPercent"
        aria-valuemin="0"
        aria-valuemax="100"
      >
        <div class="h-full bg-info rounded-full transition-all" :style="{ width: `${progressPercent}%` }" />
      </div>
    </template>

    <!-- missing -->
    <template v-else-if="variant === 'missing'">
      <p class="font-semibold">{{ t('engines.banner.missing.title', { engine: displayName }) }}</p>
      <p class="mt-0.5 text-xs text-muted-foreground">
        {{ t('engines.banner.missing.desc', { engine: displayName }) }}
      </p>
    </template>

    <!-- error -->
    <template v-else-if="variant === 'error'">
      <p class="font-semibold">{{ t('engines.banner.error.title', { engine: displayName }) }}</p>
      <p class="mt-0.5 text-xs text-muted-foreground">{{ t('engines.banner.error.desc') }}</p>
    </template>

    <!-- unsupported platform -->
    <template v-else-if="variant === 'unsupported'">
      <p class="font-semibold">{{ t('engines.banner.unsupported.title') }}</p>
      <p class="mt-0.5 text-xs text-muted-foreground">{{ t('engines.banner.unsupported.desc') }}</p>
    </template>

    <template #actions>
      <template v-if="variant === 'missing'">
        <Button size="xs" @click="$emit('install', engine)">
          <Download class="h-3 w-3" :stroke-width="2" />
          {{ t('engines.banner.missing.installBtn', { engine: displayName }) }}
        </Button>
      </template>
      <template v-else-if="variant === 'error'">
        <Button size="xs" @click="$emit('retry', engine)">{{ t('engines.banner.error.retryBtn') }}</Button>
        <Button size="xs" variant="ghost" @click="$emit('openEngines')">{{ t('engines.banner.error.openEnginesBtn') }}</Button>
      </template>
    </template>
  </Banner>
</template>
