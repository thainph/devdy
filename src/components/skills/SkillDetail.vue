<script setup lang="ts">
// Right pane of the Skills screen: one skill (or a new draft when `skillId` is
// null). SKILL.md is the source of truth — the metadata fields rewrite its
// frontmatter and are re-read from it. The skill's extra files (references/,
// scripts/, …) are listed as tabs and shown read-only: the app has no command
// to write them, so editing goes through the folder (or the devdy MCP tools).
// Reads and saves go through `source` (the desktop's store and file system,
// or the Remote Control web layout's Host actions — lib/ports/library).
//
// The host keys this component on the selection, so every skill starts from a
// fresh editor (own undo history, own dirty baseline).
import { computed, defineAsyncComponent, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  AlertCircle, Columns2, Download, Eye, FileText, FolderCheck, FolderOpen, LayoutTemplate,
  MoreHorizontal, Pencil, RefreshCw, Trash2,
} from 'lucide-vue-next'
import { AppSelect, Badge, Banner, Button, DropdownItem, DropdownMenu, DropdownSeparator, Input, SegmentedControl } from '@/components/ui'
import DetailHeader from '@/components/listDetail/DetailHeader.vue'
import DetailSection from '@/components/listDetail/DetailSection.vue'
import type { Skill, SkillTarget } from '@/stores/skills'
import type { SkillDetailSource } from '@/lib/ports/library'
import type { Group } from '@/stores/groups'
import { useToast } from '@/composables/useToast'
import { applyMermaidFence, vMermaid } from '@/lib/mermaid'
import { vCopyCode } from '@/lib/copyCode'
import {
  SKILL_TEMPLATE, normalizeFrontmatter, parseFrontmatter, setFrontmatterField, validateFrontmatter,
} from '@/lib/skillRows'

const props = defineProps<{
  /** Where the skill and its files are read and saved. */
  source: SkillDetailSource
  /** null = a new, unsaved skill. */
  skillId: string | null
  /** The store's row of the skill (meta line); null for a draft. */
  skill: Skill | null
  /** The skill's groups, for the meta line. */
  groups: Group[]
  applying: boolean
  /** Some re-apply is running (this skill's or all). */
  reapplyBusy: boolean
  /** This skill's re-apply is running. */
  reapplying: boolean
  deleting: boolean
}>()

const emit = defineEmits<{
  saved: [skill: Skill, created: boolean]
  /** The skill could not be loaded (deleted elsewhere). */
  missing: []
  applyAll: []
  reapply: []
  export: []
  delete: []
}>()

const { t } = useI18n()
const { toast } = useToast()

const isNew = computed(() => props.skillId === null)

const content = ref(SKILL_TEMPLATE)
/** Content as last loaded/saved — `dirty` compares against it. */
const original = ref(SKILL_TEMPLATE)
/** The skill as last loaded or saved (its folder, for the extra files). */
const loaded = ref<Skill | null>(null)
const loading = ref(false)
const saving = ref(false)
// CodeMirror is a heavy chunk: load the editor only once the markdown is
// actually edited (edit / split), never for a preview-only look.
const SkillEditor = defineAsyncComponent(() => import('@/components/SkillEditor.vue'))
const editorRef = ref<{ insertTemplate: () => void } | null>(null)

const dirty = computed(() => content.value !== original.value)
const fm = computed(() => parseFrontmatter(content.value))
const validation = computed(() => validateFrontmatter(content.value))
const validationText = computed(() =>
  validation.value ? t(`skills.editor.${validation.value.key}`, validation.value.params ?? {}) : '',
)
const canSave = computed(() => dirty.value && !saving.value && !loading.value && !validation.value)

const targetOptions = computed(() => [
  { value: 'both', label: t('skills.editor.targetBoth') },
  { value: 'claude', label: t('skills.editor.targetClaude') },
  { value: 'codex', label: t('skills.editor.targetCodex') },
])
const targetLabel = computed(
  () => targetOptions.value.find((o) => o.value === (fm.value.target || 'both'))?.label ?? fm.value.target,
)

