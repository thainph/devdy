<script setup lang="ts">
// "Add from ~/.aws profiles": tick any number of local profiles and add them in
// one go. Profiles are grouped by SSO session; each expired session opens one
// browser login, then the rest of its group is added (see lib/awsBulkAdd.ts).
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Plus, RefreshCw } from 'lucide-vue-next'
import { Badge, Banner, Button, Checkbox } from '@/components/ui'
import { useAwsAccountsStore, isSsoLoginRequired, type AwsProfileInfo } from '@/stores/awsAccounts'
import { groupBySsoSession, runBulkAdd, type BulkStatus } from '@/lib/awsBulkAdd'
import { useToast } from '@/composables/useToast'

const props = defineProps<{
  /** Profiles not added yet. */
  profiles: AwsProfileInfo[]
  loading: boolean
  loadError: string | null
}>()
const emit = defineEmits<{ refresh: [] }>()

const { t } = useI18n()
const awsStore = useAwsAccountsStore()
const { toast } = useToast()

const selected = ref(new Set<string>())
const status = ref<Record<string, BulkStatus>>({})
const errors = ref<Record<string, string>>({})
const running = ref(false)
const loginSession = ref<string | null>(null)
const summary = ref<{ added: number; failed: number } | null>(null)
// Rows stay put while a run adds accounts (each add refreshes the parent's list).
const runRows = ref<AwsProfileInfo[] | null>(null)

const rows = computed(() => runRows.value ?? props.profiles)
const groups = computed(() =>
  groupBySsoSession(rows.value.map((p) => ({ ...p, ssoSession: p.isSso ? p.ssoSession : null }))),
)
const selectedCount = computed(() => rows.value.filter((p) => selected.value.has(p.name)).length)
const doneCount = computed(() => Object.values(status.value).filter((s) => s === 'added' || s === 'failed').length)
const runTotal = computed(() => Object.keys(status.value).length)

// Drop selections of profiles that left the list (added elsewhere, refreshed).
watch(
  () => props.profiles,
  (list) => {
    if (running.value) return
    const names = new Set(list.map((p) => p.name))
    selected.value = new Set([...selected.value].filter((n) => names.has(n)))
  },
)

function tri(names: string[]): boolean | 'mixed' {
  const n = names.filter((x) => selected.value.has(x)).length
  return n === 0 ? false : n === names.length ? true : 'mixed'
}
function setMany(names: string[], on: boolean) {
  const next = new Set(selected.value)
  for (const n of names) {
    if (on) next.add(n)
    else next.delete(n)
  }
  selected.value = next
  summary.value = null
}

function caption(p: AwsProfileInfo): string {
  const parts: string[] = []
  if (p.isSso) {
    parts.push(p.ssoRoleName ?? 'SSO')
    if (p.ssoAccountId) parts.push(p.ssoAccountId)
  } else {
    parts.push(t('settings.aws.profileNonSso'))
  }
  if (p.region) parts.push(p.region)
  return parts.join(' · ')
}

const STATUS_TONE: Record<BulkStatus, 'neutral' | 'warning' | 'running' | 'success' | 'error'> = {
  queued: 'neutral',
  login: 'warning',
  adding: 'running',
  added: 'success',
  failed: 'error',
}

async function addSelected() {
  const picked = rows.value.filter((p) => selected.value.has(p.name))
  if (!picked.length || running.value) return
  running.value = true
  summary.value = null
  runRows.value = rows.value.slice()
  status.value = {}
  errors.value = {}
  const result = await runBulkAdd(
    picked.map((p) => ({ ...p, ssoSession: p.isSso ? p.ssoSession : null })),
    {
      add: async (p) => {
        await awsStore.create({ label: p.name, region: p.region ?? undefined, profileName: p.name })
      },
      ssoLogin: async (p) => {
        loginSession.value = p.ssoSession ?? p.name
        try {
          await awsStore.ssoLoginProfile(p.name)
        } finally {
          loginSession.value = null
        }
      },
      isSsoLoginRequired,
      onStatus: (name, s, error) => {
        status.value = { ...status.value, [name]: s }
        if (error) errors.value = { ...errors.value, [name]: error }
      },
    },
  )
  // Added rows leave the list; failed ones stay ticked for a one-click retry.
  selected.value = new Set(result.failed)
  const keep = new Set(result.failed)
  status.value = Object.fromEntries(Object.entries(status.value).filter(([n]) => keep.has(n)))
  runRows.value = null
  running.value = false
  summary.value = { added: result.added.length, failed: result.failed.length }
  if (result.added.length) toast.success(t('settings.aws.bulkAdded', { n: result.added.length }, result.added.length))
}
</script>

