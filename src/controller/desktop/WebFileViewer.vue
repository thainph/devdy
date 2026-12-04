<script setup lang="ts">
/**
 * A project file of the open session, read through the Host (`read_project_file`,
 * host feature `file_read`) — read-only: the browser never opens an editor or
 * the Host's own apps. Text shows as-is (scrolled to `line`), images inline.
 */
import { computed, nextTick, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Loader2 } from 'lucide-vue-next'
import { Modal } from '@/components/ui'
import type { FileReadResult } from '../fileStore'

const props = defineProps<{
  /** The file on screen (null: closed). */
  target: { path: string; line: number | null } | null
  read: (path: string) => Promise<FileReadResult>
}>()

const emit = defineEmits<{ close: [] }>()

const { t } = useI18n()

const result = ref<FileReadResult | null>(null)
const bodyEl = ref<HTMLElement | null>(null)
let seq = 0

watch(
  () => props.target?.path ?? null,
  async (path) => {
    const mine = ++seq
    result.value = null
    if (!path) return
    const r = await props.read(path)
    if (mine !== seq) return
    result.value = r
    await nextTick()
    const line = props.target?.line
    const el = bodyEl.value?.querySelector<HTMLElement>(`[data-line="${line}"]`)
    el?.scrollIntoView({ block: 'center' })
  },
  { immediate: true },
)

const failure = computed(() => {
  const r = result.value
  if (!r) return null
  if ('kind' in r) return r.error
  return r.error
})
const file = computed(() => (result.value && 'kind' in result.value && !result.value.error ? result.value : null))
const lines = computed(() => (file.value?.content ?? '').split('\n'))
</script>

<template>
  <Modal :open="!!target" size="xl" scroll-body :title="target?.path" @close="emit('close')">
    <div ref="bodyEl" class="min-h-[8rem] p-4 text-xs">
      <div v-if="!result" class="flex items-center gap-2 text-muted-foreground">
        <Loader2 class="h-3.5 w-3.5 animate-spin text-primary" :stroke-width="2" />
        {{ t('remoteRun.viewer.loading', { path: target?.path ?? '' }) }}
      </div>
      <p v-else-if="failure" class="text-destructive">
        {{ t('remoteRun.viewer.failed', { path: target?.path ?? '', reason: failure }) }}
      </p>
      <template v-else-if="file">
        <img
          v-if="file.file_kind === 'image' && file.data_base64"
          :src="`data:${file.mime ?? 'image/png'};base64,${file.data_base64}`"
          :alt="file.path"
          class="max-w-full rounded-md border border-border"
        />
        <p v-else-if="file.file_kind === 'binary'" class="text-muted-foreground">{{ t('remoteRun.viewer.binary') }}</p>
        <template v-else>
          <pre class="overflow-auto font-mono text-xs leading-relaxed"><span
            v-for="(l, i) in lines"
            :key="i"
            :data-line="i + 1"
            class="block"
            :class="target?.line === i + 1 && 'bg-primary/15'"
          ><span class="mr-3 inline-block w-10 select-none text-right text-subtle-foreground">{{ i + 1 }}</span>{{ l }}</span></pre>
          <p v-if="file.truncated" class="mt-2 text-muted-foreground">{{ t('remoteRun.viewer.truncated') }}</p>
        </template>
      </template>
    </div>
  </Modal>
</template>
