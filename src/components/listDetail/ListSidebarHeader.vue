<script setup lang="ts">
// Top row of a list-detail sidebar (Todos / Notes, Slack threads, Skills,
// Rules, MCP, Servers, a run's History):
//
//   Title 12 [badge]                         [+ New | ▾]
//
// - `count`: shown next to the title (tabular, muted); omit to hide.
// - `#badge`: a quick filter beside the count (the red "3 late" of Todos).
// - `newLabel`: shows the primary "+ New" split button (emits `new`);
//   `newTitle` is its tooltip (e.g. with the shortcut). Its ▾ menu has two
//   groups: "Create" — `newItemLabel` (the same action, named in full, with
//   `newKbd`) then `#create` (other ways to add: import, from an issue/PR) —
//   and "List" — `#menu` (reload, groups, window, sort…), ending with "Hide the
//   list (⌘B)" under a screen that provides a list pane (composables/useListPane).
//   `#danger` (e.g. "Clear all") comes last, after a separator.
// - Without `newLabel` the menu is a plain ⋯ of `#menu` + hide.
// - While the list floats as a peek, a ✕ closing it follows (a ⋯ is replaced).
// - `#actions`: extra controls placed before "+ New" (rarely needed).
// - `closable`: the screen floats the list its own way (RunView's History over
//   a narrow body): a ✕ emitting `close` comes last.
import { computed, useSlots } from 'vue'
import { useI18n } from 'vue-i18n'
import { MoreHorizontal, PanelLeftClose, Plus, X } from 'lucide-vue-next'
import { Button, DropdownItem, DropdownMenu, DropdownSeparator, SplitButton } from '@/components/ui'
import { useListPane } from '@/composables/useListPane'
import { IS_MAC } from '@/lib/appMenu'
import ListMenuLabel from './ListMenuLabel.vue'

const props = defineProps<{
  title: string
  count?: number | null
  /** Label of the primary "+ New" button; omit for none. */
  newLabel?: string
  /** Tooltip of "+ New" (defaults to the label). */
  newTitle?: string
  /** "+ New" is busy (e.g. creating). */
  newDisabled?: boolean
  /** The "+ New" action as the first row of the ▾ menu ("New Todo"); defaults to the label. */
  newItemLabel?: string
  /** Shortcut shown beside that row ("⌥⌘N"). */
  newKbd?: string
  /** Show a ✕ (emits `close`) after the menu. */
  closable?: boolean
}>()

const emit = defineEmits<{ new: []; close: [] }>()

const { t } = useI18n()
const slots = useSlots()
const pane = useListPane()
const mod = IS_MAC ? '⌘' : 'Ctrl+'

/** The hide item only while the list is docked (a peek closes with ✕). */
const canHide = computed(() => !!pane && !pane.hidden.value)
const showMenu = computed(() => !!slots.menu || canHide.value)
/** The "List" group of the split menu has rows. */
const hasListGroup = computed(() => !!slots.menu || canHide.value)
const peeking = computed(() => !!pane?.peeking.value)
</script>

<template>
  <div class="flex shrink-0 items-center gap-1.5 pb-1.5 pl-4 pr-2.5 pt-3">
    <h2 class="min-w-0 truncate text-sm font-bold">{{ title }}</h2>
    <span v-if="count != null" class="shrink-0 text-[11px] tabular-nums text-muted-foreground">{{ count }}</span>
    <slot name="badge" />
    <span class="min-w-0 flex-1" />
    <slot name="actions" />
    <SplitButton
      v-if="newLabel"
      :disabled="newDisabled"
      :title="newTitle ?? newLabel"
      :menu-label="t('listPane.moreOptions')"
      @click="emit('new')"
    >
      <Plus class="h-3.5 w-3.5" :stroke-width="2" />
      {{ newLabel }}
      <template #menu>
        <ListMenuLabel>{{ t('listPane.groupCreate') }}</ListMenuLabel>
        <DropdownItem :disabled="newDisabled" @click="emit('new')">
          <Plus class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ newItemLabel ?? props.newLabel }}
          <kbd v-if="newKbd" class="ml-auto pl-4 font-mono text-[10px] text-muted-foreground">{{ newKbd }}</kbd>
        </DropdownItem>
        <slot name="create" />
        <template v-if="hasListGroup">
          <DropdownSeparator />
          <ListMenuLabel>{{ t('listPane.groupList') }}</ListMenuLabel>
          <slot name="menu" />
          <DropdownItem v-if="canHide" @click="pane?.hide()">
            <PanelLeftClose class="h-3.5 w-3.5" :stroke-width="1.75" />
            {{ t('listPane.hide') }}
            <kbd class="ml-auto pl-4 font-mono text-[10px] text-muted-foreground">{{ mod }}B</kbd>
          </DropdownItem>
        </template>
        <template v-if="$slots.danger">
          <DropdownSeparator />
          <slot name="danger" />
        </template>
      </template>
    </SplitButton>
    <DropdownMenu v-else-if="showMenu && !peeking" align="right" class="shrink-0">
      <template #trigger="{ open }">
        <Button
          variant="ghost"
          size="icon"
          :class="open && 'bg-accent text-foreground'"
          :title="t('listPane.more')"
          :aria-label="t('listPane.more')"
        >
          <MoreHorizontal class="h-3.5 w-3.5" :stroke-width="1.75" />
        </Button>
      </template>
      <slot name="menu" />
      <template v-if="canHide">
        <DropdownSeparator v-if="$slots.menu" />
        <DropdownItem @click="pane?.hide()">
          <PanelLeftClose class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('listPane.hide') }}
          <kbd class="ml-auto pl-4 font-mono text-[10px] text-muted-foreground">{{ mod }}B</kbd>
        </DropdownItem>
      </template>
    </DropdownMenu>
    <Button
      v-if="peeking"
      variant="ghost"
      size="icon"
      class="shrink-0"
      :title="t('listPane.closePeek')"
      :aria-label="t('listPane.closePeek')"
      @click="pane?.closePeek()"
    >
      <X class="h-3.5 w-3.5" :stroke-width="1.75" />
    </Button>
    <Button
      v-if="closable"
      variant="ghost"
      size="icon"
      class="shrink-0"
      :title="t('listPane.closePeek')"
      :aria-label="t('listPane.closePeek')"
      @click="emit('close')"
    >
      <X class="h-3.5 w-3.5" :stroke-width="1.75" />
    </Button>
  </div>
</template>
