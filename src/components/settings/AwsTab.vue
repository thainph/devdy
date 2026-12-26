<script setup lang="ts">
// Settings → AWS accounts (profile/SSO only).
import { computed, onMounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { ShieldAlert, Cloud, Trash2, Pencil, LogIn } from 'lucide-vue-next'
import { Banner, Button, Input, Card } from '@/components/ui'
import AwsProfileBulkAdd from '@/components/AwsProfileBulkAdd.vue'
import AwsProfilePicker from '@/components/AwsProfilePicker.vue'
import { useConfirm } from '@/composables/useConfirm'
import { useToast } from '@/composables/useToast'
import { useAwsAccountsStore, isSsoLoginRequired, type AwsAccountPayload, type AwsProfileInfo, type AwsValidation } from '@/stores/awsAccounts'

const { t } = useI18n()
const { confirm } = useConfirm()
const { toast } = useToast()

// --- AWS accounts (profile/SSO only) ---
const awsStore = useAwsAccountsStore()
const awsEditLabel = ref<Record<string, string>>({})
const awsEditRegion = ref<Record<string, string>>({})
const awsEditProfileName = ref<Record<string, string>>({})
const awsEditTags = ref<Record<string, string>>({})
const awsEditing = ref<string | null>(null)
const awsValidations = ref<Record<string, AwsValidation>>({})
const awsAccountError = ref<Record<string, string>>({})
const awsBusyAccount = ref<string | null>(null)
// Accounts whose last validation failed because their SSO token needs refreshing.
const awsSsoLoginNeeded = ref<Record<string, boolean>>({})
const awsSsoLoggingIn = ref<string | null>(null) // account whose browser SSO flow is open

// Local ~/.aws profiles available to add, one click each.
const awsProfiles = ref<AwsProfileInfo[]>([])
const awsProfilesLoading = ref(false)
const awsProfilesError = ref<string | null>(null)

async function loadAwsProfiles() {
  awsProfilesLoading.value = true
  awsProfilesError.value = null
  try {
    awsProfiles.value = await awsStore.listProfiles()
  } catch (e) {
    awsProfilesError.value = String(e)
  } finally {
    awsProfilesLoading.value = false
  }
}

// Profiles not already linked (compared by profile name).
const addableAwsProfiles = computed(() => {
  const used = new Set(awsStore.accounts.map((a) => a.profile_name).filter(Boolean))
  return awsProfiles.value.filter((p) => !used.has(p.name))
})

// SSO login stays available on every SSO account so a token can be refreshed
// before it expires. Until ~/.aws profiles load, assume a profile may be SSO.
function awsCanSsoLogin(acc: { id: string; profile_name: string | null }): boolean {
  if (awsSsoLoginNeeded.value[acc.id]) return true
  if (!acc.profile_name) return false
  const p = awsProfiles.value.find((x) => x.name === acc.profile_name)
  return p ? p.isSso : true
}

function awsPayloadForEdit(id: string): AwsAccountPayload {
  return {
    label: awsEditLabel.value[id]?.trim() || '',
    region: awsEditRegion.value[id]?.trim() || 'ap-northeast-1',
    profileName: awsEditProfileName.value[id]?.trim(),
    tags: awsEditTags.value[id]?.trim(),
  }
}
function onAwsEditProfilePicked(id: string, p: AwsProfileInfo) {
  if (p.region) awsEditRegion.value[id] = p.region
  if (!awsEditLabel.value[id]?.trim()) awsEditLabel.value[id] = p.name
}

function startAwsEdit(acc: { id: string; label: string; region: string; profile_name: string | null; tags: string | null }) {
  awsEditing.value = acc.id
  awsEditLabel.value[acc.id] = acc.label
  awsEditRegion.value[acc.id] = acc.region
  awsEditProfileName.value[acc.id] = acc.profile_name ?? ''
  awsEditTags.value[acc.id] = acc.tags ?? ''
}

async function handleSaveAwsEdit(id: string) {
  awsBusyAccount.value = id
  awsAccountError.value[id] = ''
  try {
    await awsStore.update(id, awsPayloadForEdit(id))
    awsEditing.value = null
    toast.success(t('settings.github.accountUpdated'))
  } catch (e) {
    awsAccountError.value[id] = String(e)
  } finally {
    awsBusyAccount.value = null
  }
}

async function handleValidateAws(id: string) {
  awsBusyAccount.value = id
  awsAccountError.value[id] = ''
  awsSsoLoginNeeded.value[id] = false
  delete awsValidations.value[id]
  try {
    awsValidations.value[id] = await awsStore.validate(id)
  } catch (e) {
    // "Needs login" is a state (amber notice), not a hard error (red).
    if (isSsoLoginRequired(e)) {
      awsSsoLoginNeeded.value[id] = true
    } else {
      awsAccountError.value[id] = String(e)
    }
  } finally {
    awsBusyAccount.value = null
  }
}

async function handleAwsSsoLogin(id: string) {
  awsBusyAccount.value = id
  awsAccountError.value[id] = ''
  awsSsoLoggingIn.value = id
  try {
    await awsStore.ssoLogin(id)
    awsSsoLoggingIn.value = null
    awsSsoLoginNeeded.value[id] = false
    // Re-validate straight away so a successful login turns the row green.
    await handleValidateAws(id)
  } catch (e) {
    awsAccountError.value[id] = String(e)
  } finally {
    if (awsSsoLoggingIn.value === id) awsSsoLoggingIn.value = null
    if (awsBusyAccount.value === id) awsBusyAccount.value = null
  }
}

async function handleDeleteAwsAccount(id: string) {
  if (!(await confirm({
    title: t('settings.aws.deleteTitle'),
    message: t('settings.aws.deleteMessage'),
    confirmLabel: t('common.delete'),
  }))) return
  try {
    await awsStore.remove(id)
    toast.success(t('settings.github.accountDeleted'))
  } catch (e) {
    toast.error(String(e))
  }
}

onMounted(() => {
  loadAwsProfiles()
})
</script>

<template>
  <Card body-class="p-4 space-y-4">
    <template #header>
      <Cloud class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t('settings.aws.title') }}</span>
    </template>
      <p class="text-meta text-muted-foreground leading-relaxed">
        {{ t('settings.aws.intro') }}
      </p>

      <Banner :icon="ShieldAlert" class="leading-relaxed">
        <span class="text-muted-foreground">
          {{ t('settings.aws.isolationWarning') }}
        </span>
      </Banner>

      <!-- Account list -->
      <div v-if="awsStore.accounts.length" class="space-y-2">
        <div
          v-for="acc in awsStore.accounts"
          :key="acc.id"
          class="border border-border rounded-md p-3 space-y-2"
        >
          <template v-if="awsEditing !== acc.id">
            <div class="flex items-center justify-between gap-2">
              <div class="min-w-0">
                <div class="text-sm font-medium truncate">{{ acc.label }}</div>
                <div class="text-meta text-muted-foreground break-words">
                  <!-- Profile name only when it differs from the label (usually identical). -->
                  <span v-if="acc.profile_name && acc.profile_name !== acc.label" class="font-mono">{{ acc.profile_name }} · </span>
                  <span>{{ acc.region }}</span>
                  <span v-if="acc.account_id"> · {{ acc.account_id }}</span>
                </div>
              </div>
              <div class="flex items-center gap-1 shrink-0">
                <Button
                  variant="outline"
                  size="xs"
                  :disabled="awsBusyAccount === acc.id"
                  @click="handleValidateAws(acc.id)"
                >
                  {{ awsBusyAccount === acc.id ? '…' : t('settings.aws.validate') }}
                </Button>
                <Button
                  v-if="awsCanSsoLogin(acc)"
                  variant="outline"
                  size="xs"
                  :disabled="awsBusyAccount === acc.id"
                  @click="handleAwsSsoLogin(acc.id)"
                >
                  <LogIn class="h-3 w-3" :stroke-width="1.75" />
                  {{ t('settings.aws.ssoLogin') }}
                </Button>
                <Button
                  variant="ghost"
                  size="icon-sm"
                  :title="t('common.edit')"
                  :aria-label="t('common.edit')"
                  @click="startAwsEdit(acc)"
                >
                  <Pencil class="h-3.5 w-3.5" :stroke-width="1.75" />
                </Button>
                <Button
                  variant="destructive-ghost"
                  size="icon-sm"
                  :title="t('common.delete')"
                  :aria-label="t('common.delete')"
                  @click="handleDeleteAwsAccount(acc.id)"
                >
                  <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" />
                </Button>
              </div>
            </div>
            <Banner
              v-if="awsValidations[acc.id]"
              tone="success"
            >
              <div class="font-medium text-success">{{ t('settings.aws.valid') }}</div>
              <p v-if="awsValidations[acc.id].account_id" class="text-muted-foreground mt-1 truncate">{{ awsValidations[acc.id].account_id }}</p>
              <p class="text-muted-foreground mt-1 truncate">{{ awsValidations[acc.id].arn }}</p>
            </Banner>
            <Banner
              v-if="awsSsoLoginNeeded[acc.id] || awsSsoLoggingIn === acc.id"
              tone="warning"
            >
              <span>{{ awsSsoLoggingIn === acc.id ? t('settings.aws.ssoLoggingIn') : t('settings.aws.ssoExpired') }}</span>
            </Banner>
          </template>

          <template v-else>
            <AwsProfilePicker
              v-model="awsEditProfileName[acc.id]"
              @picked="onAwsEditProfilePicked(acc.id, $event)"
            />
            <Input v-model="awsEditLabel[acc.id]" size="sm" :placeholder="t('settings.aws.labelPlaceholder')" />
            <Input v-model="awsEditRegion[acc.id]" size="sm" :placeholder="t('settings.aws.regionPlaceholder')" class="font-mono" />
            <Input v-model="awsEditTags[acc.id]" size="sm" :placeholder="t('settings.aws.tagsPlaceholder')" />
            <div class="flex items-center gap-2">
              <Button
                :disabled="!awsEditLabel[acc.id]?.trim() || awsBusyAccount === acc.id"
                @click="handleSaveAwsEdit(acc.id)"
              >
                {{ awsBusyAccount === acc.id ? t('settings.aws.saving') : t('common.save') }}
              </Button>
              <Button variant="outline" @click="awsEditing = null">{{ t('common.cancel') }}</Button>
            </div>
          </template>

          <p v-if="awsAccountError[acc.id]" class="text-meta text-destructive">{{ awsAccountError[acc.id] }}</p>
        </div>
      </div>

      <!-- Add accounts: pick any number of local ~/.aws profiles -->
      <AwsProfileBulkAdd
        :profiles="addableAwsProfiles"
        :loading="awsProfilesLoading"
        :load-error="awsProfilesError"
        @refresh="loadAwsProfiles"
      />
  </Card>
</template>
