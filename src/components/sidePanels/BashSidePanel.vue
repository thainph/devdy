<script setup lang="ts">
/**
 * Bash commands side panel: the shell commands the displayed session ran and
 * their output (derivation in `lib/bashHistory`). Not realtime — a command
 * shows as running until its result arrives. One search field (command,
 * description, output — matches highlighted in the output) with a filter menu;
 * a row expands inline to its output, with Copy, Show in chat (scrolls the
 * chat to the step) and the full output in a drawer.
 */
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Check, CircleSlash, Loader2, Maximize2, SquareTerminal, X } from 'lucide-vue-next'
import { Button, Drawer } from '@/components/ui'
import ListSearchBox from '@/components/listDetail/ListSearchBox.vue'
import ListMenuLabel from '@/components/listDetail/ListMenuLabel.vue'
import ListMenuCheck from '@/components/listDetail/ListMenuCheck.vue'
import { useToast } from '@/composables/useToast'
import { clockTime, turnDuration } from '@/lib/chatTime'
import {
  bashSummary,
  bashOutputText,
  capOutput,
  filterBashCommands,
  highlightSegments,
  type BashCommand,
} from '@/lib/bashHistory'
import { useRunsStore } from '@/stores/runs'
import SidePanelHeader from './SidePanelHeader.vue'

const props = defineProps<{
  commands: BashCommand[]
  session?: string | null
  runId?: string | null
  persisted?: boolean
}>()
const emit = defineEmits<{ close: []; showInChat: [toolId: string] }>()
const { t } = useI18n()
const { toast } = useToast()
const runsStore = useRunsStore()
const loadingId = ref<string | null>(null)
const drawerOutput = ref<string | null>(null)
const drawerCmd = ref<BashCommand | null>(null)
let loadVersion = 0

const query = ref('')
const onlyFailed = ref(false)
const hideBackground = ref(false)
const fullOutputs = ref<Record<string, string>>({})
const filterActive = computed(() => onlyFailed.value || hideBackground.value)

const summary = computed(() => bashSummary(props.commands))
const shown = computed(() =>
  filterBashCommands(props.commands.map((c) => fullOutputs.value[c.id] !== undefined ? { ...c, output: fullOutputs.value[c.id] } : c), {
    query: query.value,
    onlyFailed: onlyFailed.value,
    hideBackground: hideBackground.value,
  }),
)

// One expanded row at a time; dropped when the session (and so its ids) changes.
const expandedId = ref<string | null>(null)
watch(
  () => props.runId,
  () => {
    expandedId.value = null
    fullOutputs.value = {}
    drawerCmd.value = null
    drawerOutput.value = null
    loadingId.value = null
    loadVersion++
  },
)
// The expanded row's output, both ends of it when it is long.
const expandedOutput = computed(() => {
  const c = props.commands.find((x) => x.id === expandedId.value)
  return c ? capOutput(c.output) : null
})
function toggle(c: BashCommand) {
  expandedId.value = expandedId.value === c.id ? null : c.id
}

function durationText(c: BashCommand): string {
  if (c.durationMs !== null) return turnDuration(c.durationMs) || '0ms'
  if (c.status === 'running') return '…'
  return ''
}
function metaParts(c: BashCommand): { text: string; error?: boolean }[] {
  const parts: { text: string; error?: boolean }[] = []
  if (c.startedAt !== null) parts.push({ text: clockTime(c.startedAt) })
  if (c.description) parts.push({ text: c.description })
  if (c.status === 'failed')
    parts.push({ text: c.exitCode !== null ? t('sidePanels.bash.exit', { code: c.exitCode }) : t('sidePanels.bash.failed'), error: true })
  else if (c.status === 'running') parts.push({ text: t('sidePanels.bash.running') })
  else if (c.status === 'background') parts.push({ text: t('sidePanels.bash.background') })
  else if (c.status === 'interrupted') parts.push({ text: t('sidePanels.bash.interrupted') })
  return parts
}
function lineCount(text: string): number {
  if (!text) return 0
  let n = 1
  for (let i = text.indexOf('\n'); i >= 0; i = text.indexOf('\n', i + 1)) n++
  return n
}

