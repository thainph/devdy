<script setup lang="ts">
import { inject, toRefs, onMounted } from 'vue'
import { viewerKey } from '../context'
import type { RendererProps } from '../RendererProps'
defineProps<RendererProps>()
defineEmits<{ unsupported: [reason: string] }>()
const { t, csvRows, csvColumnCount, fontSize } = toRefs(inject(viewerKey)!)
const injectReady = inject(viewerKey)!.rendererReady
onMounted(injectReady)
</script>
<template>
      <!-- Rendered CSV / TSV table -->
      <div
        class="p-4 overflow-auto"
      >
        <p v-if="!csvRows.length" class="text-xs text-foreground/50">
          {{ t('files.viewer.csvEmpty') }}
        </p>
        <table
          v-else
          class="border-collapse font-mono text-foreground/90"
          :style="{ fontSize: fontSize + 'px' }"
        >
          <thead>
            <tr>
              <th
                class="sticky top-0 z-[1] select-none text-right tabular-nums w-12 px-2 py-1 border border-border bg-card text-foreground/30"
              ></th>
              <th
                v-for="col in csvColumnCount"
                :key="col"
                class="sticky top-0 z-[1] text-left font-semibold px-3 py-1 border border-border bg-muted/50 text-foreground whitespace-pre"
              >{{ csvRows[0][col - 1] ?? '' }}</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="(r, ri) in csvRows.slice(1)" :key="ri" class="even:bg-muted/20">
              <td
                class="select-none text-right tabular-nums px-2 py-1 border border-border bg-card text-foreground/30"
              >{{ ri + 1 }}</td>
              <td
                v-for="col in csvColumnCount"
                :key="col"
                class="px-3 py-1 border border-border whitespace-pre align-top"
              >{{ r[col - 1] ?? '' }}</td>
            </tr>
          </tbody>
        </table>
      </div>
</template>
