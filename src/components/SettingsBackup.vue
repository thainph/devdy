<script setup lang="ts">
// Settings → Backup: export the whole Devdy configuration (settings, Skills/Rules
// library, MCP + VPS servers, account metadata, notes/todos, Slack threads, projects) into one file and import it
// on another machine. Secrets only travel when the user sets a password (sealed backend-side with
// Argon2id + XChaCha20-Poly1305). Import merges by name and never deletes local items.
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { open, save } from '@tauri-apps/plugin-dialog'
import { ArchiveRestore, ArrowDownToLine, Download, FileUp, KeyRound, Loader2, Upload } from 'lucide-vue-next'
import { Button, Card, Checkbox, Input, ToggleSwitch } from '@/components/ui'
import BackupContents from '@/components/BackupContents.vue'
import BackupImportReport from '@/components/BackupImportReport.vue'
import { useToast } from '@/composables/useToast'
import { invoke } from '@/lib/tauri'
import { carrySshKeysFrom } from '@/lib/deviceSync'
import { formatExportedAt, type BackupInfo, type ImportReport } from '@/lib/settingsBackup'

/** "Sync from another device" lives in Settings → Devices. */
const emit = defineEmits<{ openDevices: [] }>()

const MIN_PASSWORD = 8
const FILE_EXT = 'devdy-backup'

const { t } = useI18n()
const { toast } = useToast()

// ---- Export ----
const includeSecrets = ref(false)
/** Same machine-local choice as device sync: carry the user's own SSH key files of VPS servers. */
const carrySshKeys = ref(true)
invoke<{ device_sync_carry_ssh_keys?: string }>('get_settings')
  .then(s => (carrySshKeys.value = carrySshKeysFrom(s)))
  .catch(() => {})
function toggleCarrySshKeys() {
  carrySshKeys.value = !carrySshKeys.value
  invoke('update_setting', { key: 'device_sync.carry_ssh_keys', value: carrySshKeys.value ? 'true' : 'false' }).catch(() => {})
}
const exportPassword = ref('')
const exportPasswordConfirm = ref('')
const exporting = ref(false)

const exportError = computed(() => {
  if (!includeSecrets.value) return ''
  if (exportPassword.value.length < MIN_PASSWORD) return t('settings.backup.export.passwordTooShort', { n: MIN_PASSWORD })
  if (exportPassword.value !== exportPasswordConfirm.value) return t('settings.backup.export.passwordMismatch')
  return ''
})

async function runExport() {
  if (exporting.value || exportError.value) return
  const stamp = new Date().toISOString().slice(0, 10)
  const path = await save({
    defaultPath: `devdy-settings-${stamp}.${FILE_EXT}`,
    filters: [{ name: 'Devdy backup', extensions: [FILE_EXT] }],
  })
  if (!path) return
  exporting.value = true
  try {
    await invoke<BackupInfo>('export_settings_backup', {
      path,
      password: includeSecrets.value ? exportPassword.value : null,
      carrySshKeys: carrySshKeys.value,
    })
    exportPassword.value = ''
    exportPasswordConfirm.value = ''
    toast.success(t('settings.backup.export.done'))
  } catch (e) {
    toast.error(String(e))
  } finally {
    exporting.value = false
  }
}

// ---- Import ----
const importPath = ref<string | null>(null)
const importInfo = ref<BackupInfo | null>(null)
const importPassword = ref('')
const createMissingDirs = ref(true)
const importing = ref(false)
const report = ref<ImportReport | null>(null)

async function chooseFile() {
  const selected = await open({
    multiple: false,
    filters: [{ name: 'Devdy backup', extensions: [FILE_EXT, 'json'] }],
  })
  if (!selected || Array.isArray(selected)) return
  report.value = null
  importPassword.value = ''
  try {
    importInfo.value = await invoke<BackupInfo>('inspect_settings_backup', { path: selected })
    importPath.value = selected
  } catch (e) {
    importInfo.value = null
    importPath.value = null
    toast.error(String(e))
  }
}

async function runImport() {
  if (!importPath.value || importing.value) return
  importing.value = true
  try {
    report.value = await invoke<ImportReport>('import_settings_backup', {
      path: importPath.value,
      password: importInfo.value?.hasSecrets && importPassword.value ? importPassword.value : null,
      createMissingDirs: createMissingDirs.value,
    })
    importPassword.value = ''
    importInfo.value = null
    importPath.value = null
    toast.success(t('settings.backup.import.done'))
  } catch (e) {
    toast.error(String(e))
  } finally {
    importing.value = false
  }
}

function cancelImport() {
  importInfo.value = null
  importPath.value = null
  importPassword.value = ''
}
</script>

