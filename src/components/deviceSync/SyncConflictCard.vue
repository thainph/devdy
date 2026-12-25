<script setup lang="ts">
// One conflict of a device sync: the other machine's copy (A) next to this machine's (B),
// the differing fields first (long text as a line diff), identical ones folded, secrets
// only as "differs / same". The user picks which copy to keep.
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { KeyRound } from 'lucide-vue-next'
import { Badge, SegmentedControl } from '@/components/ui'
import { conflictFields, impactGroups, impactKindWords, isTextField, lineDiff, type SyncConflict, type SyncSide } from '@/lib/deviceSync'

const props = defineProps<{
  conflict: SyncConflict
  choice: SyncSide
  /** Name of the other machine. */
  name: string
}>()
const emit = defineEmits<{ choose: [side: SyncSide] }>()

const { t, te } = useI18n()
const c = computed(() => props.conflict)
const fields = computed(() => conflictFields(c.value))
const impact = computed(() => impactGroups(c.value.impact))

function impactKind(kind: string) {
  const path = `deviceSync.conflicts.impactKinds.${kind}`
  return te(path) ? t(path) : t('deviceSync.conflicts.impactOther', { name: impactKindWords(kind) })
}
const showSame = ref(false)

const title = computed(() => {
  if (c.value.kind === 'secretNotes') return t('deviceSync.conflicts.secretNote', { id: c.value.key.slice(0, 8) })
  return c.value.label || c.value.key
})
const section = computed(() => {
  const path = `deviceSync.sections.${c.value.kind}`
  return te(path) ? t(path) : c.value.kind
})
const options = computed(() => [
  { value: 'a' as SyncSide, label: t('deviceSync.conflicts.useThere', { name: props.name }) },
  { value: 'b' as SyncSide, label: t('deviceSync.conflicts.keepHere') },
])

function value(side: SyncSide, field: string) {
  const s = side === 'a' ? c.value.a : c.value.b
  return s?.fields[field] ?? ''
}

function isText(field: string) {
  return !!c.value.a && !!c.value.b && isTextField(field, value('a', field), value('b', field))
}

function diff(field: string) {
  return lineDiff(value('a', field), value('b', field))
}

function fmtTime(at?: string | null) {
  if (!at) return ''
  const d = new Date(at)
  return Number.isNaN(d.getTime()) ? at : d.toLocaleString([], { dateStyle: 'short', timeStyle: 'short' })
}

/** Column frame: the side that will be kept is outlined. */
function sideClass(side: SyncSide) {
  return props.choice === side ? 'border-primary/60 bg-primary/5' : 'border-border/60'
}
</script>