// ── Metadata fields ─────────────────────────────────────────────────────────
// Local drafts: the frontmatter stores trimmed values, so binding the inputs to
// the parsed values directly would eat a space while it is being typed.
const nameDraft = ref('')
const descriptionDraft = ref('')

watch(fm, (v) => {
  if (v.name !== nameDraft.value.trim()) nameDraft.value = v.name
  if (v.description !== descriptionDraft.value.trim()) descriptionDraft.value = v.description
}, { immediate: true })

function setField(key: 'name' | 'description', value: string) {
  if (key === 'name') nameDraft.value = value
  else descriptionDraft.value = value
  content.value = setFrontmatterField(content.value, key, value.trim())
}

function setTarget(value: string) {
  content.value = setFrontmatterField(content.value, 'target', value as SkillTarget)
}

// ── Preview ─────────────────────────────────────────────────────────────────

type ViewMode = 'edit' | 'split' | 'preview'
const VIEW_KEY = 'devdy.skills.view'
const viewMode = ref<ViewMode>(readViewMode())
// Latched: once mounted the editor stays (v-show) so its undo history survives.
const editorWanted = ref(viewMode.value !== 'preview')
watch(viewMode, (m) => {
  if (m !== 'preview') editorWanted.value = true
})
const viewModes = computed(() => [
  { value: 'edit' as const, label: t('skills.editor.markdown'), icon: Pencil },
  { value: 'split' as const, label: t('skills.detail.split'), icon: Columns2 },
  { value: 'preview' as const, label: t('skills.editor.preview'), icon: Eye },
])

function readViewMode(): ViewMode {
  try {
    const v = localStorage.getItem(VIEW_KEY)
    return v === 'split' || v === 'preview' ? v : 'edit'
  } catch {
    return 'edit'
  }
}

function setViewMode(v: ViewMode) {
  viewMode.value = v
  try {
    localStorage.setItem(VIEW_KEY, v)
  } catch {
    /* storage unavailable */
  }
}

const previewHtml = ref('')
let previewSeq = 0
async function updatePreview(md: string) {
  const seq = ++previewSeq
  let html: string
  try {
    const MarkdownIt = (await import('markdown-it')).default
    const mdi = new MarkdownIt({ html: false, linkify: true, typographer: true })
    applyMermaidFence(mdi)
    html = mdi.render(md)
  } catch {
    html = `<pre>${md.replace(/[&<>]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;' })[c] ?? c)}</pre>`
  }
  if (seq === previewSeq) previewHtml.value = html
}

// Only render while a preview is on screen.
watch([content, viewMode], ([md, mode]) => {
  if (mode !== 'edit') void updatePreview(md)
}, { immediate: true })

// ── Extra files ─────────────────────────────────────────────────────────────

const SKILL_MD = 'SKILL.md'

const files = ref<string[]>([])
const activeFile = ref(SKILL_MD)
const fileText = ref<string | null>(null)
/** Why `fileText` is null: a message key, or '' while loading. */
const fileIssue = ref('')

async function loadFiles() {
  const skill = loaded.value
  if (!skill) {
    files.value = []
    return
  }
  let out: string[] = []
  try {
    out = await props.source.listFiles(skill)
  } catch {
    /* outside the readable scope or gone: show SKILL.md only */
  }
  files.value = out
  if (activeFile.value !== SKILL_MD && !out.includes(activeFile.value)) activeFile.value = SKILL_MD
}

let fileSeq = 0
watch(activeFile, async (path) => {
  const seq = ++fileSeq
  fileText.value = null
  fileIssue.value = ''
  const skill = loaded.value
  if (path === SKILL_MD || !skill) return
  let read
  try {
    read = await props.source.readFile(skill, path)
  } catch {
    read = { issue: 'skills.detail.fileUnreadable' }
  }
  if (seq !== fileSeq) return
  if ('text' in read) fileText.value = read.text
  else fileIssue.value = read.issue
})