<template>
  <Card body-class="p-4 space-y-5">
    <template #header>
      <ArchiveRestore class="h-4 w-4 text-primary" :stroke-width="1.75" />
      <h3 class="text-sm font-semibold flex-1">{{ t('settings.backup.title') }}</h3>
    </template>

    <p class="text-meta text-muted-foreground">{{ t('settings.backup.help') }}</p>
    <p class="flex items-center gap-1.5 text-meta text-muted-foreground">
      <ArrowDownToLine class="h-3 w-3 shrink-0" :stroke-width="1.75" />
      <i18n-t keypath="settings.backup.syncInstead" tag="span">
        <template #link>
          <button type="button" class="text-primary hover:underline cursor-pointer" @click="emit('openDevices')">
            {{ t('deviceSync.open') }}
          </button>
        </template>
      </i18n-t>
    </p>

    <!-- Export -->
    <section class="space-y-3">
      <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">
        {{ t('settings.backup.export.title') }}
      </label>

      <div class="flex items-center justify-between gap-4 rounded-lg border border-border/60 bg-muted/20 px-3.5 py-3">
        <div class="min-w-0">
          <p class="text-sm font-medium text-foreground">{{ t('settings.backup.export.includeSecrets') }}</p>
          <p class="mt-0.5 text-meta text-muted-foreground">{{ t('settings.backup.export.includeSecretsHint') }}</p>
        </div>
        <ToggleSwitch
          size="md"
          :checked="includeSecrets"
          :label="t('settings.backup.export.includeSecrets')"
          @toggle="includeSecrets = !includeSecrets"
        />
      </div>

      <div v-if="includeSecrets" class="space-y-2">
        <div class="flex items-center justify-between gap-4 rounded-lg border border-border/60 bg-muted/20 px-3.5 py-3">
          <div class="min-w-0">
            <p class="text-sm font-medium text-foreground">{{ t('settings.backup.export.carrySshKeys') }}</p>
            <p class="mt-0.5 text-meta text-muted-foreground">{{ t('settings.backup.export.carrySshKeysHint') }}</p>
          </div>
          <ToggleSwitch
            size="md"
            :checked="carrySshKeys"
            :label="t('settings.backup.export.carrySshKeys')"
            @toggle="toggleCarrySshKeys"
          />
        </div>
        <Input
          v-model="exportPassword"
          type="password"
          autocomplete="new-password"
          :placeholder="t('settings.backup.export.password')"
        />
        <Input
          v-model="exportPasswordConfirm"
          type="password"
          autocomplete="new-password"
          :placeholder="t('settings.backup.export.passwordConfirm')"
        />
        <p class="flex items-start gap-1.5 text-meta text-warning">
          <KeyRound class="mt-px h-3 w-3 shrink-0" :stroke-width="1.75" />
          {{ t('settings.backup.export.passwordWarning') }}
        </p>
        <p v-if="exportError && exportPassword" class="text-meta text-destructive">{{ exportError }}</p>
      </div>
      <p v-else class="text-meta text-muted-foreground">{{ t('settings.backup.export.noSecretsHint') }}</p>

      <Button size="sm" :disabled="exporting || !!exportError" @click="runExport">
        <component :is="exporting ? Loader2 : Download" class="h-3.5 w-3.5" :class="{ 'animate-spin': exporting }" :stroke-width="1.75" />
        {{ t('settings.backup.export.button') }}
      </Button>
    </section>

    <div class="border-t border-border/60" />

    <!-- Import -->
    <section class="space-y-3">
      <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">
        {{ t('settings.backup.import.title') }}
      </label>
      <p class="text-meta text-muted-foreground">{{ t('settings.backup.import.help') }}</p>

      <Button v-if="!importInfo" variant="outline" size="sm" @click="chooseFile">
        <FileUp class="h-3.5 w-3.5" :stroke-width="1.75" />
        {{ t('settings.backup.import.choose') }}
      </Button>

      <div v-else class="space-y-3 rounded-lg border border-border/60 bg-muted/20 p-3">
        <div class="text-meta text-muted-foreground space-y-0.5">
          <div class="truncate font-mono" :title="importPath ?? ''">{{ importPath }}</div>
          <div>
            {{ t('settings.backup.import.exportedAt', { at: formatExportedAt(importInfo.exportedAt), version: importInfo.appVersion || '?' }) }}
          </div>
        </div>
        <BackupContents :info="importInfo" />

        <div v-if="importInfo.hasSecrets" class="space-y-1.5">
          <Input
            v-model="importPassword"
            type="password"
            autocomplete="off"
            :placeholder="t('settings.backup.import.password')"
          />
          <p class="text-meta text-muted-foreground">{{ t('settings.backup.import.passwordHint') }}</p>
        </div>
        <p v-else class="text-meta text-muted-foreground">{{ t('settings.backup.import.noSecrets') }}</p>

        <Checkbox v-if="importInfo.counts.projects" v-model="createMissingDirs">
          <span class="block text-xs">{{ t('settings.backup.import.createMissingDirs') }}</span>
          <span class="block text-meta text-muted-foreground">{{ t('settings.backup.import.createMissingDirsHint') }}</span>
        </Checkbox>

        <div class="flex items-center gap-2">
          <Button size="sm" :disabled="importing" @click="runImport">
            <component :is="importing ? Loader2 : Upload" class="h-3.5 w-3.5" :class="{ 'animate-spin': importing }" :stroke-width="1.75" />
            {{ t('settings.backup.import.button') }}
          </Button>
          <Button variant="ghost" size="sm" :disabled="importing" @click="cancelImport">
            {{ t('settings.backup.import.cancel') }}
          </Button>
        </div>
      </div>

      <!-- Result -->
      <BackupImportReport v-if="report" :report="report" />
    </section>
  </Card>
</template>
