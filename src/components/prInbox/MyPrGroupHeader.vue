<script setup lang="ts">
// Header of one group in a "My PRs" tab, as the review tab heads its groups:
// an icon for what the list is grouped by (project, repository, GitHub
// account; "not in devdy" for repos no project tracks), the name, the count
// and, in the "to fix" tab, a small summary (new responses, failed CI).
// Props-only — shared by MyPrSessionList (desktop) and MyPrList (web).
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import type { MyPrGroupBy, MyPrSection } from '@/lib/myPrs'
import InboxGroupHeader from '@/components/inbox/InboxGroupHeader.vue'
import { BookMarked, CircleDashed, Folder, KeyRound } from 'lucide-vue-next'

const props = defineProps<{
  section: MyPrSection
  groupBy: MyPrGroupBy
  collapsed: boolean
  /** Shown after the count; null leaves it out. */
  summary: { newCount: number; ciFailed: number } | null
}>()

const emit = defineEmits<{ toggle: [] }>()

const { t } = useI18n()

const ICONS = { project: Folder, repo: BookMarked, account: KeyRound, none: Folder } as const
const icon = computed(() => (props.section.kind === 'unmapped' ? CircleDashed : ICONS[props.groupBy]))
const label = computed(() => (props.section.kind === 'unmapped' ? t('prInbox.notInDevdyGroup') : props.section.label))
</script>

<template>
  <InboxGroupHeader
    :label="label"
    :count="section.items.length"
    :collapsed="collapsed"
    :mono="groupBy === 'repo'"
    @toggle="emit('toggle')"
  >
    <template #icon>
      <component :is="icon" class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
    </template>
    <template v-if="summary" #extra>
      <span v-if="summary.newCount > 0" class="shrink-0 text-2xs text-primary">
        {{ t('prInbox.mine.summary.newResponses', { count: summary.newCount }, summary.newCount) }}
      </span>
      <span v-if="summary.ciFailed > 0" class="shrink-0 text-2xs text-destructive">
        {{ t('prInbox.mine.summary.ciFailed', { count: summary.ciFailed }) }}
      </span>
    </template>
  </InboxGroupHeader>
</template>
