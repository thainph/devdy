<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Copy, MessageSquare, SquareTerminal } from 'lucide-vue-next'
import { Button } from '@/components/ui'
import { useToast } from '@/composables/useToast'
import { clockTime, turnDuration } from '@/lib/chatTime'
import { bashSummary, bashOutputText, type BashCommand } from '@/lib/bashHistory'
import { shellHighlight } from '@/lib/shellHighlight'
import SidePanelHeader from './SidePanelHeader.vue'

const props = defineProps<{
  commands: BashCommand[]
  runId?: string | null
  /** The run's log is on disk: a truncated output can be read in full. */
  persisted?: boolean
  /** Read one tool result in full (desktop: from the run log). Absent: the
   * transcript's (possibly truncated) output is all there is. */
  fetchToolResult?: (runId: string, toolId: string) => Promise<string>
}>()
const emit = defineEmits<{ close: []; showInChat: [toolId: string]; openFile: [path: string, line: number] }>()
const { t } = useI18n()
const { toast } = useToast()
const summary = computed(() => bashSummary(props.commands))
const expandedId = ref<string | null>(null)
const loadingId = ref<string | null>(null)
const fullOutputs = ref<Record<string, string>>({})
let version = 0
watch(() => props.runId, () => { expandedId.value = null; fullOutputs.value = {}; loadingId.value = null; version++ })
const output = (c: BashCommand) => fullOutputs.value[c.id] ?? c.output
const duration = (c: BashCommand) => c.durationMs === null ? '' : turnDuration(c.durationMs) || '0ms'
function meta(c: BashCommand): string {
  if (c.status === 'failed') return c.exitCode === null ? t('sidePanels.bash.failed') : t('sidePanels.bash.exit', { code: c.exitCode })
  if (c.status !== 'success') return t(`sidePanels.bash.${c.status}`)
  return duration(c)
}
function info(c: BashCommand): string {
  return [c.startedAt === null ? '' : clockTime(c.startedAt), duration(c), t('sidePanels.bash.lines', output(c) ? output(c).split('\n').length : 0)].filter(Boolean).join(' · ')
}
async function load(c: BashCommand): Promise<string> {
  const fetchResult = props.fetchToolResult
  if (fullOutputs.value[c.id] !== undefined || !props.persisted || !props.runId || !c.truncated || !fetchResult) return output(c)
  const runId = props.runId
  const parts = await Promise.all(c.resultIds.map((id) => fetchResult(runId, id)))
  const text = parts.map((part, i) => i === 0 ? part : bashOutputText(part)).filter(Boolean).join('\n')
  if (props.runId === runId) fullOutputs.value = { ...fullOutputs.value, [c.id]: text }
  return text
}
async function loadFull(c: BashCommand) {
  const current = version
  loadingId.value = c.id
  try { await load(c) } catch { toast.error(t('sidePanels.bash.loadFailed')) }
  finally { if (current === version) loadingId.value = null }
}
async function copy(c: BashCommand) {
  const current = version
  loadingId.value = c.id
  try {
    const text = await load(c)
    if (current !== version) return
    await navigator.clipboard.writeText(text ? `${c.command}\n\n${text}` : c.command)
    toast.success(t('sidePanels.bash.copied'))
  } catch { toast.error(t('sidePanels.bash.copyFailed')) }
  finally { if (current === version) loadingId.value = null }
}
function lineClass(line: string): string {
  if (/\berror\b|✖|ELIFECYCLE|AssertionError|!==/i.test(line)) return 'term-red'
  if (/^\s*(✔|test result: ok|ℹ pass)/.test(line) || /\.\.\. ok$/.test(line)) return 'term-green'
  if (/^\s*(>|ℹ|➜|Running|Compiling|Finished)/.test(line)) return 'term-dim'
  return ''
}
function lineParts(line: string): { text: string; path?: string; line?: number }[] {
  const parts: { text: string; path?: string; line?: number }[] = []
  const re = /((?:\.?\.?\/|\/)?[\w@.-]+(?:\/[\w@.-]+)+):(\d+)(?::\d+)?/g
  let last = 0
  for (const m of line.matchAll(re)) {
    if (m.index > last) parts.push({ text: line.slice(last, m.index) })
    parts.push({ text: m[0], path: m[1], line: Number(m[2]) })
    last = m.index + m[0].length
  }
  if (last < line.length) parts.push({ text: line.slice(last) })
  return parts
}
</script>

