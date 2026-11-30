<script setup lang="ts">
import { computed, provide, reactive } from 'vue'
import {
  FileCode2, AArrowDown, AArrowUp, ExternalLink, FileQuestion, FileWarning, FolderOpen,
  RotateCw, Code2, Languages, Pencil, Save, X, Search, ChevronUp, ChevronDown,
  ZoomIn, ZoomOut, MoreHorizontal, Columns2, TriangleAlert,
} from 'lucide-vue-next'
import { AppSelect, Banner, Button, DropdownItem, DropdownMenu, DropdownSeparator, SegmentedControl } from '@/components/ui'
import FileActionsMenu from '@/components/FileActionsMenu.vue'
import TranslatePopover from '@/components/TranslatePopover.vue'
import { useFileViewer } from './fileViewer/useFileViewer'
import { viewerKey } from './fileViewer/context'
import { registry } from './fileViewer/registry'
import { nextRenderer } from '@/lib/fileKind'
const props = withDefaults(defineProps<{
  projectPath: string
  path: string
  line?: number | null
  canCompare?: boolean
}>(), { line: null, canCompare: false })
const emit = defineEmits<{
  'open-file': [path: string, line: number | null, newWindow: boolean]
  'open-url': [url: string]
  renamed: [path: string]
  deleted: []
}>()
const viewer = useFileViewer(props, emit)
provide(viewerKey, reactive(viewer))
const {
  archiveStack,
  backToArchive,
  viewAsArchive,
  rendererVersion,
  t,
  fileEncoding, encodingConfident, encodingOptions, changeEncoding, htmlRevision, openHtmlInBrowser,
  promptRename,
  imageCompare,
  startCompare,
  menuTarget,
  curPath,
  content,
  truncated,
  loading,
  error,
  reloading,
  kind,
  absPath,
  ZOOM_MIN,
  ZOOM_MAX,
  zoom,
  resetZoom,
  zoomIn,
  zoomOut,
  viewerBodyEl,
  previewable,
  isHtml,
  mode,
  htmlPreview,
  editing,
  editContent,
  saving,
  saveError,
  editable,
  dirty,
  startEdit,
  cancelEdit,
  saveEdit,
  fontSize,
  FONT_MIN,
  FONT_MAX,
  bumpFontSize,
  onOpenInApp,
  onRevealInFolder,
  onOpenInVscode,
  reload,
  translateTrigger,
  activeTranslation,
  defaultTranslateLang,
  clearTranslateTrigger,
  openTranslate,
  closeTranslate,
  searchOpen,
  searchQuery,
  searchInputEl,
  matchCount,
  currentMatch,
  gotoMatch,
  openSearch,
  closeSearch,
  rootEl,
  probe,
  selectedRenderer,
  fallbackToText,
  showFallback,
  onOpenInBrowser,
  rendererMenuItems,
} = viewer

const activeComponent = computed(() => {
  const id = selectedRenderer.value
  if (mode.value === 'code' && id === 'csv' && (probe.value?.size ?? 0) > 2 * 1024 * 1024) return registry.largeText
  if (mode.value === 'code' && ['markdown', 'html', 'csv', 'notebook', 'structured', 'diff', 'svg', 'mermaid'].includes(id)) return registry.code

  return registry[id as keyof typeof registry] ?? registry.fallback
})
function onUnsupported(reason: string) {
  const next = nextRenderer(selectedRenderer.value, probe.value)
  if (!next) return
  selectedRenderer.value = next
  if (next === 'code') void fallbackToText()
  else showFallback()
  void reason
}
defineExpose({ onRevealInFolder, onOpenInApp })
</script>

