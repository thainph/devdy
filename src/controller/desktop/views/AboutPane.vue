<script setup lang="ts">
/**
 * About (web): the keyboard shortcuts (⌘/), the desktop app's table
 * (lib/shortcuts, same groups and words) with a Web column — where the
 * browser keeps a key for itself the web uses ⌥ instead (lib/shortcutsWeb),
 * shown in the warning colour; "—" where the web has none.
 */
import { useI18n } from 'vue-i18n'
import { Info } from 'lucide-vue-next'
import { keyLabel, shortcutGroupsFor, type ShortcutKey } from '@/lib/shortcuts'
import { webShortcutGroups, type WebShortcut } from '@/lib/shortcutsWeb'
import { isMacPlatform } from '../keymap'
import type { PaneEmits, PaneProps } from '../panes'

defineProps<PaneProps>()
defineEmits<PaneEmits>()

const { t } = useI18n()
const mac = isMacPlatform()
// The desktop column in this platform's keys (as the desktop's About shows them).
const groups = webShortcutGroups(shortcutGroupsFor(mac))

function combo(keys: ShortcutKey[]): string {
  return keys.map((k) => keyLabel(k, mac)).join(mac ? '' : '+')
}
function combos(list: ShortcutKey[][]): string {
  return list.map(combo).join(` ${t('about.shortcuts.or')} `)
}

function webCell(w: WebShortcut): { text: string; remapped: boolean } {
  if (w.kind === 'remap') return { text: combos(w.keys), remapped: true }
  if (w.kind === 'none') return { text: '—', remapped: false }
  if (w.kind === 'browser') return { text: t('remoteDesktop.about.browserZoom'), remapped: false }
  return { text: t('remoteDesktop.about.same'), remapped: false }
}
</script>

<template>
  <section class="flex h-full min-h-0 flex-col text-foreground" data-pane-key="about">
    <header class="flex h-[52px] shrink-0 items-center gap-2 border-b border-border/50 px-6">
      <Info class="h-4 w-4 text-primary" :stroke-width="1.75" />
      <h2 class="text-[15px] font-semibold">{{ t('nav.about') }}</h2>
      <span class="text-meta text-muted-foreground">· {{ t('about.shortcuts.title') }}</span>
      <span class="ml-auto text-meta text-muted-foreground">{{ t('remoteDesktop.about.client') }}</span>
    </header>

    <div class="min-h-0 flex-1 overflow-auto px-6 py-5">
      <p class="mb-4 max-w-3xl text-meta text-muted-foreground">{{ t('remoteDesktop.about.remapHint') }}</p>
      <div class="grid items-start gap-x-5 gap-y-4 [grid-template-columns:repeat(auto-fill,minmax(min(100%,520px),1fr))]">
        <table
          v-for="g in groups"
          :key="g.id"
          class="w-full table-fixed overflow-hidden rounded-xl border border-border bg-card text-sm"
          :data-shortcut-group="g.id"
        >
          <thead>
            <tr class="border-b border-border text-left text-2xs uppercase tracking-wide text-muted-foreground">
              <th class="px-3 py-2 font-medium">{{ t(`about.shortcuts.groups.${g.id}`) }}</th>
              <th class="w-[130px] px-3 py-2 font-medium">{{ t('remoteDesktop.about.desktop') }}</th>
              <th class="w-[130px] px-3 py-2 font-medium">{{ t('remoteDesktop.about.web') }}</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="row in g.items" :key="row.id" class="border-b border-border/60 last:border-b-0" :data-shortcut="row.id">
              <td class="px-3 py-1.5">{{ t(`about.shortcuts.items.${row.id}`) }}</td>
              <td class="px-3 py-1.5 font-mono text-xs">{{ combos(row.keys) }}</td>
              <td
                class="px-3 py-1.5 font-mono text-xs"
                :class="webCell(row.web).remapped ? 'font-semibold text-warning' : 'text-subtle-foreground'"
              >
                {{ webCell(row.web).text }}
              </td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>
  </section>
</template>