async function fullOutput(c: BashCommand): Promise<string> {
  const runId = props.runId
  if (fullOutputs.value[c.id] !== undefined) return fullOutputs.value[c.id]
  if (!props.persisted || !runId || !c.truncated) return c.output
  try {
    const parts = await Promise.all(c.resultIds.map((id) => runsStore.getRunToolResult(runId, id)))
    return parts.map((part, i) => i === 0 ? part : bashOutputText(part)).filter(Boolean).join('\n')
  } catch {
    return c.output
  }
}
watch([query, () => props.commands, () => props.runId], async ([value]) => {
  if (!value.trim() || !props.persisted) return
  const runId = props.runId
  const candidates = props.commands.filter((c) => c.truncated && fullOutputs.value[c.id] === undefined)
  for (const c of candidates) {
    const output = await fullOutput(c)
    if (props.runId !== runId) return
    fullOutputs.value = { ...fullOutputs.value, [c.id]: output }
  }
})
async function copy(c: BashCommand) {
  const version = loadVersion
  loadingId.value = c.id
  const output = await fullOutput(c)
  if (version !== loadVersion) return
  try {
    await navigator.clipboard.writeText(output ? `${c.command}\n\n${output}` : c.command)
    toast.success(t('sidePanels.bash.copied'))
  } catch {
    toast.error(t('sidePanels.bash.copyFailed'))
  } finally {
    if (version === loadVersion) loadingId.value = null
  }
}
async function openDrawer(c: BashCommand) {
  const version = ++loadVersion
  drawerCmd.value = c
  drawerOutput.value = null
  loadingId.value = c.id
  const output = await fullOutput(c)
  if (version !== loadVersion) return
  drawerOutput.value = props.persisted && c.truncated ? output : null
  loadingId.value = null
}
// The drawer follows the live command (its output can still grow).
const drawerLive = computed(() =>
  drawerCmd.value ? (props.commands.find((c) => c.id === drawerCmd.value!.id) ?? drawerCmd.value) : null,
)
function drawerSub(c: BashCommand): string {
  return metaParts(c)
    .map((p) => p.text)
    .concat(c.durationMs !== null ? [durationText(c)] : [])
    .join(' · ')
}
</script>

