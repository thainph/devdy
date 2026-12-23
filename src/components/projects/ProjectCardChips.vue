<script setup lang="ts">
// A project card's footer chips (lib/projectCards): default git / cloud accounts
// with "+N" more enabled, mapped servers toned by status. Shared by the Projects
// page card (ProjectCard) and the Remote Control phone's project list.
import { Cloud, CloudCog, CloudLightning, Github, Gitlab, HardDrive } from 'lucide-vue-next'
import { Badge } from '@/components/ui'
import type { ProjectCardChip, ProjectChipKind } from '@/lib/projectCards'

defineProps<{ chips: ProjectCardChip[] }>()

const ICONS: Record<ProjectChipKind, typeof Github> = {
  github: Github,
  gitlab: Gitlab,
  server: HardDrive,
  aws: Cloud,
  azure: CloudCog,
  cloudflare: CloudLightning,
}
</script>

<template>
  <div class="flex items-center gap-1.5 flex-wrap min-w-0">
    <template v-for="chip in chips" :key="chip.key">
      <!-- Servers past the first few, folded into one "+N". -->
      <Badge
        v-if="chip.kind === 'server-overflow'"
        tone="neutral"
        :title="chip.title"
      >
        <HardDrive class="h-2.5 w-2.5" :stroke-width="2" />
        +{{ chip.count }}
      </Badge>
      <Badge
        v-else
        :tone="chip.tone"
        :title="chip.title"
        class="max-w-[9rem]"
      >
        <component :is="ICONS[chip.kind]" class="h-2.5 w-2.5 shrink-0" :stroke-width="2" />
        <span class="truncate">{{ chip.label }}</span>
        <span v-if="chip.extra > 0" class="shrink-0 opacity-70">+{{ chip.extra }}</span>
      </Badge>
    </template>
  </div>
</template>
