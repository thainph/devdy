<script setup lang="ts">
// App-wide host for the image comparison feature (mounted once in App.vue's main
// window). Renders, off the imageCompare store:
//   • a floating banner while a first image is picked, awaiting the second;
//   • the project image picker for choosing the second image;
//   • the full-screen side-by-side compare view.
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { Images, X, Search } from 'lucide-vue-next'
import { Button, Modal } from '@/components/ui'
import ImageCompareView from '@/components/ImageCompareView.vue'
import { useImageCompareStore } from '@/stores/imageCompare'
import { FILE_COMPARE_EVENT } from '@/lib/fileEvents'

const { t } = useI18n()
const store = useImageCompareStore()

// "Compare" picked in a file window (a different webview, with its own store
// copy): only THIS window knows whether an image is already waiting, so it
// decides whether the incoming one starts a comparison or completes it.
let unlistenCompare: UnlistenFn | null = null
onMounted(async () => {
  try {
    unlistenCompare = await listen<{ projectPath: string; path: string }>(
      FILE_COMPARE_EVENT,
      (e) => {
        const payload = e.payload
        if (!payload?.path) return
        if (store.hasPending && store.pendingFirst !== payload.path) store.selectSecond(payload.path)
        else store.selectFirst(payload.projectPath, payload.path)
      },
    )
  } catch {
    /* running outside the Tauri shell */
  }
})
onBeforeUnmount(() => {
  unlistenCompare?.()
  unlistenCompare = null
})

const query = ref('')
watch(
  () => store.pickerOpen,
  (open) => { if (open) query.value = '' },
)

function basename(p: string): string {
  return p.split('/').pop() ?? p
}

// Picker excludes the already-chosen first image and honours the search box.
const filteredImages = computed(() => {
  const q = query.value.trim().toLowerCase()
  return store.images.filter((p) => {
    if (p === store.pendingFirst) return false
    return !q || p.toLowerCase().includes(q)
  })
})

const bannerVisible = computed(
  () => store.hasPending && !store.open && !store.pickerOpen,
)
</script>

<template>
  <!-- Pending banner: prompts for the second image after the first is chosen -->
  <Transition
    enter-active-class="transition duration-200 ease-out"
    enter-from-class="opacity-0 translate-y-2"
    leave-active-class="transition duration-150 ease-in"
    leave-to-class="opacity-0 translate-y-2"
  >
    <div
      v-if="bannerVisible"
      class="fixed bottom-5 left-1/2 -translate-x-1/2 z-[60] flex items-center gap-3 rounded-lg border border-border bg-popover px-4 py-2.5 shadow-xl shadow-black/30"
    >
      <Images class="h-4 w-4 text-primary shrink-0" :stroke-width="1.75" />
      <span class="text-xs text-foreground/80">
        {{ t('files.compare.pendingBanner', { name: store.pendingName }) }}
      </span>
      <Button variant="primary" size="xs" class="shrink-0" @click="store.openPicker()">
        <Search class="h-3 w-3" :stroke-width="2" /> {{ t('files.compare.chooseFromList') }}
      </Button>
      <Button
        variant="ghost"
        size="icon-sm"
        class="shrink-0"
        :title="t('common.cancel')"
        :aria-label="t('common.cancel')"
        @click="store.cancelPending()"
      >
        <X class="h-3.5 w-3.5" :stroke-width="1.75" />
      </Button>
    </div>
  </Transition>

  <!-- Second-image picker -->
  <Modal
    :open="store.pickerOpen"
    :title="t('files.compare.pickSecond')"
    size="lg"
    scroll-body
    @close="store.cancelPending()"
  >
    <div class="flex flex-col min-h-0">
      <!-- Search -->
      <div class="flex items-center gap-2 border-b border-border px-4 py-2.5 shrink-0">
        <Search class="h-3.5 w-3.5 text-subtle-foreground shrink-0" :stroke-width="1.75" />
        <input
          v-model="query"
          type="text"
          :placeholder="t('files.compare.searchPlaceholder')"
          class="flex-1 bg-transparent text-sm text-foreground placeholder:text-subtle-foreground outline-none"
        />
      </div>
      <!-- Image list -->
      <div class="max-h-[55vh] overflow-auto p-1.5">
        <div v-if="store.loadingImages" class="p-6 text-center text-xs text-muted-foreground">
          {{ t('common.loading') }}
        </div>
        <div v-else-if="filteredImages.length === 0" class="p-6 text-center text-xs text-muted-foreground">
          {{ t('files.compare.noImages') }}
        </div>
        <button
          v-for="img in filteredImages"
          :key="img"
          class="w-full flex items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-accent transition-colors cursor-pointer"
          @click="store.selectSecond(img)"
        >
          <Images class="h-3.5 w-3.5 text-subtle-foreground shrink-0" :stroke-width="1.75" />
          <span class="flex-1 min-w-0">
            <span class="block text-[13px] text-foreground truncate">{{ basename(img) }}</span>
            <span class="block text-[10px] font-mono text-subtle-foreground truncate">{{ img }}</span>
          </span>
        </button>
      </div>
    </div>
  </Modal>

  <!-- Compare view (full-screen) -->
  <Modal
    :open="store.open"
    size="full"
    scroll-body
    hide-header
    @close="store.close()"
  >
    <ImageCompareView
      v-if="store.open"
      :project-path="store.projectPath"
      :left="store.left"
      :right="store.right"
      @close="store.close()"
      @swap="store.swap()"
    />
  </Modal>
</template>