<template>
  <div ref="rootEl" data-file-viewer class="relative flex flex-col h-full min-h-0 bg-card">
    <!-- Toolbar -->
    <div class="sticky top-0 z-10 flex items-center gap-2 border-b border-border bg-card px-4 py-3 shrink-0">
      <Button v-if="archiveStack.length" size="xs" variant="outline" @click="backToArchive">
        {{ t('files.viewer.archive.back') }}
      </Button>
      <FileCode2 class="h-4 w-4 text-primary shrink-0" :stroke-width="1.75" />
      <span class="text-xs font-mono text-foreground/90 truncate flex-1" :title="curPath">{{ curPath }}</span>
      <!-- Raw / rendered toggle, only meaningful for markdown and HTML files -->
      <SegmentedControl
        v-if="previewable && !editing && !loading && !error && (content || isHtml || selectedRenderer === 'csv')"
        v-model="mode"
        :stretch="false"
        :options="[
          { value: 'preview', label: t('files.viewer.preview') },
          { value: 'code', label: t('files.viewer.raw') },
        ]"
      />
      <AppSelect
        v-if="kind === 'text' && fileEncoding && !loading && !error"
        :model-value="fileEncoding"
        :options="encodingOptions"
        :disabled="editing || reloading"
        size="xs"
        variant="outline"
        class="shrink-0"
        :title="t(encodingConfident ? 'files.viewer.encoding' : 'files.viewer.encodingUncertain')"
        :aria-label="t('files.viewer.encoding')"
        @update:model-value="changeEncoding"
      >
        <template v-if="!encodingConfident" #leading>
          <TriangleAlert class="h-3 w-3 text-warning" :stroke-width="2" />
        </template>
      </AppSelect>
      <!-- Font size controls -->
      <div v-if="(content || selectedRenderer === 'largeText' || selectedRenderer === 'hex') && !htmlPreview" class="flex items-center rounded-md border border-border overflow-hidden shrink-0">
        <button
          class="flex items-center justify-center h-7 w-7 text-subtle-foreground hover:text-foreground hover:bg-accent transition-colors cursor-pointer disabled:opacity-40 disabled:cursor-default"
          :title="t('files.viewer.smallerFont')"
          :disabled="fontSize <= FONT_MIN"
          @click="bumpFontSize(-1)"
        >
          <AArrowDown class="h-3.5 w-3.5" :stroke-width="1.75" />
        </button>
        <span class="px-1.5 text-[10px] tabular-nums text-subtle-foreground border-x border-border select-none">{{ fontSize }}</span>
        <button
          class="flex items-center justify-center h-7 w-7 text-subtle-foreground hover:text-foreground hover:bg-accent transition-colors cursor-pointer disabled:opacity-40 disabled:cursor-default"
          :title="t('files.viewer.largerFont')"
          :disabled="fontSize >= FONT_MAX"
          @click="bumpFontSize(1)"
        >
          <AArrowUp class="h-3.5 w-3.5" :stroke-width="1.75" />
        </button>
      </div>
      <!-- Zoom controls (images & PDF) — mirrors the font-size group for consistency -->
      <div v-if="kind === 'image' || kind === 'pdf'" class="flex items-center rounded-md border border-border overflow-hidden shrink-0">
        <button
          class="flex items-center justify-center h-7 w-7 text-subtle-foreground hover:text-foreground hover:bg-accent transition-colors cursor-pointer disabled:opacity-40 disabled:cursor-default"
          :title="t('files.viewer.zoomOut')"
          :disabled="zoom <= ZOOM_MIN"
          @click="zoomOut"
        >
          <ZoomOut class="h-3.5 w-3.5" :stroke-width="1.75" />
        </button>
        <button
          class="px-1.5 h-7 text-[10px] tabular-nums text-subtle-foreground hover:text-foreground border-x border-border select-none cursor-pointer min-w-[3rem]"
          :title="t('files.viewer.resetZoom')"
          @click="resetZoom"
        >{{ Math.round(zoom * 100) }}%</button>
        <button
          class="flex items-center justify-center h-7 w-7 text-subtle-foreground hover:text-foreground hover:bg-accent transition-colors cursor-pointer disabled:opacity-40 disabled:cursor-default"
          :title="t('files.viewer.zoomIn')"
          :disabled="zoom >= ZOOM_MAX"
          @click="zoomIn"
        >
          <ZoomIn class="h-3.5 w-3.5" :stroke-width="1.75" />
        </button>
      </div>
      <!-- Compare this image with another, side by side -->
      <Button
        v-if="kind === 'image' && canCompare"
        variant="ghost"
        size="icon-sm"
        class="shrink-0"
        :class="{ 'bg-primary/15 text-primary': imageCompare.pendingFirst === curPath }"
        :title="t('files.compare.compareButton')"
        :aria-label="t('files.compare.compareButton')"
        :aria-pressed="imageCompare.pendingFirst === curPath"
        @click="startCompare"
      >
        <Columns2 class="h-3.5 w-3.5" :stroke-width="1.75" />
      </Button>
      <!-- Toggle the in-page search bar -->
      <Button
        v-if="(content || selectedRenderer === 'largeText' || (selectedRenderer === 'csv' && mode === 'code' && (probe?.size ?? 0) > 2 * 1024 * 1024)) && !htmlPreview"
        variant="ghost"
        size="icon-sm"
        class="shrink-0"
        :class="{ 'bg-primary/15 text-primary': searchOpen }"
        :title="t('files.viewer.searchInFile')"
        :aria-label="t('files.viewer.searchInFile')"
        :aria-pressed="searchOpen"
        @click="searchOpen ? closeSearch() : openSearch()"
      >
        <Search class="h-3.5 w-3.5" :stroke-width="1.75" />
      </Button>
      <!-- Reload the file's latest content from disk -->
      <Button
        v-if="kind === 'text'"
        variant="ghost"
        size="icon-sm"
        class="shrink-0"
        :title="t('files.viewer.reloadFromDisk')"
        :aria-label="t('files.viewer.reloadFromDisk')"
        :disabled="reloading"
        @click="reload"
      >
        <RotateCw class="h-3.5 w-3.5" :class="{ 'animate-spin': reloading }" :stroke-width="1.75" />
      </Button>
      <!-- Edit toggle (text / markdown files only) -->
      <Button
        v-if="editable && !editing"
        variant="ghost"
        size="icon-sm"
        class="shrink-0"
        :title="t('files.viewer.editFile')"
        :aria-label="t('files.viewer.editFile')"
        @click="startEdit"
      >
        <Pencil class="h-3.5 w-3.5" :stroke-width="1.75" />
      </Button>
      <!-- Save / cancel controls while editing -->
      <template v-if="editing">
        <Button
          variant="primary"
          size="xs"
          class="shrink-0"
          :title="t('files.viewer.saveChanges')"
          :disabled="saving || !dirty"
          @click="saveEdit()"
        >
          <Save class="h-3 w-3" :stroke-width="2" />
          {{ saving ? t('files.viewer.saving') : t('common.save') }}
        </Button>
        <Button
          variant="ghost"
          size="icon-sm"
          class="shrink-0"
          :title="t('files.viewer.cancelEditing')"
          :aria-label="t('files.viewer.cancelEditing')"
          @click="cancelEdit"
        >
          <X class="h-3.5 w-3.5" :stroke-width="1.75" />
        </Button>
      </template>
      <!-- Overflow menu: secondary file actions, labelled with text to avoid
           the ambiguity of look-alike copy / open icons -->
      <div class="h-4 w-px bg-border shrink-0" aria-hidden="true" />
      <DropdownMenu align="right">
        <template #trigger>
          <Button
            variant="ghost"
            size="icon-sm"
            class="shrink-0"
            :title="t('files.viewer.moreActions')"
            :aria-label="t('files.viewer.moreActions')"
          >
            <MoreHorizontal class="h-3.5 w-3.5" :stroke-width="1.75" />
          </Button>
        </template>
        <DropdownItem @click="onOpenInApp">
          <ExternalLink class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
          {{ t('files.viewer.openInDefaultApp') }}
        </DropdownItem>
        <DropdownItem @click="onRevealInFolder">
          <FolderOpen class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
          {{ t('files.tree.revealInFinder') }}
        </DropdownItem>
        <DropdownItem v-if="probe?.isText ?? kind === 'text'" @click="onOpenInVscode">
          <Code2 class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
          {{ t('files.viewer.openInVscode') }}
        </DropdownItem>
        <DropdownItem v-if="isHtml" @click="onOpenInBrowser">
          <ExternalLink class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
          {{ t('files.viewer.openInBrowser') }}
        </DropdownItem>
        <DropdownItem v-if="isHtml" @click="openHtmlInBrowser">
          <ExternalLink class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
          {{ t('files.viewer.openInBrowserServer') }}
        </DropdownItem>
        <DropdownItem
          v-for="item in rendererMenuItems"
          :key="item.id"
          @click="item.action"
        >
          {{ item.label }}
        </DropdownItem>
        <DropdownItem v-if="/\.(docx|xlsx|pptx|jar|apk)$/i.test(curPath)" @click="viewAsArchive">
          {{ t('files.viewer.archive.viewAsArchive') }}
        </DropdownItem>
        <slot name="renderer-actions" />
        <DropdownSeparator />

        <FileActionsMenu
          :show-open-actions="false"
          :project-path="projectPath"
          :target="menuTarget"
          @rename="promptRename"
          @deleted="emit('deleted')"
        />
      </DropdownMenu>
      <!-- Host-supplied chrome controls (full-screen, pop-out, close) -->
      <slot name="actions" />
    </div>

    <!-- Floating in-page search bar -->
    <div
      v-if="searchOpen"
      class="absolute top-14 right-4 z-20 flex items-center gap-1 rounded-md border border-border bg-card px-1.5 py-1 shadow-lg shadow-black/30"
    >
      <Search class="h-3.5 w-3.5 text-subtle-foreground shrink-0" :stroke-width="1.75" />
      <input
        ref="searchInputEl"
        v-model="searchQuery"
        type="text"
        :placeholder="t('files.viewer.searchPlaceholder')"
        class="w-44 bg-transparent text-xs text-foreground placeholder:text-subtle-foreground outline-none"
        @keydown.enter.exact.prevent="gotoMatch(1)"
        @keydown.shift.enter.prevent="gotoMatch(-1)"
        @keydown.esc.prevent="closeSearch"
      />
      <span class="text-[10px] tabular-nums text-subtle-foreground select-none shrink-0 min-w-[3rem] text-right">
        {{ searchQuery ? `${currentMatch}/${matchCount}` : '' }}
      </span>
      <Button
        variant="ghost"
        size="icon-xs"
        class="shrink-0"
        :title="t('files.viewer.previousMatch')"
        :aria-label="t('files.viewer.previousMatch')"
        :disabled="!matchCount"
        @click="gotoMatch(-1)"
      >
        <ChevronUp class="h-3.5 w-3.5" :stroke-width="1.75" />
      </Button>
      <Button
        variant="ghost"
        size="icon-xs"
        class="shrink-0"
        :title="t('files.viewer.nextMatch')"
        :aria-label="t('files.viewer.nextMatch')"
        :disabled="!matchCount"
        @click="gotoMatch(1)"
      >
        <ChevronDown class="h-3.5 w-3.5" :stroke-width="1.75" />
      </Button>
      <Button
        variant="ghost"
        size="icon-xs"
        class="shrink-0"
        :title="t('files.viewer.closeSearch')"
        :aria-label="t('files.viewer.closeSearch')"
        @click="closeSearch"
      >
        <X class="h-3.5 w-3.5" :stroke-width="1.75" />
      </Button>
    </div>

    <!-- Body -->
    <div ref="viewerBodyEl" class="flex-1 overflow-auto min-h-0" @scroll="clearTranslateTrigger">
      <div v-if="loading" class="p-4 text-xs text-muted-foreground">{{ t('common.loading') }}</div>
      <div v-else-if="error" class="p-6 flex flex-col items-center gap-3 text-center">
        <FileQuestion class="h-10 w-10 text-subtle-foreground" :stroke-width="1.5" />
        <div>
          <p class="text-sm font-medium text-destructive mb-1">{{ t('files.viewer.couldNotOpen') }}</p>
          <p class="text-xs text-subtle-foreground font-mono break-all max-w-md">{{ error }}</p>
        </div>
        <div class="flex gap-2">
          <Button size="sm" @click="onOpenInApp">
            <ExternalLink class="h-3.5 w-3.5" :stroke-width="1.75" /> {{ t('files.viewer.openInDefaultApp') }}
          </Button>
          <Button size="sm" variant="outline" @click="onRevealInFolder">
            <FolderOpen class="h-3.5 w-3.5" :stroke-width="1.75" /> {{ t('files.viewer.revealInFolder') }}
          </Button>
        </div>
      </div>
      <!-- Oversized text file: refuse to render a partial view, point the user
           at an external editor that can open the whole thing. -->
      <div v-else-if="truncated" class="p-10 flex flex-col items-center gap-3 text-center">
        <FileWarning class="h-12 w-12 text-warning/70" :stroke-width="1.5" />
        <div>
          <p class="text-sm font-medium text-foreground/80 mb-1">{{ t('files.viewer.tooLarge') }}</p>
          <p class="text-xs text-subtle-foreground max-w-md">{{ t('files.viewer.tooLargeHint') }}</p>
        </div>
        <div class="flex gap-2">
          <Button size="sm" @click="onOpenInVscode">
            <Code2 class="h-3.5 w-3.5" :stroke-width="1.75" /> {{ t('files.viewer.openInVscode') }}
          </Button>
          <Button size="sm" variant="outline" @click="onRevealInFolder">
            <FolderOpen class="h-3.5 w-3.5" :stroke-width="1.75" /> {{ t('files.viewer.revealInFolder') }}
          </Button>
        </div>
      </div>
      <!-- Inline editor (text / markdown), plain textarea against raw source -->
      <div v-else-if="editing" class="flex flex-col h-full min-h-[70vh]">
        <textarea
          v-model="editContent"
          spellcheck="false"
          class="flex-1 w-full resize-none bg-card text-foreground/90 font-mono px-4 py-2 outline-none leading-relaxed min-h-[60vh]"
          :style="{ fontSize: fontSize + 'px' }"
        />
        <Banner v-if="saveError" tone="destructive" live class="shrink-0 m-2">
          {{ saveError }}
          <template v-if="saveError.includes('not representable')" #actions>
            <Button size="xs" variant="outline" :disabled="saving" @click="saveEdit(true)">
              {{ t('files.viewer.saveAsUtf8') }}
            </Button>
          </template>
        </Banner>
      </div>
      <component
        :is="activeComponent"
        v-else
        :key="isHtml ? `${absPath}:${rendererVersion}:${htmlRevision}:${mode}` : `${absPath}:${rendererVersion}`"
        :abs-path="absPath"
        :rel-path="curPath"
        :project-path="projectPath"
        :probe="probe"
        :content="content"
        :font-size="fontSize"
        :mode="mode"
        @unsupported="onUnsupported"
      />
    </div>

    <!-- Floating "Dịch" trigger for a text selection in the file body.
         `mousedown.prevent` keeps the selection alive through the click. -->
    <Teleport to="body">
      <Button
        v-if="translateTrigger"
        variant="outline"
        size="xs"
        class="fixed z-[65] bg-card text-primary shadow-lg shadow-black/30"
        :style="{ left: translateTrigger.x + 'px', top: translateTrigger.y + 'px' }"
        :title="t('files.viewer.translateSelection')"
        @mousedown.prevent
        @click="openTranslate"
      >
        <Languages class="h-3 w-3" :stroke-width="1.75" />
        {{ t('files.viewer.translate') }}
      </Button>
    </Teleport>

    <!-- Translation result popover -->
    <TranslatePopover
      v-if="activeTranslation"
      :text="activeTranslation.text"
      :x="activeTranslation.x"
      :y="activeTranslation.y"
      :initial-lang="defaultTranslateLang"
      @close="closeTranslate"
    />
  </div>
