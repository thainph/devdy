<script setup lang="ts">
// "Fetch Issue / PR" (the History header's split-button menu): a panel
// anchored under the head, over the rows (the rail clips overflow). Shared by
// the desktop RunView and the Remote Control web RunPane; the parent owns the
// state and the fetch. Closes on outside click and ✕ / Esc (emits `close`).
import { ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { onClickOutside } from '@vueuse/core'
import { Bug, GitPullRequest, X } from 'lucide-vue-next'
import { Button, Input } from '@/components/ui'

defineProps<{
  /** The project has no repos to fetch from. */
  noRepos: boolean
  refInput: string
  linkedIssue: string
  error: string | null
  /** What the URL was understood to mean. */
  detected: { kind: 'issue' | 'pr'; number: number; repoName: string } | null
  /** The PR names no linked issue: ask for one. */
  needsLinkedIssue: boolean
  fetching: boolean
}>()

const emit = defineEmits<{
  'update:refInput': [value: string]
  'update:linkedIssue': [value: string]
  fetch: []
  submitLinked: []
  close: []
}>()

const { t } = useI18n()
const panelEl = ref<HTMLElement | null>(null)
onClickOutside(panelEl, () => emit('close'))
</script>

<template>
  <div
    ref="panelEl"
    class="absolute left-2.5 right-2.5 top-full z-30 mt-1 space-y-3 rounded-md border border-border bg-popover p-3 shadow-lg shadow-black/20"
    role="dialog"
    :aria-label="t('run.fetchIssuePr')"
    @keydown.esc.stop="emit('close')"
  >
    <div class="flex items-center justify-between gap-2">
      <p class="text-meta font-medium text-foreground/80">{{ t('run.fetchIssuePr') }}</p>
      <Button
        variant="ghost"
        size="icon-xs"
        :title="t('common.close')"
        :aria-label="t('common.close')"
        @click="emit('close')"
      >
        <X class="h-3 w-3" :stroke-width="2" />
      </Button>
    </div>

    <div v-if="noRepos" class="text-2xs text-warning/80 leading-relaxed">
      {{ t('run.noReposConfigured') }}
    </div>

    <!-- The URL is the whole form: it names the repo, the kind and the
         number, so there is nothing left to pick by hand. -->
    <div>
      <Input
        :model-value="refInput"
        @update:model-value="(v: string | number) => emit('update:refInput', String(v))"
        :placeholder="t('run.refPlaceholder')"
        @keyup.enter="emit('fetch')"
      />
      <p v-if="error" class="mt-1 text-2xs text-destructive">{{ error }}</p>
    </div>

    <!-- Echo back what the URL was understood to mean. -->
    <div
      v-if="detected"
      class="flex items-center gap-1.5 px-2 py-1 text-meta rounded-md bg-muted text-muted-foreground"
    >
      <component
        :is="detected.kind === 'pr' ? GitPullRequest : Bug"
        class="h-3 w-3 shrink-0"
        :stroke-width="1.75"
      />
      <span class="truncate">
        {{ detected.kind === 'pr' ? t('run.labelPr') : t('run.issue') }}
        #{{ detected.number }} · {{ detected.repoName }}
      </span>
    </div>

    <Button
      v-if="!needsLinkedIssue"
      variant="outline"
      class="w-full"
      :disabled="fetching || !detected"
      @click="emit('fetch')"
    >
      {{ fetching
        ? t('run.fetching')
        : detected?.kind === 'pr' ? t('run.fetchPr')
        : detected?.kind === 'issue' ? t('run.fetchIssue')
        : t('run.fetchIssuePr') }}
    </Button>

    <!-- Linked issue prompt (shown when PR body has no Fixes/Closes/Resolves #N) -->
    <div v-if="needsLinkedIssue" class="space-y-2">
      <Input
        :model-value="linkedIssue"
        @update:model-value="(v: string | number) => emit('update:linkedIssue', String(v))"
        :placeholder="t('run.linkedIssuePlaceholder')"
        @keyup.enter="emit('submitLinked')"
      />
      <Button
        variant="outline"
        class="w-full"
        :disabled="fetching || !linkedIssue"
        @click="emit('submitLinked')"
      >
        {{ fetching ? t('run.fetching') : t('run.fetchWithLinkedIssue') }}
      </Button>
    </div>
  </div>
</template>
