<script setup lang="ts">
/**
 * File viewer pane for the `file` surface (opened from the command palette).
 * Reads the file through the Host's `read_project_file` action via the shared
 * FileStore, which uses the active session's run id.
 */
import { computed, inject, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { FileText, Loader2 } from 'lucide-vue-next'
import { FILE_STORE_KEY, type FileReadResult } from '../../fileStore'
import type { PaneEmits, PaneProps } from '../panes'

const props = defineProps<PaneProps>()
defineEmits<PaneEmits>()

const { t } = useI18n()
const fileStore = inject(FILE_STORE_KEY, null)

const params = computed(() => {
  const s = props.surface
  return s.kind === 'surface' && s.surface === 'file' ? s.params : null
})

const path = computed(() => params.value?.path ?? null)
const targetLine = computed(() => {
  const l = params.value?.line
  return l ? (parseInt(l, 10) || null) : null
})

const result = ref<FileReadResult | null>(null)
const loading = ref(false)
let seq = 0

watch(
  path,
  async (p) => {
    const mine = ++seq
    result.value = null
    if (!p || !fileStore) return
    loading.value = true
    const r = await fileStore.read(p)
    if (mine !== seq) return
    loading.value = false
    result.value = r
  },
  { immediate: true },
)

const fileContent = computed(() => {
  const r = result.value
  if (!r || !('kind' in r) || r.error) return null
  return r
})
const errorMsg = computed<string | null>(() => {
  const r = result.value
  if (!r) return null
  if (!('kind' in r)) return r.error
  return r.error ?? null
})
const lines = computed(() => fileContent.value?.content?.split('\n') ?? [])
</script>

<template>
  <section class="flex h-full min-h-0 flex-col text-foreground" data-pane-key="file">
    <header class="flex h-[52px] shrink-0 items-center gap-2 border-b border-border/50 px-6">
      <FileText class="h-4 w-4 shrink-0 text-primary" :stroke-width="1.75" />
      <h2 class="truncate text-[15px] font-semibold">{{ path ?? '—' }}</h2>
    </header>
    <div class="min-h-0 flex-1 overflow-auto p-4 text-sm">
      <div v-if="loading" class="flex items-center gap-2 text-muted-foreground">
        <Loader2 class="h-3.5 w-3.5 animate-spin text-primary" :stroke-width="2" />
        {{ t('remoteRun.viewer.loading', { path: path ?? '' }) }}
      </div>
      <p v-else-if="errorMsg" class="text-destructive">
        {{
          errorMsg === 'no_run'
            ? t('remoteDesktop.file.noRun')
            : t('remoteRun.viewer.failed', { path: path ?? '', reason: errorMsg })
        }}
      </p>
      <template v-else-if="fileContent">
        <img
          v-if="fileContent.file_kind === 'image' && fileContent.data_base64"
          :src="`data:${fileContent.mime ?? 'image/png'};base64,${fileContent.data_base64}`"
          :alt="fileContent.path"
          class="max-w-full rounded-md border border-border"
        />
        <p v-else-if="fileContent.file_kind === 'binary'" class="text-muted-foreground">
          {{ t('remoteRun.viewer.binary') }}
        </p>
        <template v-else>
          <pre class="font-mono text-xs leading-relaxed"><span
            v-for="(l, i) in lines"
            :key="i"
            :data-line="i + 1"
            class="block"
            :class="targetLine === i + 1 ? 'bg-primary/15' : ''"
          ><span class="mr-3 inline-block w-10 select-none text-right text-subtle-foreground">{{ i + 1 }}</span>{{ l }}</span></pre>
          <p v-if="fileContent.truncated" class="mt-2 text-xs text-muted-foreground">
            {{ t('remoteRun.viewer.truncated') }}
          </p>
        </template>
      </template>
    </div>
  </section>
</template>
