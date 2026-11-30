<script setup lang="ts">
// Small status/label pill. `tone` covers the app's semantic colors; `neutral`
// is the default muted chip used for tags (engine, target, etc.).
import { computed, useAttrs } from 'vue'
import { cva, type VariantProps } from 'class-variance-authority'
import { cn } from '@/lib/utils'

defineOptions({ inheritAttrs: false })

// Solid-fill tones on the semantic tokens, each paired with its `-foreground`
// (AA in every theme, see themeContrast.test.mjs). `running` shares `primary`,
// the same mapping the skins use. One rule for every chip, app-wide.
const badge = cva(
  'ui-badge inline-flex items-center gap-1 rounded border font-semibold whitespace-nowrap',
  {
    variants: {
      tone: {
        neutral: 'bg-muted-foreground text-background border-muted-foreground',
        running: 'bg-primary text-primary-foreground border-primary',
        success: 'bg-success text-success-foreground border-success',
        error: 'bg-destructive text-destructive-foreground border-destructive',
        warning: 'bg-warning text-warning-foreground border-warning',
        info: 'bg-info text-info-foreground border-info',
        primary: 'bg-primary text-primary-foreground border-primary',
      },
      size: {
        xs: 'px-1.5 py-0.5 text-[10px]',
        sm: 'px-1.5 py-0.5 text-[10px]',
      },
    },
    defaultVariants: { tone: 'neutral', size: 'sm' },
  },
)

type BadgeVariants = VariantProps<typeof badge>

const props = withDefaults(defineProps<{
  tone?: BadgeVariants['tone']
  size?: BadgeVariants['size']
}>(), {})

const attrs = useAttrs()
const classes = computed(() => cn(`ui-badge-${props.tone ?? 'neutral'}`, badge({ tone: props.tone, size: props.size }), attrs.class as string | undefined))
</script>

<template>
  <span v-bind="{ ...attrs, class: undefined }" :class="classes">
    <slot />
  </span>
</template>
