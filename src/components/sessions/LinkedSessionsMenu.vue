<script setup lang="ts">
// The sessions linked to a Slack thread / note / todo, in its header next to
// its project: a "Sessions" button with the linked count (muted at 0) — the
// mirror of RunView's RunLinkedKindMenu — opening one menu:
//
//   Linked sessions   rows (status dot, name, last activity): click opens the
//                     session in the main window, × on hover unlinks it
//   New session       starts a session from the thread / item (disabled
//                     without a project; the hint says why)
//
// Unlink keeps the menu open, so several can be handled in one go.
import { useI18n } from 'vue-i18n'
import { Link2, Plus, X } from 'lucide-vue-next'
import { Button, DropdownItem, DropdownMenu, DropdownSeparator } from '@/components/ui'
import { relativeAge } from '@/lib/itemText'
import { formatFullDate } from '@/lib/slackThreadUtils'
import { type SessionLink } from '@/lib/sessionLinks'
import { runStatusColorClass, runStatusIcon } from '@/lib/runDisplay'
import { useSessionText } from '@/composables/useSessionText'

defineProps<{
  links: SessionLink[]
  /** "New session from this thread / note / todo". */
  newSessionLabel: string
  /** Its tooltip; with no project, the "pick a project first" hint instead. */
  newSessionHint: string
  /** false disables New session (no project). */
  canNewSession: boolean
}>()

const emit = defineEmits<{
  openRun: [link: SessionLink]
  unlinkRun: [link: SessionLink]
  newSession: []
}>()

const { t } = useI18n()
const { runLabel, runStatusLabel } = useSessionText()

function rowTitle(link: SessionLink): string {
  const lines = [runLabel(link), runStatusLabel(link)]
  if (link.lastActivityAt) lines.push(formatFullDate(link.lastActivityAt))
  lines.push(t('sessionLink.openHint'))
  return lines.join('\n')
}
</script>

<template>
  <DropdownMenu align="right">
    <template #trigger>
      <Button
        variant="outline"
        size="sm"
        class="relative"
        :title="t('sessionLink.buttonTitle', links.length)"
      >
        <Link2 class="h-3.5 w-3.5" :stroke-width="1.75" />
        {{ t('sessionLink.button') }}
        <span
          class="absolute -right-1 -top-1 flex h-3.5 min-w-[14px] items-center justify-center rounded-full px-0.5 text-[9px] font-semibold leading-none"
          :class="links.length ? 'bg-primary text-primary-foreground' : 'bg-muted text-muted-foreground'"
        >
          {{ links.length }}
        </span>
      </Button>
    </template>
    <div class="w-[22rem]">
      <!-- Linked sessions -->
      <div class="px-2.5 pb-0.5 pt-1 text-[10px] font-medium uppercase tracking-wider text-muted-foreground/70">
        {{ t('sessionLink.label') }}
      </div>
      <p v-if="links.length === 0" class="px-2.5 py-1.5 text-[11px] text-muted-foreground" @click.stop>
        {{ t('sessionLink.empty') }}
      </p>
      <div v-else class="max-h-64 overflow-y-auto">
        <div v-for="link in links" :key="link.runId" class="group relative">
          <DropdownItem class="pr-7" :title="rowTitle(link)" @click="emit('openRun', link)">
            <component
              :is="runStatusIcon(link.status)"
              class="h-3 w-3 shrink-0"
              :class="runStatusColorClass(link.status)"
              :stroke-width="2.25"
              aria-hidden="true"
            />
            <span class="sr-only">{{ runStatusLabel(link) }}</span>
            <span class="min-w-0 flex-1 truncate">{{ runLabel(link) }}</span>
            <span v-if="link.lastActivityAt" class="shrink-0 text-[11px] tabular-nums text-muted-foreground">
              {{ relativeAge(link.lastActivityAt) }}
            </span>
          </DropdownItem>
          <!-- Outside the row button (no nested buttons); stops so the menu stays open. -->
          <button
            type="button"
            class="absolute right-1.5 top-1/2 -translate-y-1/2 cursor-pointer rounded p-0.5 text-muted-foreground opacity-0 transition-opacity hover:bg-background hover:text-foreground focus-visible:opacity-100 group-hover:opacity-100 group-focus-within:opacity-100"
            :title="t('sessionLink.unlink')"
            :aria-label="t('sessionLink.unlink')"
            @click.stop="emit('unlinkRun', link)"
          >
            <X class="h-3 w-3" :stroke-width="2.25" />
          </button>
        </div>
      </div>

      <DropdownSeparator />

      <DropdownItem :disabled="!canNewSession" :title="newSessionHint" @click="emit('newSession')">
        <Plus class="h-3.5 w-3.5" :stroke-width="1.75" />
        {{ newSessionLabel }}
      </DropdownItem>
    </div>
  </DropdownMenu>
</template>