</template>

<!-- Custom Highlight API styling must be global: ::highlight() pseudo-elements
     are keyed off the document-wide CSS.highlights registry, so a scoped style
     (with its data-attribute) would never match. -->
<style>
::highlight(file-search) {
  background-color: rgba(250, 204, 21, 0.35);
  color: inherit;
}
::highlight(file-search-current) {
  background-color: rgba(249, 115, 22, 0.75);
  color: #fff;
}

/* pdf.js text overlay. Global (not scoped) because pdf.js builds these <span>s
   itself, so they never carry Vue's scoped-style data attribute. Mirrors the
   essentials of pdfjs-dist/web/pdf_viewer.css: transparent, precisely-placed
   text the user can select, copy and search over the rendered page image. */
.textLayer {
  position: absolute;
  inset: 0;
  overflow: clip;
  opacity: 1;
  line-height: 1;
  text-align: initial;
  text-size-adjust: none;
  forced-color-adjust: none;
  transform-origin: 0 0;
  z-index: 1;
  --min-font-size: 1;
  --text-scale-factor: calc(var(--total-scale-factor) * var(--min-font-size));
  --min-font-size-inv: calc(1 / var(--min-font-size));
}
.textLayer :is(span, br) {
  color: transparent;
  position: absolute;
  white-space: pre;
  cursor: text;
  transform-origin: 0% 0%;
  user-select: text;
}
.textLayer > :not(.markedContent),
.textLayer .markedContent span:not(.markedContent) {
  z-index: 1;
  --font-height: 0;
  font-size: calc(var(--text-scale-factor) * var(--font-height));
  --scale-x: 1;
  --rotate: 0deg;
  transform: rotate(var(--rotate)) scaleX(var(--scale-x)) scale(var(--min-font-size-inv));
}
.textLayer .markedContent {
  display: contents;
}
.textLayer ::selection {
  background: rgba(0, 100, 255, 0.3);
}
</style>
