<script setup lang="ts">
/**
 * The desktop layout's frame: the left pane and, while split, the right pane,
 * each rendering what the surface router resolves for its screen. Titlebar,
 * sidebar and the split divider come with the shell track (T1).
 */
import { useI18n } from 'vue-i18n'
import { useSurfaceRouter } from './surfaceRouter'
import type { PaneSide } from './panes'

const router = useSurfaceRouter()
const { t } = useI18n()

function focus(pane: PaneSide): void {
  if (router.focused.value !== pane) router.setFocused(pane)
}
</script>

<template>
  <div class="ctl-desktop-shell flex h-dvh min-h-0 bg-background text-foreground">
    <main
      class="flex min-h-0 min-w-0 flex-1 flex-col"
      data-pane="left"
      :aria-label="t('remoteDesktop.pane.left')"
      @pointerdown.capture="focus('left')"
    >
      <component
        :is="router.resolve(router.left.value)"
        :surface="router.left.value"
        pane="left"
        :focused="router.focused.value === 'left'"
        @open-session="router.openSession"
        @open-surface="router.openSurface"
      />
    </main>
    <aside
      v-if="router.isSplit.value && router.right.value"
      class="flex min-h-0 min-w-0 flex-1 flex-col border-l border-border"
      data-pane="right"
      :aria-label="t('remoteDesktop.pane.right')"
      @pointerdown.capture="focus('right')"
    >
      <component
        :is="router.resolve(router.right.value)"
        :surface="router.right.value"
        pane="right"
        :focused="router.focused.value === 'right'"
        @open-session="router.openSession"
        @open-surface="router.openSurface"
      />
    </aside>
  </div>
</template>
