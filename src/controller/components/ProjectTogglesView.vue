<script setup lang="ts">
/**
 * Per-project switches on the phone Controller (spec §2.B3), one screen per
 * `group` of the project's Setting (skills, rules, MCP servers, deploy targets,
 * or one kind of git / cloud / Claude account), for the project the parent
 * opened. Switches only — the Host sends ids and names, never env / header
 * values, hosts, logins or tokens, and those stay editable on the desktop alone.
 *
 * A project uses at most one Claude account: switching one on moves the link
 * there, switching it off returns the project to the default account.
 *
 * The built-in `devdy` / `google` MCP servers are app-wide settings today; while
 * the Host reports one `global`, its row says so, since flipping it changes
 * every project.
 */
import { computed, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Loader2, X } from 'lucide-vue-next'
import { Badge, Banner, Button } from '@/components/ui'
import type { ProjectTogglesKind, ToggleKind } from '../protocol'
import { toggleRows, type ToggleGroup } from '../settingsMenu'

const props = defineProps<{
  /** Which screen. */
  group: ToggleGroup
  /** Switches of the loaded project; null while loading. */
  toggles: ProjectTogglesKind | null
  /** The project shown; owned by the parent. */
  projectId: string
  /** Loading the switches failed (refused / no answer). */
  failed?: boolean
  error: string | null
}>()

const emit = defineEmits<{
  /** Fetch this project's switches. */
  select: [projectId: string]
  set: [kind: ToggleKind, itemId: string | null, enabled: boolean]
  'clear-error': []
}>()

const { t } = useI18n()

// Fetch the project's switches when they are not in (also on coming back).
watch(
  () => props.projectId,
  (pid) => {
    if (props.toggles?.project_id !== pid) emit('select', pid)
  },
  { immediate: true },
)

/** Only show switches that belong to the project. */
const current = computed(() => (props.toggles?.project_id === props.projectId ? props.toggles : null))
const rows = computed(() => (current.value ? toggleRows(current.value, props.group) : []))

const isAccount = computed(() => ['github', 'gitlab', 'aws', 'azure', 'cloudflare'].includes(props.group))

/** Claude: which account applies while none is linked. */
const claudeHint = computed(() => {
  const tg = current.value
  if (props.group !== 'claude' || !tg || tg.claude_accounts.some((a) => a.enabled)) return null
  const def = tg.claude_accounts.find((a) => a.is_default)
  return def
    ? t('controller.projectToggles.claudeFollowDefault', { name: def.name })
    : t('controller.projectToggles.claudeFollowDefaultNone')
})
</script>

<template>
  <div class="relative flex h-full min-h-0 flex-col text-foreground">

    <Banner
      v-if="error"
      tone="destructive"
      class="shrink-0 gap-2 rounded-none border-x-0 border-t-0 px-3 py-2 text-xs"
    >
      {{ error }}
      <template #actions>
        <button
          type="button"
          class="relative shrink-0 cursor-pointer text-destructive before:absolute before:-inset-[15px]"
          :title="t('controller.data.dismiss')"
          :aria-label="t('controller.data.dismiss')"
          @click="emit('clear-error')"
        >
          <X class="h-3.5 w-3.5" :stroke-width="2" />
        </button>
      </template>
    </Banner>

    <main class="flex-1 min-h-0 overflow-auto px-3 py-3">
      <div v-if="!current && failed" class="flex flex-col items-center gap-3 py-10 text-sm text-subtle-foreground">
        {{ t('controller.data.loadFailed') }}
        <Button variant="outline" @click="emit('select', projectId)">
          {{ t('controller.data.retry') }}
        </Button>
      </div>
      <p v-else-if="!current" class="flex items-center justify-center gap-2 py-10 text-sm text-subtle-foreground">
        <Loader2 class="h-4 w-4 animate-spin" :stroke-width="2" /> {{ t('controller.data.loading') }}
      </p>

      <template v-else>
        <p v-if="claudeHint" class="mb-2 px-0.5 text-xs text-muted-foreground">{{ claudeHint }}</p>
        <p v-if="!rows.length" class="py-10 text-center text-sm text-subtle-foreground">
          {{ isAccount || group === 'claude' ? t('controller.projectToggles.noAccounts') : t('controller.projectToggles.none') }}
        </p>
        <div v-else class="ui-card overflow-hidden rounded-xl border border-border bg-card">
          <div
            v-for="row in rows"
            :key="`${row.kind}:${row.id ?? ''}`"
            class="relative flex min-h-13 items-center gap-2.5 px-3 py-2 border-b border-border/60 last:border-b-0 active:bg-accent/50"
          >
            <div class="min-w-0 flex-1">
              <div class="flex min-w-0 items-center gap-1.5">
                <p class="truncate text-sm font-medium" :class="row.builtin && 'font-mono'">{{ row.name }}</p>
                <Badge v-if="row.builtin" tone="neutral" size="xs" class="shrink-0">{{ t('controller.projects.builtin') }}</Badge>
                <Badge v-if="row.isDefault" tone="primary" size="xs" class="shrink-0">
                  {{ t('controller.projectToggles.defaultAccount') }}
                </Badge>
              </div>
              <p v-if="row.builtin" class="truncate text-meta text-muted-foreground">
                {{ row.builtin.global ? t('controller.projectToggles.builtinGlobal') : t('controller.projectToggles.builtinHint') }}
              </p>
            </div>
            <button
              type="button"
              role="switch"
              :aria-checked="row.enabled"
              :aria-label="
                row.enabled
                  ? t('controller.projectToggles.disable', { name: row.name })
                  : t('controller.projectToggles.enable', { name: row.name })
              "
              class="ui-switch inline-flex h-6 w-11 shrink-0 items-center rounded-full transition-colors cursor-pointer focus:outline-none focus-visible:ring-2 focus-visible:ring-primary/50 before:absolute before:inset-0"
              :class="row.enabled ? 'bg-success' : 'bg-muted'"
              @click="emit('set', row.kind, row.id, !row.enabled)"
            >
              <span
                class="ui-switch-knob inline-block h-5 w-5 rounded-full bg-white shadow transition-transform"
                :class="row.enabled ? 'translate-x-[22px]' : 'translate-x-0.5'"
              />
            </button>
          </div>
        </div>
      </template>

      <p class="mt-5 mb-2 text-center text-xs text-muted-foreground">{{ t('controller.projectToggles.footer') }}</p>
    </main>
  </div>
</template>
