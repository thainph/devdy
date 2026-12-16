<script setup lang="ts">
/**
 * Slack tab of the phone Controller (P23): the tracked threads of every
 * project, one collapsible group per project (new-message count in its pill,
 * the threads of no project last, collapsed groups kept on this device), every
 * thread shown, the newest update first in each group, narrowed by a search on
 * the title and the channel. A row shows who is talking (up to three
 * avatars), channel · workspace, the title (bold while it has new messages),
 * the last message with its author and the red new-count badge. A tap opens
 * the thread full screen (App).
 */
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { relativeAge } from '@/lib/itemText'
import { parseHostTime } from '@/lib/remoteInbox'
import { slackLastLine } from '@/lib/remoteSlackThread'
import { groupByProject } from '@/lib/remoteProjectGroups'
import ControllerErrorBanner from './ControllerErrorBanner.vue'
import ProjectGroupSection from './ProjectGroupSection.vue'
import { useCollapsedGroups } from '../composables/useCollapsedGroups'
import ListState from './ListState.vue'
import SearchField from './SearchField.vue'
import SlackAvatarImg from './SlackAvatarImg.vue'
import type { ProjectInfo, SlackThreadSummaryInfo } from '../protocol'

const props = defineProps<{
  /** null until the first `slack_thread_list` arrives. */
  threads: SlackThreadSummaryInfo[] | null
  projects: ProjectInfo[]
  /** The list request failed. */
  failed?: boolean
  /** The last refused action, already translated. */
  error: string | null
}>()

const emit = defineEmits<{
  open: [id: string]
  retry: []
  'clear-error': []
}>()

const { t } = useI18n()

/** A thread's last activity (its last reply, else its last update), in ms. */
function lastActivity(thread: SlackThreadSummaryInfo): number {
  return parseHostTime(thread.last_reply_at ?? thread.updated_at) ?? 0
}

const query = ref('')
/** Threads whose title or channel holds the search. */
const searched = computed(() => {
  const q = query.value.trim().toLowerCase()
  const all = props.threads ?? []
  if (!q) return all
  return all.filter((th) => th.title.toLowerCase().includes(q) || (th.channel ?? '').toLowerCase().includes(q))
})

const rows = computed(() =>
  [...searched.value].sort((a, b) => lastActivity(b) - lastActivity(a)).map((thread) => ({
    thread,
    last: slackLastLine(thread, t('controller.slack.you')),
    place: [thread.provider === 'discord' ? 'Discord' : null, thread.channel ? `#${thread.channel.replace(/^#/, '')}` : null, thread.workspace].filter(Boolean).join(' · '),
    age: relativeAge(thread.last_reply_at ?? thread.updated_at),
  })),
)

const collapsed = useCollapsedGroups('devdy.controller.slack.collapsed')
const groups = computed(() =>
  groupByProject(rows.value, (row) => row.thread.project_id, props.projects).map((g) => ({
    ...g,
    name: g.kind === 'none' ? t('controller.groups.noProject') : g.label,
    newCount: g.items.reduce((n, row) => n + row.thread.new_count, 0),
  })),
)

</script>

<template>
  <div class="relative flex h-full min-h-0 flex-col text-foreground">
    <ControllerErrorBanner v-if="error" :message="error" @dismiss="emit('clear-error')" />

    <SearchField
      v-model="query"
      :placeholder="t('controller.slack.searchPlaceholder')"
      :clear-label="t('controller.slack.clearSearch')"
    />

    <main class="flex-1 min-h-0 overflow-auto px-3 pt-1 pb-6">
      <ListState
        :failed="threads === null && failed"
        :loading="threads === null"
        :empty="!rows.length"
        :empty-text="query.trim() ? t('controller.slack.noResults') : t('controller.slack.empty')"
        @retry="emit('retry')"
      >
        <ProjectGroupSection
          v-for="g in groups"
          :key="g.key"
          :group-key="g.key"
          :label="g.name"
          :count="g.items.length"
          :pill="g.newCount ? t('controller.groups.newMessages', { n: g.newCount }) : null"
          :special="g.kind !== 'project'"
          :collapsed="collapsed.isCollapsed(g.key)"
          @toggle="collapsed.toggle(g.key)"
        >
          <div class="ui-card overflow-hidden rounded-xl border border-border bg-card">
            <button
              v-for="{ thread, last, place, age } in g.items"
              :key="thread.id"
              type="button"
              class="flex min-h-16 w-full cursor-pointer items-center gap-2.5 border-b border-border/60 px-3 py-2.5 text-left transition-colors last:border-b-0 active:bg-accent/50"
              @click="emit('open', thread.id)"
            >
              <span v-if="thread.participants.length" class="flex shrink-0" aria-hidden="true">
                <SlackAvatarImg
                  v-for="(p, i) in thread.participants.slice(0, 2)"
                  :key="p.user_id ?? p.name"
                  :url="p.avatar_url"
                  :name="p.name"
                  :tone-key="p.user_id ?? p.name"
                  :size="22"
                  class="ring-2 ring-card"
                  :class="i > 0 && '-ml-1.5'"
                />
              </span>
              <span class="min-w-0 flex-1">
                <span class="flex items-baseline gap-2 text-meta text-muted-foreground">
                  <span class="min-w-0 flex-1 truncate">{{ place }}</span>
                  <span class="shrink-0 tabular-nums">{{ age }}</span>
                </span>
                <span class="mt-0.5 block truncate text-sm" :class="thread.new_count > 0 ? 'font-bold' : 'font-medium'">
                  {{ thread.title }}
                </span>
                <span v-if="last.text" class="mt-0.5 block truncate text-[12.5px] text-muted-foreground">
                  <template v-if="last.author">{{ last.author }}: </template>{{ last.text }}
                </span>
              </span>
              <span
                v-if="thread.new_count > 0"
                class="h-5 min-w-5 shrink-0 rounded-full bg-destructive px-1.5 text-center text-2xs leading-5 tabular-nums text-destructive-foreground"
              >
                {{ thread.new_count > 99 ? '99+' : thread.new_count }}
              </span>
            </button>
          </div>
        </ProjectGroupSection>
      </ListState>
    </main>
  </div>
</template>
