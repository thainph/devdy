<script setup lang="ts">
/**
 * The top bar every Controller tab and editor shares, so the screens read as
 * one app: an optional leading control (Back), the screen title, the actions
 * on the right and, in the top-right corner, an optional badge (connection
 * state). Under it, on every screen, the {@link ReconnectBar} while the Host
 * can't be reached.
 *
 * With `scope` set, the title also names the project the screen follows
 * ("Sessions · devdy ▾") and the whole title is one wide tap target that asks
 * for the project picker (`pick-scope`).
 */
import { useI18n } from 'vue-i18n'
import { ChevronDown } from 'lucide-vue-next'
import ReconnectBar from './ReconnectBar.vue'

defineProps<{
  title: string
  /** The project label shown after the title; omit for no picker. */
  scope?: string
}>()

const emit = defineEmits<{ 'pick-scope': [] }>()

const { t } = useI18n()
</script>

<template>
  <div class="shrink-0">
    <header class="app-titlebar flex h-12 items-center gap-1 pl-3 pr-1 border-b border-border">
      <slot name="leading" />
      <button
        v-if="scope !== undefined"
        type="button"
        class="-mx-1.5 flex h-11 min-w-0 shrink cursor-pointer items-center gap-1 rounded-lg px-1.5 text-left active:bg-accent"
        :aria-label="t('controller.projectPicker.open', { name: scope })"
        @click="emit('pick-scope')"
      >
        <h1 class="shrink-0 text-base font-semibold">{{ title }}</h1>
        <span class="min-w-0 truncate text-base font-normal text-muted-foreground">· {{ scope }}</span>
        <ChevronDown class="h-4 w-4 shrink-0 text-muted-foreground" :stroke-width="2" />
      </button>
      <!-- #title replaces the plain title (e.g. the session's title + status). -->
      <slot v-else name="title">
        <h1 class="min-w-0 shrink truncate text-base font-semibold">{{ title }}</h1>
      </slot>
      <div class="ml-auto flex min-w-0 shrink-0 items-center">
        <slot />
      </div>
      <slot name="badge" />
    </header>
    <ReconnectBar />
  </div>
</template>
