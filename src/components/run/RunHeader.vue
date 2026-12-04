<script setup lang="ts">
// The session screen's header (`leading` slot: the desktop's ⌘B list button).
// Its left group clips instead of running under
// the buttons: the project name keeps its room (up to 45%), the account icons
// (`accounts` slot) the rest. Below ~520px the open-in buttons fold into one
// menu. Icon-only actions on the right: the linked Slack / todo / note menus
// (`linked` slot), then the project's buttons in outline icon buttons, groups
// set apart by hairlines: open it elsewhere · focus mode (a toggle) · project
// settings. The session's own actions are on its History row's menu.
import { useI18n } from 'vue-i18n'
import { Code2, FolderOpen, Maximize2, Minimize2, Settings, SquareArrowOutUpRight, Terminal } from 'lucide-vue-next'
import { Button, DropdownItem, DropdownMenu } from '@/components/ui'

withDefaults(
  defineProps<{
    /** null: the project fallback label. */
    projectName: string | null
    /** The accounts slot has something: the name stops at 45%. */
    hasAccounts?: boolean
    /** The action group at all (a session pop-out window has none). */
    showActions?: boolean
    /** Open in VS Code / Finder / terminal exists (not on the web). */
    canOpenIn?: boolean
    /** No project (yet): open-in is disabled. */
    openInDisabled?: boolean
    focusMode: boolean
    /** The project-settings button. */
    showSettings?: boolean
  }>(),
  { showActions: true, canOpenIn: true, showSettings: true },
)

const emit = defineEmits<{
  'open-vscode': []
  'open-folder': []
  'open-terminal': []
  'toggle-focus': []
  settings: []
}>()

const { t } = useI18n()
</script>

<template>
  <div class="run-header @container/runhdr flex items-center justify-between gap-3 px-3 @[40rem]/run:px-6 h-13 border-b border-border/60 shrink-0">
    <div class="flex min-w-0 flex-1 items-center gap-2 overflow-hidden">
      <slot name="leading" />
      <h1
        class="min-w-0 truncate text-sm font-semibold"
        :class="hasAccounts ? 'max-w-[45%] shrink-0' : ''"
        :title="projectName ?? undefined"
      >{{ projectName ?? t('run.projectFallback') }}</h1>
      <slot name="accounts" />
    </div>
    <div v-if="showActions" class="flex items-center gap-1 shrink-0">
      <slot name="linked" />

      <template v-if="canOpenIn">
        <span class="mx-1 h-[18px] w-px bg-border" aria-hidden="true" />
        <div class="hidden items-center gap-1 @[32.5rem]/runhdr:flex">
          <Button variant="outline" size="icon" :disabled="openInDisabled" :title="t('run.openInVscode')" :aria-label="t('run.openInVscode')" @click="emit('open-vscode')">
            <Code2 class="h-3.5 w-3.5" :stroke-width="1.75" />
          </Button>
          <Button variant="outline" size="icon" :disabled="openInDisabled" :title="t('run.openInFolder')" :aria-label="t('run.openInFolder')" @click="emit('open-folder')">
            <FolderOpen class="h-3.5 w-3.5" :stroke-width="1.75" />
          </Button>
          <Button variant="outline" size="icon" :disabled="openInDisabled" :title="t('run.openInTerminal')" :aria-label="t('run.openInTerminal')" @click="emit('open-terminal')">
            <Terminal class="h-3.5 w-3.5" :stroke-width="1.75" />
          </Button>
        </div>
        <!-- Narrow header: the three as one "Open in…" menu. -->
        <DropdownMenu align="right" class="@[32.5rem]/runhdr:hidden">
          <template #trigger>
            <Button variant="outline" size="icon" :disabled="openInDisabled" :title="t('run.openIn')" :aria-label="t('run.openIn')" aria-haspopup="menu">
              <SquareArrowOutUpRight class="h-3.5 w-3.5" :stroke-width="1.75" />
            </Button>
          </template>
          <DropdownItem @click="emit('open-vscode')">
            <Code2 class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
            {{ t('run.openInVscode') }}
          </DropdownItem>
          <DropdownItem @click="emit('open-folder')">
            <FolderOpen class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
            {{ t('run.openInFolder') }}
          </DropdownItem>
          <DropdownItem @click="emit('open-terminal')">
            <Terminal class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
            {{ t('run.openInTerminal') }}
          </DropdownItem>
        </DropdownMenu>
      </template>
      <span v-if="canOpenIn || $slots.linked" class="mx-1 h-[18px] w-px bg-border" aria-hidden="true" />
      <Button
        variant="outline"
        size="icon"
        :class="focusMode && 'border-primary/40 bg-primary/15 text-primary hover:bg-primary/20'"
        :aria-pressed="focusMode"
        :title="focusMode ? t('run.exitFocusMode') : t('run.enterFocusMode')"
        :aria-label="t('run.focusMode')"
        @click="emit('toggle-focus')"
      >
        <component :is="focusMode ? Minimize2 : Maximize2" class="h-3.5 w-3.5" :stroke-width="1.75" />
      </Button>
      <Button
        v-if="showSettings"
        variant="outline"
        size="icon"
        :title="t('run.projectSettingsTitle')"
        :aria-label="t('run.projectSettings')"
        @click="emit('settings')"
      >
        <Settings class="h-3.5 w-3.5" :stroke-width="1.75" />
      </Button>
    </div>
  </div>
</template>