// ── Load / save ─────────────────────────────────────────────────────────────

onMounted(async () => {
  if (!props.skillId) return
  loading.value = true
  try {
    const sc = await props.source.getSkill(props.skillId)
    content.value = sc.content
    original.value = sc.content
    loaded.value = sc.skill
    void loadFiles()
  } catch (e) {
    toast.error(String(e))
    emit('missing')
  } finally {
    loading.value = false
  }
})

async function save() {
  if (!canSave.value) return
  // Auto-normalize multi-line frontmatter values before saving so the written
  // SKILL.md is always valid YAML; validation already blocks what can't be fixed.
  const norm = normalizeFrontmatter(content.value)
  if (norm.error) return
  if (norm.changed) content.value = norm.content
  if (validateFrontmatter(content.value)) return

  const meta = parseFrontmatter(content.value)
  const payload = {
    name: meta.name,
    description: meta.description,
    target: (meta.target || 'both') as SkillTarget,
    content: content.value,
  }
  saving.value = true
  try {
    const saved = props.skillId
      ? await props.source.updateSkill({ id: props.skillId, ...payload })
      : await props.source.createSkill(payload)
    original.value = payload.content
    // A rename moves the folder.
    const before = loaded.value
    loaded.value = saved
    if (!before || saved.source_path !== before.source_path || saved.name !== before.name) void loadFiles()
    toast.success(t('skills.editor.toastSaved'))
    emit('saved', saved, !props.skillId)
  } catch (e) {
    toast.error(String(e))
  } finally {
    saving.value = false
  }
}

function onKeydown(e: KeyboardEvent) {
  if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 's') {
    e.preventDefault()
    void save()
  }
}

function insertTemplate() {
  activeFile.value = SKILL_MD
  // Not loaded yet (preview only): set the text; the editor opens on it.
  if (editorRef.value) editorRef.value.insertTemplate()
  else content.value = SKILL_TEMPLATE
}

/** The folder can be shown (the desktop, once the skill is saved). */
const canOpenFolder = computed(() => !!props.source.openFolder && !!loaded.value?.source_path)

async function openFolder() {
  if (!props.skillId || !props.source.openFolder) return
  try {
    await props.source.openFolder(props.skillId)
  } catch (e) {
    toast.error(String(e))
  }
}

function formatDate(iso: string) {
  return new Date(iso).toLocaleDateString('en-US', { month: 'short', day: 'numeric', year: 'numeric' })
}

defineExpose({ dirty, save })
</script>