<template>
  <SidePanelHeader :icon="SquareTerminal" :title="t('sidePanels.bash.name')" :count="summary.count" @close="emit('close')">
    <template #meta><span v-if="summary.failed" class="rounded-full bg-destructive/10 px-1.5 text-2xs leading-4 text-destructive">{{ t('sidePanels.bash.failedCount', { n: summary.failed }) }}</span></template>
  </SidePanelHeader>
  <div class="min-h-0 flex-1 overflow-y-auto">
    <p v-if="!commands.length" class="px-3 py-6 text-center text-meta text-muted-foreground">{{ t('sidePanels.bash.empty') }}</p>
    <div v-for="c in commands" :key="c.id" class="border-b border-border/30" :class="expandedId === c.id && 'bg-accent/40'">
      <button type="button" class="grid w-full grid-cols-[8px_minmax(0,1fr)_auto] items-center gap-x-2.5 gap-y-1 px-3.5 py-2.5 text-left hover:bg-accent/40 focus-visible:outline focus-visible:outline-1 focus-visible:outline-ring" :aria-expanded="expandedId === c.id" @click="expandedId = expandedId === c.id ? null : c.id">
        <span class="h-2 w-2 rounded-full" :class="{ 'bg-success': c.status === 'success', 'bg-destructive': c.status === 'failed', 'border-2 border-info border-t-transparent animate-spin motion-reduce:animate-none': c.status === 'running', 'bg-warning animate-pulse motion-reduce:animate-none': c.status === 'background', 'bg-muted-foreground': c.status === 'interrupted' }" />
        <span class="truncate text-xs text-foreground" :class="!c.description && 'font-mono'">{{ c.description || c.command }}</span>
        <span class="text-2xs tabular-nums text-muted-foreground" :class="c.status === 'failed' && 'text-destructive'">{{ meta(c) }}</span>
        <span v-if="c.description" class="col-start-2 col-end-4 truncate font-mono text-meta text-muted-foreground">{{ c.command }}</span>
      </button>
      <div v-if="expandedId === c.id" class="px-3.5 pb-2">
        <pre class="terminal max-h-[min(420px,55vh)] overflow-auto whitespace-pre-wrap rounded-md p-3 font-mono text-label leading-[1.65] [overflow-wrap:anywhere]"><span class="term-green">$</span> <span v-for="(segment, i) in shellHighlight(c.command)" :key="i" :class="'shell-' + segment.type">{{ segment.text }}</span>{{ '\n' }}<template v-if="output(c)"><template v-for="(line, i) in output(c).split('\n')" :key="i"><span :class="lineClass(line)"><template v-for="(part, j) in lineParts(line)" :key="j"><button v-if="part.path" type="button" class="underline hover:no-underline" @click="emit('openFile', part.path, part.line!)">{{ part.text }}</button><template v-else>{{ part.text }}</template></template></span>{{ '\n' }}</template></template><span v-else class="term-dim">{{ c.status === 'running' ? t('sidePanels.bash.runningOutput') : t('sidePanels.bash.noOutput') }}{{ '\n' }}</span><span v-if="c.status === 'success'" class="term-green">✓ {{ t('sidePanels.bash.exit', { code: c.exitCode ?? 0 }) }}{{ duration(c) ? ' · ' + duration(c) : '' }}</span><span v-else-if="c.status === 'failed'" class="term-red">✗ {{ meta(c) }}{{ duration(c) ? ' · ' + duration(c) : '' }}</span></pre>
        <button v-if="c.truncated && persisted && fetchToolResult && fullOutputs[c.id] === undefined" type="button" class="mt-1 text-2xs text-muted-foreground underline hover:text-foreground" :disabled="loadingId === c.id" @click="loadFull(c)">{{ loadingId === c.id ? t('sidePanels.bash.loading') : t('sidePanels.bash.truncated') }}</button>
        <div class="flex items-center gap-1">
          <Button variant="ghost" size="icon-xs" :disabled="loadingId === c.id" :title="t('sidePanels.bash.copy')" :aria-label="t('sidePanels.bash.copy')" @click="copy(c)"><Copy class="h-3 w-3" /></Button>
          <Button variant="ghost" size="icon-xs" :title="t('sidePanels.bash.showInChat')" :aria-label="t('sidePanels.bash.showInChat')" @click="emit('showInChat', c.id)"><MessageSquare class="h-3 w-3" /></Button>
          <span class="ml-auto text-2xs tabular-nums text-muted-foreground">{{ info(c) }}</span>
        </div>
      </div>
    </div>
  </div>
</template>
<style scoped>
.terminal { background: hsl(var(--terminal-bg)); color: hsl(var(--terminal-fg)); }
.term-dim { color: hsl(var(--terminal-dim)); }
.term-green, .shell-string { color: hsl(var(--terminal-green)); }
.term-red { color: hsl(var(--terminal-red)); }
.shell-command { color: hsl(var(--terminal-cyan)); font-weight: 700; }
.shell-flag { color: hsl(var(--terminal-yellow)); }
.shell-operator { color: hsl(var(--terminal-magenta)); }
.shell-variable { color: hsl(var(--terminal-blue)); }
</style>