<template>
  <article class="space-y-2 rounded-lg border border-border/60 p-3">
    <header class="flex flex-wrap items-start gap-2">
      <div class="min-w-0 flex-1">
        <p class="truncate text-xs font-medium" :title="title">{{ title }}</p>
        <p class="text-meta text-muted-foreground">
          {{ section }} · {{ t(`deviceSync.conflicts.reason.${c.reason}`, { name }) }}
        </p>
      </div>
      <SegmentedControl
        :model-value="choice"
        :options="options"
        :stretch="false"
        @update:model-value="emit('choose', $event)"
      />
    </header>

    <!-- Column heads: A | B -->
    <div class="grid grid-cols-2 gap-2 text-meta">
      <div class="rounded-md border px-2 py-1" :class="sideClass('a')">
        <span class="font-medium">{{ t('deviceSync.conflicts.there', { name }) }}</span>
        <Badge v-if="c.suggested === 'a'" size="xs" tone="info" class="ml-1">{{ t('deviceSync.conflicts.suggested') }}</Badge>
        <span v-if="!c.a" class="block text-destructive">{{ t('deviceSync.conflicts.deleted') }}</span>
        <span v-else-if="c.a.updatedAt" class="block text-subtle-foreground">{{ t('deviceSync.conflicts.edited', { time: fmtTime(c.a.updatedAt) }) }}</span>
      </div>
      <div class="rounded-md border px-2 py-1" :class="sideClass('b')">
        <span class="font-medium">{{ t('deviceSync.conflicts.here') }}</span>
        <Badge v-if="c.suggested === 'b'" size="xs" tone="info" class="ml-1">{{ t('deviceSync.conflicts.suggested') }}</Badge>
        <span v-if="!c.b" class="block text-destructive">{{ c.reason === 'deleted_here' || c.reason === 'missing_here' ? t('deviceSync.conflicts.deleted') : t('deviceSync.conflicts.notHere') }}</span>
        <span v-else-if="c.b.updatedAt" class="block text-subtle-foreground">{{ t('deviceSync.conflicts.edited', { time: fmtTime(c.b.updatedAt) }) }}</span>
      </div>
    </div>

    <!-- What else a deletion would change -->
    <div v-if="impact.length" class="rounded-md border border-warning/40 bg-warning/10 px-2 py-1.5 text-meta">
      <p class="font-medium">{{ c.kind === 'googleClient' ? t('deviceSync.conflicts.impactReplace', { name }) : t('deviceSync.conflicts.impact') }}</p>
      <p v-for="g in impact" :key="g.kind">{{ impactKind(g.kind) }}: {{ g.names.join(', ') }}</p>
    </div>

    <!-- Differing fields -->
    <div v-for="f in fields.changed" :key="f" class="space-y-1">
      <p class="font-mono text-2xs text-muted-foreground">{{ f }}</p>
      <template v-if="isText(f)">
        <pre class="max-h-56 overflow-auto rounded-md border border-border/60 bg-muted/30 py-1 text-caption leading-relaxed whitespace-pre-wrap break-words"><span
          v-for="(line, i) in diff(f)"
          :key="i"
          class="block px-2"
          :class="line.op === 'del' ? 'bg-destructive/10 text-destructive' : line.op === 'add' ? 'bg-success/10 text-success' : 'text-muted-foreground'"
        >{{ line.op === 'del' ? '− ' : line.op === 'add' ? '+ ' : '  ' }}{{ line.text || ' ' }}</span></pre>
        <p class="text-2xs text-subtle-foreground">{{ t('deviceSync.conflicts.diffLegend', { name }) }}</p>
      </template>
      <div v-else class="grid grid-cols-2 gap-2 text-xs">
        <div class="min-w-0 rounded-md border px-2 py-1 break-words" :class="c.a ? 'border-warning/40 bg-warning/10' : 'border-border/60 text-subtle-foreground'">
          {{ c.a ? value('a', f) || '—' : '—' }}
        </div>
        <div class="min-w-0 rounded-md border px-2 py-1 break-words" :class="c.b ? 'border-warning/40 bg-warning/10' : 'border-border/60 text-subtle-foreground'">
          {{ c.b ? value('b', f) || '—' : '—' }}
        </div>
      </div>
    </div>

    <!-- Secrets: never the value -->
    <p v-if="c.secret" class="flex items-center gap-1.5 text-meta">
      <KeyRound class="h-3 w-3 shrink-0 text-muted-foreground" :stroke-width="2" />
      <span class="text-muted-foreground">{{ t('deviceSync.conflicts.secret') }}:</span>
      <span :class="c.secretDiffers ? 'text-warning' : 'text-muted-foreground'">
        {{ c.secretDiffers ? t('deviceSync.conflicts.secretDiffers') : t('deviceSync.conflicts.secretSame') }}
      </span>
    </p>
    <p v-if="!fields.changed.length && !c.secret && c.a && c.b" class="text-meta text-muted-foreground">
      {{ t('deviceSync.conflicts.noFields') }}
    </p>

    <!-- Identical fields, folded -->
    <template v-if="fields.same.length && c.a && c.b">
      <button
        type="button"
        class="text-meta text-primary hover:underline cursor-pointer"
        :aria-expanded="showSame"
        @click="showSame = !showSame"
      >
        {{ showSame ? t('deviceSync.conflicts.hideSame') : t('deviceSync.conflicts.sameFields', { n: fields.same.length }) }}
      </button>
      <dl v-if="showSame" class="grid grid-cols-[auto_1fr] gap-x-3 gap-y-0.5 text-meta">
        <template v-for="f in fields.same" :key="f">
          <dt class="font-mono text-2xs text-muted-foreground">{{ f }}</dt>
          <dd class="min-w-0 truncate" :title="value('a', f)">{{ value('a', f) || '—' }}</dd>
        </template>
      </dl>
    </template>
  </article>
</template>
