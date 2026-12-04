<script setup lang="ts">
// The Projects page's search found nothing (desktop and Remote Control web
// layout): say so, with a way to clear the search.
import { useI18n } from 'vue-i18n'
import { SearchX } from 'lucide-vue-next'

const emit = defineEmits<{ clear: [] }>()

const { t } = useI18n()
</script>

<template>
  <div class="flex items-center gap-2 rounded-lg border border-dashed border-border/60 px-3 py-3 text-xs text-muted-foreground">
    <SearchX class="h-4 w-4 shrink-0" :stroke-width="1.75" />
    <span>{{ t('projects.noMatch') }}</span>
    <span class="text-subtle-foreground">·</span>
    <button type="button" class="font-medium text-primary hover:underline cursor-pointer" @click="emit('clear')">
      {{ t('projects.clearSearch') }}
    </button>
  </div>
</template>
