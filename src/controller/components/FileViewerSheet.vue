<script setup lang="ts">
/**
 * Read-only file sheet for the Remote Control session (host feature
 * `file_read`): the file the user tapped in the stream, fetched with
 * `read_project_file`. Code gets line numbers and shiki highlighting (the
 * desktop viewer's highlighter), a wrap toggle and a jump to `:line`; Markdown
 * renders with a raw toggle; small images show inline. The Host confines and
 * caps the read — this only renders what came back.
 */
import { computed, nextTick, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { AlertTriangle, ChevronLeft, Code, Eye, FileX, Loader2, WrapText } from 'lucide-vue-next'
import { langFromPath } from '@/lib/fileKind'
import { isMarkdownPath } from '@/lib/sessionChanges'
import type { FileReadResult } from '../fileStore'
import HeaderButton from './HeaderButton.vue'

const props = defineProps<{
  path: string
  line: number | null
  read: (path: string) => Promise<FileReadResult>
  renderText: (md: string) => string
}>()
const emit = defineEmits<{ close: [] }>()

const { t } = useI18n()

/** Bigger files keep plain text: tokenizing them on a phone stalls the UI. */
const MAX_HIGHLIGHT_CHARS = 100_000

const result = ref<FileReadResult | null>(null)
const wrap = ref(false)
const raw = ref(false)
type HlToken = { content: string; color?: string }
const highlighted = ref<HlToken[][] | null>(null)
const bodyEl = ref<HTMLElement | null>(null)

const file = computed(() => (result.value && 'kind' in result.value ? result.value : null))
const error = computed(() => (result.value && !('kind' in result.value) ? result.value.error : file.value?.error ?? null))
const shownPath = computed(() => file.value?.rel_path || props.path)
const name = computed(() => shownPath.value.split('/').pop() || shownPath.value)
const dir = computed(() => shownPath.value.slice(0, Math.max(0, shownPath.value.length - name.value.length - 1)))
const text = computed(() => (file.value?.file_kind === 'text' ? file.value.content ?? '' : null))
const lines = computed(() => (text.value == null ? [] : text.value.replace(/\n$/, '').split('\n')))
const markdown = computed(() => text.value != null && isMarkdownPath(shownPath.value))
const showRendered = computed(() => markdown.value && !raw.value && !props.line)
const imageSrc = computed(() =>
  file.value?.file_kind === 'image' && file.value.data_base64 && file.value.mime
    ? `data:${file.value.mime};base64,${file.value.data_base64}`
    : null,
)

const errorText = computed(() => {
  switch (error.value) {
    case null:
      return ''
    case 'blocked':
      return t('controllerFiles.error.blocked')
    case 'outside':
      return t('controllerFiles.error.outside')
    case 'not_found':
      return t('controllerFiles.error.notFound')
    case 'too_large':
      return t('controllerFiles.error.tooLarge')
    case 'offline':
    case 'host_ack_timeout':
    case 'timeout':
      return t('controllerFiles.error.offline')
    default:
      return t('controllerFiles.error.failed')
  }
})

function formatSize(n: number): string {
  if (n < 1024) return `${n} B`
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`
  return `${(n / 1024 / 1024).toFixed(1)} MB`
}

let loadSeq = 0
async function load(): Promise<void> {
  const seq = ++loadSeq
  result.value = null
  highlighted.value = null
  const r = await props.read(props.path)
  if (seq !== loadSeq) return
  result.value = r
  await nextTick()
  scrollToLine()
  void highlight(seq)
}

async function highlight(seq: number): Promise<void> {
  const code = text.value
  const lang = langFromPath(shownPath.value)
  if (!code || !lang || code.length > MAX_HIGHLIGHT_CHARS) return
  await new Promise<void>(r => setTimeout(r, 0))
  if (seq !== loadSeq) return
  try {
    const dark = document.documentElement.classList.contains('dark')
    const theme = dark ? 'github-dark' : 'github-light'
    const [{ createHighlighterCore }, { createJavaScriptRegexEngine }, { bundledLanguages }, { bundledThemes }] = await Promise.all([
      import('shiki/core'),
      import('shiki/engine/javascript'),
      import('shiki/langs'),
      import('shiki/themes'),
    ])
    if (seq !== loadSeq) return
    const langLoader = bundledLanguages[lang as keyof typeof bundledLanguages]
    if (!langLoader) return
    const hl = await createHighlighterCore({
      themes: [bundledThemes[theme as keyof typeof bundledThemes]],
      langs: [langLoader],
      engine: createJavaScriptRegexEngine(),
    })
    const { tokens } = hl.codeToTokens(code.replace(/\n$/, ''), { lang, theme })
    hl.dispose()
    if (seq === loadSeq) highlighted.value = tokens.map((l) => l.map((tk) => ({ content: tk.content, color: tk.color })))
  } catch {
    // Unknown grammar or load failure: plain text stays.
  }
}

function scrollToLine(): void {
  if (!props.line) return
  bodyEl.value?.querySelector(`[data-line="${props.line}"]`)?.scrollIntoView({ block: 'center' })
}

/** Links inside a rendered Markdown file: external ones open in a new tab,
 * nothing navigates the controller itself. */
function onProseClick(e: MouseEvent): void {
  const a = (e.target as HTMLElement).closest('a')
  if (!a) return
  e.preventDefault()
  const href = a.getAttribute('href') ?? ''
  if (/^https?:/i.test(href)) window.open(href, '_blank', 'noopener,noreferrer')
}

watch(() => props.path, load)
watch(() => props.line, () => void nextTick(scrollToLine))
onMounted(load)
</script>

<template>
  <div class="fixed inset-0 z-40 flex flex-col bg-background text-foreground ctl-sheet">
    <header class="ctl-standalone-top shrink-0 flex items-center gap-1.5 border-b border-border px-2 pt-[max(0.5rem,env(safe-area-inset-top))] pb-2">
      <HeaderButton :label="t('controllerFiles.close')" @click="emit('close')">
        <ChevronLeft class="h-4 w-4" :stroke-width="2" />
      </HeaderButton>
      <div class="min-w-0 flex-1">
        <p class="truncate text-sm font-semibold font-mono">{{ name }}</p>
        <p v-if="dir" class="truncate text-2xs text-muted-foreground font-mono" dir="rtl">&lrm;{{ dir }}</p>
      </div>
      <HeaderButton
        v-if="markdown"
        :label="raw ? t('controllerFiles.rendered') : t('controllerFiles.raw')"
        @click="raw = !raw"
      >
        <Eye v-if="raw" class="h-4 w-4" :stroke-width="2" />
        <Code v-else class="h-4 w-4" :stroke-width="2" />
      </HeaderButton>
      <HeaderButton
        v-if="text != null && !showRendered"
        :label="t('controllerFiles.wrap')"
        :active="wrap"
        @click="wrap = !wrap"
      >
        <WrapText class="h-4 w-4" :stroke-width="2" />
      </HeaderButton>
    </header>

    <div
      v-if="file?.truncated"
      class="shrink-0 px-3 py-1.5 text-xs text-center bg-warning/15 text-warning"
    >
      {{ t('controllerFiles.truncated', { size: formatSize(file.size) }) }}
    </div>

    <div ref="bodyEl" class="flex-1 min-h-0 overflow-auto pb-[env(safe-area-inset-bottom)]">
      <div v-if="!result" class="flex h-full items-center justify-center gap-2 text-sm text-muted-foreground">
        <Loader2 class="h-4 w-4 animate-spin" :stroke-width="2" /> {{ t('controllerFiles.loading') }}
      </div>

      <div v-else-if="error" class="flex h-full flex-col items-center justify-center gap-2 px-8 text-center text-sm text-muted-foreground">
        <AlertTriangle class="h-5 w-5 text-warning" :stroke-width="2" />
        {{ errorText }}
      </div>

      <div v-else-if="file?.file_kind === 'binary'" class="flex h-full flex-col items-center justify-center gap-2 px-8 text-center text-sm text-muted-foreground">
        <FileX class="h-5 w-5" :stroke-width="2" />
        {{ t('controllerFiles.binary', { size: formatSize(file.size) }) }}
      </div>

      <div v-else-if="imageSrc" class="flex min-h-full items-center justify-center p-4">
        <img :src="imageSrc" :alt="name" class="max-w-full h-auto rounded-md border border-border bg-muted/30" />
      </div>

      <div
        v-else-if="showRendered"
        class="markdown-output px-4 py-3 text-sm leading-relaxed"
        @click="onProseClick"
        v-html="renderText(text ?? '')"
      />

      <div v-else class="py-2 font-mono text-meta leading-relaxed text-foreground/90" :class="wrap ? '' : 'min-w-max'">
        <div
          v-for="(ln, idx) in lines"
          :key="idx"
          :data-line="idx + 1"
          class="flex"
          :class="{ 'bg-primary/15': idx + 1 === line }"
        >
          <span
            class="sticky left-0 shrink-0 w-11 select-none border-r border-border bg-background pr-2 pl-1 text-right tabular-nums"
            :class="idx + 1 === line ? 'text-primary' : 'text-subtle-foreground'"
          >{{ idx + 1 }}</span>
          <span class="flex-1 px-2" :class="wrap ? 'whitespace-pre-wrap break-all' : 'whitespace-pre'">
            <template v-if="highlighted?.[idx]?.length">
              <span v-for="(tk, ti) in highlighted[idx]" :key="ti" :style="tk.color ? { color: tk.color } : undefined">{{ tk.content }}</span>
            </template>
            <template v-else>{{ ln || ' ' }}</template>
          </span>
        </div>
      </div>
    </div>
  </div>
</template>