<template>
  <div class="border-t border-border/60 pt-3 space-y-2">
    <div class="flex items-center justify-between">
      <div class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.aws.addFromProfile') }}</div>
      <Button
        variant="ghost"
        size="icon-sm"
        :title="t('common.refresh')"
        :aria-label="t('common.refresh')"
        :disabled="loading || running"
        @click="emit('refresh')"
      >
        <RefreshCw class="h-3.5 w-3.5" :class="{ 'animate-spin': loading }" :stroke-width="1.75" />
      </Button>
    </div>

    <p v-if="loading && !rows.length" class="text-meta text-muted-foreground">{{ t('common.loading') }}</p>
    <p v-else-if="loadError" class="text-meta text-destructive">{{ loadError }}</p>
    <p v-else-if="!rows.length" class="text-meta text-muted-foreground">{{ t('settings.aws.profileAllAdded') }}</p>

    <template v-else>
      <div class="flex items-center justify-between gap-2 flex-wrap rounded-md border border-border bg-muted/40 px-2.5 py-1.5">
        <Checkbox
          :model-value="tri(rows.map((p) => p.name))"
          :disabled="running"
          @update:model-value="(v) => setMany(rows.map((p) => p.name), v)"
        >
          <span class="text-meta text-muted-foreground">
            {{ t('settings.aws.bulkSelected', { selected: selectedCount, total: rows.length }) }}
          </span>
        </Checkbox>
        <Button size="xs" :disabled="running || !selectedCount" @click="addSelected">
          <Plus class="h-3 w-3" :stroke-width="2" />
          {{ running
            ? t('settings.aws.bulkAdding', { done: doneCount, total: runTotal })
            : t('settings.aws.bulkAdd', { n: selectedCount }, selectedCount) }}
        </Button>
      </div>

      <Banner v-if="loginSession" tone="info">
        {{ t('settings.aws.bulkLoginOpen', { session: loginSession }) }}
      </Banner>
      <Banner v-else-if="summary && summary.failed" tone="warning">
        {{ t('settings.aws.bulkPartial', { added: summary.added, failed: summary.failed }) }}
      </Banner>

      <div v-for="g in groups" :key="g.session ?? '_static'" class="border border-border rounded-md overflow-hidden">
        <div class="flex items-center gap-2 bg-muted/40 px-2.5 py-1.5">
          <Checkbox
            :model-value="tri(g.profiles.map((p) => p.name))"
            :disabled="running"
            @update:model-value="(v) => setMany(g.profiles.map((p) => p.name), v)"
          >
            <span class="text-meta font-medium">
              {{ g.session ? t('settings.aws.bulkGroupSso', { session: g.session }) : t('settings.aws.bulkGroupStatic') }}
            </span>
            <span class="text-meta text-muted-foreground"> · {{ g.profiles.length }}</span>
          </Checkbox>
        </div>
        <div v-for="p in g.profiles" :key="p.name" class="border-t border-border px-2.5 py-1.5 space-y-1">
          <div class="flex items-center gap-2">
            <Checkbox
              class="min-w-0 flex-1"
              :model-value="selected.has(p.name)"
              :disabled="running"
              @update:model-value="(v) => setMany([p.name], v)"
            >
              <span class="block text-sm font-medium font-mono truncate">{{ p.name }}</span>
              <span class="block text-meta text-muted-foreground truncate">{{ caption(p) }}</span>
            </Checkbox>
            <Badge v-if="status[p.name]" :tone="STATUS_TONE[status[p.name]]" size="xs" class="shrink-0">
              {{ t(`settings.aws.bulkStatus.${status[p.name]}`) }}
            </Badge>
          </div>
          <p v-if="status[p.name] === 'failed' && errors[p.name]" class="text-meta text-destructive break-words pl-6">
            {{ errors[p.name] }}
          </p>
        </div>
      </div>
    </template>
  </div>
</template>