<template>
  <section class="flex min-w-0 flex-1 flex-col" @keydown="onKeydown">
    <DetailHeader :title="fm.name" :placeholder="t('skills.detail.untitled')">
      <template #meta>
        <template v-if="isNew">{{ t('skills.detail.newDraft') }}</template>
        <template v-else>
          <span>{{ targetLabel }}</span>
          <template v-if="skill"> · {{ t('skills.detail.updated', { date: formatDate(skill.updated_at) }) }}</template>
          <template v-if="groups.length"> · {{ groups.map((g) => g.name).join(', ') }}</template>
        </template>
      </template>
      <template #actions>
        <Button size="sm" :disabled="!canSave" :title="t('skills.editor.save')" @click="save">
          {{ saving ? t('skills.editor.saving') : t('common.save') }}
        </Button>
        <DropdownMenu align="right">
          <template #trigger>
            <Button variant="outline" size="icon" :title="t('skills.detail.more')" :aria-label="t('skills.detail.more')">
              <MoreHorizontal class="h-3.5 w-3.5" :stroke-width="1.75" />
            </Button>
          </template>
          <DropdownItem :disabled="loading" @click="insertTemplate">
            <LayoutTemplate class="h-3.5 w-3.5" :stroke-width="1.75" />
            {{ t('skills.editor.insertTemplate') }}
          </DropdownItem>
          <template v-if="!isNew">
            <DropdownItem v-if="canOpenFolder" @click="openFolder">
              <FolderOpen class="h-3.5 w-3.5" :stroke-width="1.75" />
              {{ t('skills.editor.openInFinder') }}
            </DropdownItem>
            <DropdownSeparator />
            <DropdownItem :disabled="applying" @click="emit('applyAll')">
              <FolderCheck class="h-3.5 w-3.5" :stroke-width="1.75" />
              {{ t('skills.list.applyToAll') }}
            </DropdownItem>
            <DropdownItem :disabled="reapplyBusy" @click="emit('reapply')">
              <RefreshCw class="h-3.5 w-3.5" :stroke-width="1.75" :class="{ 'animate-spin': reapplying }" />
              {{ t('skills.list.reapply') }}
            </DropdownItem>
            <DropdownItem @click="emit('export')">
              <Download class="h-3.5 w-3.5" :stroke-width="1.75" />
              {{ t('skills.list.exportZip') }}
            </DropdownItem>
            <DropdownSeparator />
            <DropdownItem variant="destructive" :disabled="deleting" @click="emit('delete')">
              <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" />
              {{ t('common.delete') }}
            </DropdownItem>
          </template>
        </DropdownMenu>
      </template>
    </DetailHeader>

    <div v-if="loading" class="flex flex-1 items-center justify-center text-sm text-muted-foreground">
      {{ t('common.loading') }}
    </div>

    <template v-else>
      <div class="shrink-0 px-5">
        <DetailSection :title="t('skills.detail.details')" :hint="t('skills.detail.detailsHint')">
          <div class="grid grid-cols-[minmax(0,1fr)_8rem] gap-3">
            <label class="block space-y-1">
              <span class="text-meta font-medium text-muted-foreground">{{ t('skills.detail.name') }}</span>
              <Input
                :model-value="nameDraft"
                class="font-mono"
                placeholder="my-skill"
                @update:model-value="(v: string) => setField('name', v)"
              />
            </label>
            <label class="block space-y-1">
              <span class="text-meta font-medium text-muted-foreground">{{ t('skills.editor.target') }}</span>
              <AppSelect :model-value="fm.target || 'both'" :options="targetOptions" @update:model-value="setTarget" />
            </label>
            <label class="col-span-2 block space-y-1">
              <span class="text-meta font-medium text-muted-foreground">{{ t('skills.detail.description') }}</span>
              <Input
                :model-value="descriptionDraft"
                :placeholder="t('skills.detail.descriptionPlaceholder')"
                @update:model-value="(v: string) => setField('description', v)"
              />
            </label>
          </div>
        </DetailSection>
      </div>

      <!-- File tabs + view mode -->
      <div class="flex shrink-0 items-center gap-2 border-y border-border/60 bg-muted/30 px-3 py-1">
        <div class="flex min-w-0 flex-1 items-center gap-0.5 overflow-x-auto">
          <button
            v-for="path in [SKILL_MD, ...files]"
            :key="path"
            type="button"
            class="flex shrink-0 cursor-pointer items-center gap-1 rounded px-2 py-1 font-mono text-meta transition-colors"
            :class="activeFile === path
              ? 'bg-background text-foreground shadow-sm'
              : 'text-muted-foreground hover:text-foreground'"
            :title="path"
            @click="activeFile = path"
          >
            <FileText class="h-3 w-3 shrink-0" :stroke-width="1.75" />
            <span class="max-w-48 truncate">{{ path }}</span>
            <span v-if="path === SKILL_MD && dirty" class="h-1.5 w-1.5 rounded-full bg-primary" />
          </button>
        </div>
        <SegmentedControl
          v-if="activeFile === SKILL_MD" :model-value="viewMode"
          :options="viewModes"
          :stretch="false"
          icon-only
          @update:model-value="setViewMode"
        />
      </div>

      <Banner
        v-if="validation && activeFile === SKILL_MD"
        tone="warning"
        :icon="AlertCircle"
        class="shrink-0 rounded-none border-x-0 border-t-0 px-3 text-xs"
      >
        <p class="truncate" :title="validationText">{{ validationText }}</p>
      </Banner>

      <!-- SKILL.md: kept mounted while another file is shown so its undo history survives. -->
      <div v-show="activeFile === SKILL_MD" class="flex min-h-0 flex-1">
        <div
          v-show="viewMode !== 'preview'"
          class="flex min-w-0 flex-1 flex-col overflow-hidden"
          :class="viewMode === 'split' && 'border-r border-border/60'"
        >
          <SkillEditor
            v-if="editorWanted"
            ref="editorRef"
            v-model="content"
            :is-dark="true"
            :template="SKILL_TEMPLATE"
            class="flex-1"
          />
        </div>
        <div v-if="viewMode !== 'edit'" class="min-w-0 flex-1 overflow-auto p-5">
          <div
            v-mermaid
            v-copy-code
            class="text-sm leading-relaxed
              [&_h1]:text-lg [&_h1]:font-bold [&_h1]:mb-3 [&_h1]:mt-0
              [&_h2]:text-base [&_h2]:font-semibold [&_h2]:mb-2 [&_h2]:mt-4
              [&_h3]:text-sm [&_h3]:font-semibold [&_h3]:mb-1.5 [&_h3]:mt-3
              [&_p]:mb-3 [&_p]:text-foreground/90
              [&_ul]:list-disc [&_ul]:pl-5 [&_ul]:mb-3
              [&_ol]:list-decimal [&_ol]:pl-5 [&_ol]:mb-3
              [&_li]:mb-1
              [&_code]:font-mono [&_code]:bg-muted [&_code]:px-1 [&_code]:rounded [&_code]:text-xs [&_code]:text-foreground/80
              [&_pre]:bg-muted [&_pre]:p-3 [&_pre]:rounded-md [&_pre]:overflow-auto [&_pre]:mb-3 [&_pre]:border [&_pre]:border-border/50
              [&_blockquote]:border-l-2 [&_blockquote]:border-primary/40 [&_blockquote]:pl-4 [&_blockquote]:text-muted-foreground [&_blockquote]:mb-3
              [&_hr]:border-border/60 [&_hr]:my-4
              [&_a]:text-primary [&_a]:underline [&_a]:underline-offset-2
              [&_strong]:font-semibold"
            v-html="previewHtml"
          />
        </div>
      </div>

      <!-- Any other file: read-only. -->
      <div v-if="activeFile !== SKILL_MD" class="flex min-h-0 flex-1 flex-col">
        <div class="flex shrink-0 items-center gap-2 border-b border-border/40 px-3 py-1.5 text-meta text-muted-foreground">
          <Badge tone="neutral" size="xs">{{ t('skills.detail.readOnly') }}</Badge>
          <span class="min-w-0 flex-1 truncate">{{ t('skills.detail.readOnlyHint') }}</span>
          <Button v-if="canOpenFolder" variant="outline" size="xs" @click="openFolder">
            <FolderOpen class="h-3 w-3" :stroke-width="1.75" />
            {{ t('skills.editor.openInFinder') }}
          </Button>
        </div>
        <pre
          v-if="fileText !== null"
          class="min-h-0 flex-1 overflow-auto whitespace-pre-wrap break-words p-4 font-mono text-xs leading-relaxed text-foreground/90"
        >{{ fileText }}</pre>
        <p v-else class="p-4 text-xs text-muted-foreground">
          {{ fileIssue ? t(fileIssue) : t('common.loading') }}
        </p>
      </div>
    </template>
  </section>
</template>