<template>
  <SidePanelHeader
    :icon="SquareTerminal"
    :title="t('sidePanels.bash.name')"
    :count="summary.count"
    :session="session"
    @close="emit('close')"
  >
    <template #meta>
      <span
        v-if="summary.failed"
        class="shrink-0 rounded-full bg-destructive/10 px-1.5 text-[10px] leading-4 tabular-nums text-destructive"
      >{{ t('sidePanels.bash.failedCount', { n: summary.failed }) }}</span>
    </template>
  </SidePanelHeader>

  <div class="shrink-0 px-2 py-1.5">
    <ListSearchBox
      v-model="query"
      :placeholder="t('sidePanels.bash.search')"
      :filter-active="filterActive"
      :filter-label="t('sidePanels.bash.filter')"
      :shortcut="false"
      :autofocus="false"
    >
      <template #filters>
        <ListMenuLabel>{{ t('sidePanels.bash.show') }}</ListMenuLabel>
        <ListMenuCheck :checked="onlyFailed" @click="onlyFailed = !onlyFailed">
          {{ t('sidePanels.bash.onlyFailed') }}
        </ListMenuCheck>
        <ListMenuCheck :checked="hideBackground" @click="hideBackground = !hideBackground">
          {{ t('sidePanels.bash.hideBackground') }}
        </ListMenuCheck>
      </template>
    </ListSearchBox>
  </div>

  <div class="min-h-0 flex-1 overflow-y-auto border-t border-border/40">
    <p v-if="!shown.length" class="px-3 py-6 text-center text-[11px] text-muted-foreground">
      {{ commands.length ? t('sidePanels.bash.noMatch') : t('sidePanels.bash.empty') }}
    </p>
    <div
      v-for="c in shown"
      :key="c.id"
      class="relative border-b border-border/30"
    >
      <span v-if="expandedId === c.id" class="absolute inset-y-0 left-0 w-0.5 bg-primary" aria-hidden="true" />
      <button
        type="button"
        class="block w-full cursor-pointer py-1.5 pl-3 pr-2.5 text-left transition-colors focus:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring"
        :class="expandedId === c.id ? 'bg-accent/50' : 'hover:bg-accent/40'"
        :aria-expanded="expandedId === c.id"
        @click="toggle(c)"
      >
        <div class="flex items-center gap-1.5">
          <span class="grid h-3.5 w-3.5 shrink-0 place-items-center">
            <Check v-if="c.status === 'success'" class="h-3 w-3 text-success" :stroke-width="2" />
            <X v-else-if="c.status === 'failed'" class="h-3 w-3 text-destructive" :stroke-width="2" />
            <Loader2 v-else-if="c.status === 'running'" class="h-3 w-3 animate-spin text-info motion-reduce:animate-none" :stroke-width="2" />
            <span v-else-if="c.status === 'background'" class="h-[7px] w-[7px] rounded-full bg-warning animate-pulse motion-reduce:animate-none" />
            <CircleSlash v-else class="h-3 w-3 text-muted-foreground" :stroke-width="2" />
          </span>
          <span
            class="min-w-0 flex-1 font-mono text-[11px] text-foreground/90"
            :class="expandedId === c.id ? 'whitespace-pre-wrap [overflow-wrap:anywhere]' : 'truncate'"
            :title="expandedId === c.id ? undefined : c.command"
          >{{ c.command }}</span>
          <span class="shrink-0 font-mono text-[10px] tabular-nums text-muted-foreground">{{ durationText(c) }}</span>
        </div>
        <div class="truncate pl-5 text-[10px] text-muted-foreground">
          <template v-for="(p, pi) in metaParts(c)" :key="pi">
            <span v-if="pi > 0"> · </span><span :class="p.error && 'text-destructive'">{{ p.text }}</span>
          </template>
        </div>
      </button>

      <div v-if="expandedId === c.id" class="flex flex-col gap-1.5 pb-2 pl-3 pr-2.5">
        <pre
          v-if="c.output"
          class="max-h-[220px] overflow-auto whitespace-pre-wrap rounded-md border border-border/70 bg-muted/40 px-2 py-1.5 font-mono text-[10.5px] leading-relaxed text-foreground/80 [overflow-wrap:anywhere]"
          :class="c.status === 'failed' && 'text-destructive'"
        ><template v-for="(part, si) in highlightSegments(expandedOutput?.head ?? '', query)" :key="'h' + si"><mark v-if="part.match" class="rounded-sm bg-warning/30 text-inherit">{{ part.text }}</mark><template v-else>{{ part.text }}</template></template><template v-if="expandedOutput?.omitted"><span class="text-muted-foreground">{{ '\n' + t('sidePanels.bash.omitted', { n: expandedOutput.omitted }) + '\n' }}</span><template v-for="(part, si) in highlightSegments(expandedOutput.tail, query)" :key="'t' + si"><mark v-if="part.match" class="rounded-sm bg-warning/30 text-inherit">{{ part.text }}</mark><template v-else>{{ part.text }}</template></template></template></pre>
        <p v-else class="rounded-md border border-border/70 bg-muted/40 px-2 py-1.5 text-[10.5px] text-muted-foreground">
          {{ c.status === 'running' ? t('sidePanels.bash.runningOutput') : t('sidePanels.bash.noOutput') }}
        </p>
        <p v-if="c.truncated" class="text-[10px] text-muted-foreground">{{ t('sidePanels.bash.truncated') }}</p>
        <div class="flex items-center gap-1">
          <Button variant="outline" size="xs" :disabled="loadingId === c.id" @click="copy(c)">{{ loadingId === c.id ? t('sidePanels.bash.loading') : t('sidePanels.bash.copy') }}</Button>
          <Button variant="outline" size="xs" @click="emit('showInChat', c.id)">{{ t('sidePanels.bash.showInChat') }}</Button>
          <Button
            variant="ghost"
            size="icon-sm"
            :title="t('sidePanels.bash.fullOutput')"
            :aria-label="t('sidePanels.bash.fullOutput')"
            @click="openDrawer(c)"
          >
            <Maximize2 class="h-3 w-3" :stroke-width="2" />
          </Button>
          <span v-if="c.output" class="ml-auto text-[10px] text-muted-foreground">
            {{ t('sidePanels.bash.lines', lineCount(c.output)) }}
          </span>
        </div>
      </div>
    </div>
  </div>

  <div class="shrink-0 border-t border-border/40 px-3 py-1 text-[10px] tabular-nums text-muted-foreground">
    {{ t('sidePanels.bash.footer', { count: summary.count, failed: summary.failed, total: turnDuration(summary.totalMs) || '0s' }) }}
  </div>

  <Drawer :open="!!drawerLive" size="xl" @close="drawerCmd = null; loadVersion++; loadingId = null">
    <template #header>
      <div v-if="drawerLive" class="min-w-0 flex-1">
        <code class="block font-mono text-xs [overflow-wrap:anywhere]">{{ drawerLive.command }}</code>
        <div class="mt-0.5 text-[11px] text-muted-foreground">{{ drawerSub(drawerLive) }}</div>
      </div>
    </template>
    <p v-if="drawerLive && loadingId === drawerLive.id" class="m-4 text-xs text-muted-foreground">{{ t('sidePanels.bash.loading') }}</p>
    <pre
      v-else-if="drawerLive"
      class="m-4 overflow-auto rounded-md border border-border/70 bg-muted/40 px-3 py-2 font-mono text-[11px] leading-relaxed text-foreground/80"
    ><template v-for="(part, si) in highlightSegments(drawerOutput ?? drawerLive.output, query)" :key="si"><mark v-if="part.match" class="rounded-sm bg-warning/30 text-inherit">{{ part.text }}</mark><template v-else>{{ part.text }}</template></template></pre>
  </Drawer>
</template>
