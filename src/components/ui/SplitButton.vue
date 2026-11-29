<script setup lang="ts">
// A primary action joined to a ▾ that opens its other options:
//
//   [+ New session | ▾]
//
// The default slot is the action's content (icon + label, emits `click`); the
// `#menu` slot holds the dropdown rows (DropdownItem / DropdownSeparator /
// ListMenuLabel). `disabled` only disables the action — the menu stays usable.
// The joined edges are squared in every theme by `.ui-split` in base.css.
import { ChevronDown } from 'lucide-vue-next'
import Button from './Button.vue'
import DropdownMenu from './DropdownMenu.vue'

defineProps<{
  disabled?: boolean
  /** Tooltip of the action. */
  title?: string
  /** Tooltip + aria-label of the ▾. */
  menuLabel: string
}>()

const emit = defineEmits<{ click: [] }>()
</script>

<template>
  <div class="ui-split inline-flex shrink-0 items-stretch">
    <Button size="sm" class="pl-2.5 pr-2.5" :disabled="disabled" :title="title" @click="emit('click')">
      <slot />
    </Button>
    <DropdownMenu align="right" class="ui-split-menu">
      <template #trigger="{ open }">
        <Button size="sm" class="w-7 px-0" :title="menuLabel" :aria-label="menuLabel" :aria-expanded="open">
          <ChevronDown class="h-3.5 w-3.5 transition-transform" :class="open && 'rotate-180'" :stroke-width="2" />
        </Button>
      </template>
      <slot name="menu" />
    </DropdownMenu>
  </div>
</template>
