<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { AlertTriangle, Check, ChevronDown, Copy, FolderOpen, Gamepad2, RotateCw } from 'lucide-vue-next'
import { useI18n } from 'vue-i18n'
import { invoke } from '@tauri-apps/api/core'
import { open as openFolderPicker } from '@tauri-apps/plugin-dialog'
import { mkdir } from '@tauri-apps/plugin-fs'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { Switch } from '@/components/ui/switch'
import DurationSettingInput from '@/components/DurationSettingInput.vue'
import { useQuestsStore } from '@/stores/quests'
import AdvancedDisclosure from './AdvancedDisclosure.vue'
import SettingRow from './SettingRow.vue'
import SettingsSectionCard from './SettingsSectionCard.vue'
import SettingsStatusPanel from './SettingsStatusPanel.vue'
import { cn } from '@/lib/utils'
import { settingToneClass } from './settingTones'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu'

const { t } = useI18n()
const questsStore = useQuestsStore()
const activeSimulationClientFamily = computed(() => (
  questsStore.gameQuestMode === 'phoenix' ? 'phoenix' : 'electron'
))
const simulationClientVersions = computed(() => (
  questsStore.simulationClientVersions.filter(version => version.family === activeSimulationClientFamily.value)
))
const selectedSimulationClientVersion = computed(() =>
  simulationClientVersions.value.find(version => version.id === questsStore.simulationClientVersionId)
    ?? questsStore.resolveSimulationClientFamily(activeSimulationClientFamily.value),
)
const copied = ref(false)
const simulationDirectoryError = ref<string | null>(null)

async function copyPath() {
  simulationDirectoryError.value = null
  try {
    const path = await questsStore.initSimulationPath()
    await navigator.clipboard.writeText(path)
    copied.value = true
    setTimeout(() => { copied.value = false }, 2000)
  } catch {
    simulationDirectoryError.value = t('settings.simulation_directory_copy_error')
  }
}

async function selectSimulationDirectory() {
  simulationDirectoryError.value = null
  try {
    const currentPath = await questsStore.initSimulationPath()
    const selected = await openFolderPicker({
      directory: true,
      multiple: false,
      defaultPath: currentPath,
      title: t('settings.select_simulation_directory'),
    })
    if (typeof selected === 'string') {
      questsStore.setSimulationPath(selected)
    }
  } catch {
    simulationDirectoryError.value = t('settings.simulation_directory_select_error')
  }
}

async function resetSimulationDirectory() {
  simulationDirectoryError.value = null
  try {
    const path = await questsStore.resetSimulationPath()
    await mkdir(path, { recursive: true })
  } catch {
    simulationDirectoryError.value = t('settings.simulation_directory_reset_error')
  }
}

async function openSimulationDirectory() {
  simulationDirectoryError.value = null
  try {
    const path = await questsStore.initSimulationPath()

    // The static capability can create the default directory. Persisted custom
    // directories may not retain the picker scope after restart, but they can
    // still be opened when they already exist.
    try {
      await mkdir(path, { recursive: true })
    } catch {
      // Let the Rust command make the final existing-directory check.
    }

    await invoke('open_in_explorer', { path })
  } catch {
    simulationDirectoryError.value = t('settings.simulation_directory_open_error')
  }
}

// Validation is deferred until the input loses focus (@blur). The `Input`
// component uses `useVModel` in passive mode, which means it does NOT emit
// `update:modelValue` while typing — so a two-way binding would never capture
// the user's keystrokes. Instead we bind the display value one-way to the
// store and, on blur, read the raw value straight from the DOM and commit it
// to the store. The store's watcher then normalizes/persists it, and the
// one-way binding reflects the corrected value back.
function commitCheckpointMin(event: FocusEvent) {
  const raw = (event.target as HTMLInputElement).value
  questsStore.activityCheckpointMin = raw === '' ? Number.NaN : Number(raw)
}

function commitCheckpointMax(event: FocusEvent) {
  const raw = (event.target as HTMLInputElement).value
  questsStore.activityCheckpointMax = raw === '' ? Number.NaN : Number(raw)
}

function selectSimulationClientVersion(versionId: string) {
  try {
    questsStore.setSimulationClientVersionId(versionId)
  } catch {
    return
  }
}

onMounted(() => {
  questsStore.initSimulationPath().catch(() => {
    simulationDirectoryError.value = t('settings.simulation_directory_resolve_error')
  })
  if (questsStore.gameQuestMode === 'simulate' || questsStore.gameQuestMode === 'phoenix') {
    void questsStore.refreshSimulationClientProbe(activeSimulationClientFamily.value)
  }
})
</script>

<template>
  <SettingsSectionCard
    :title="t('settings.nav_quest_behavior')"
    :description="t('settings.quest_behavior_desc')"
    :icon="Gamepad2"
    tone="violet"
    content-class="space-y-6"
  >
      <div id="video-quest-settings" class="grid gap-3" data-settings-search :data-search-label="t('settings.video_task_settings')">
        <h3 class="text-sm font-medium leading-snug">{{ t('settings.video_task_settings') }}</h3>
        <SettingsStatusPanel v-if="questsStore.gameQuestMode === 'cdp'" tone="info" :icon="AlertTriangle">
          {{ t('settings.video_config_cdp_notice') }}
        </SettingsStatusPanel>
        <div class="ui-recess rounded-xl border border-border/60 px-4">
          <SettingRow
            :label="t('settings.completion_speed')"
            :description="t('settings.speed_hint')"
          >
            <div class="settings-range-control">
              <input
                type="range"
                v-model.number="questsStore.speedMultiplier"
                min="0.1"
                max="2.0"
                step="0.1"
                :disabled="questsStore.gameQuestMode === 'cdp'"
                :aria-label="t('settings.completion_speed')"
                class="accent-primary disabled:opacity-50"
              />
              <Badge variant="outline" class="settings-range-value" :class="settingToneClass.primary.badge">
                {{ questsStore.speedMultiplier }}x
              </Badge>
            </div>
          </SettingRow>

          <SettingRow
            :label="t('settings.request_interval')"
            :description="t('settings.interval_hint')"
          >
            <div class="settings-range-control">
              <input
                type="range"
                v-model.number="questsStore.heartbeatInterval"
                min="10"
                max="30"
                step="1"
                :disabled="questsStore.gameQuestMode === 'cdp'"
                :aria-label="t('settings.request_interval')"
                class="accent-primary disabled:opacity-50"
              />
              <Badge variant="outline" class="settings-range-value" :class="settingToneClass.primary.badge">
                {{ questsStore.heartbeatInterval }}s
              </Badge>
            </div>
          </SettingRow>
        </div>
      </div>

      <div class="grid gap-3">
        <h3 class="text-sm font-medium leading-snug">{{ t('settings.general_task_settings') }}</h3>
        <div class="ui-recess rounded-xl border border-border/60 px-4">
          <SettingRow
            :label="t('settings.game_polling_interval')"
            :description="t('settings.game_polling_hint')"
          >
            <div class="settings-range-control">
              <input
                type="range"
                v-model.number="questsStore.gamePollingInterval"
                min="30"
                max="300"
                step="1"
                :aria-label="t('settings.game_polling_interval')"
                class="accent-primary"
              />
              <Badge variant="outline" class="settings-range-value" :class="settingToneClass.violet.badge">
                {{ questsStore.gamePollingInterval }}s
              </Badge>
            </div>
          </SettingRow>
        </div>
      </div>

      <div class="grid gap-3" data-settings-search :data-search-label="t('settings.keep_alive_after_quest')" :data-search-description="t('settings.keep_alive_desc')">
        <h3 class="text-sm font-medium leading-snug">{{ t('settings.keep_alive_after_quest') }}</h3>
        <SettingsStatusPanel v-if="questsStore.gameQuestMode !== 'simulate'" tone="info" :icon="AlertTriangle">
          {{ t('settings.keep_alive_simulate_only') }}
        </SettingsStatusPanel>
        <div class="ui-recess rounded-xl border border-border/60 px-4">
          <SettingRow
            :label="t('settings.keep_alive_enabled')"
            :description="t('settings.keep_alive_desc')"
          >
            <Switch
              v-model="questsStore.postQuestKeepAliveEnabled"
              :aria-label="t('settings.keep_alive_enabled')"
            />
          </SettingRow>
          <DurationSettingInput
            v-if="questsStore.postQuestKeepAliveEnabled"
            v-model="questsStore.postQuestKeepAlive"
            :label="t('settings.keep_alive_duration')"
            unit="minutes"
            :min-allowed="1"
            class="py-4"
          />
        </div>
      </div>

      <div class="ui-recess space-y-3 rounded-xl border border-border/60 p-4" data-settings-search :data-search-label="t('settings.simulation_directory')" :data-search-description="t('settings.simulation_directory_desc')">
        <div>
          <Label>{{ t('settings.simulation_directory') }}</Label>
          <p class="mt-1 text-xs text-muted-foreground">{{ t('settings.simulation_directory_desc') }}</p>
        </div>
        <div class="flex items-center gap-2 rounded-md border bg-background/80 p-3" v-if="questsStore.simulationPath">
          <code class="flex-1 break-all text-xs font-mono">{{ questsStore.simulationPath }}</code>
          <Button
            variant="ghost"
            size="icon"
            :aria-label="t('debug.copy')"
            class="h-7 w-7 shrink-0 text-sky-700 hover:bg-sky-500/10 hover:text-sky-700 dark:text-sky-300 dark:hover:text-sky-300"
            @click="copyPath"
          >
            <Check v-if="copied" class="h-3.5 w-3.5" />
            <Copy v-else class="h-3.5 w-3.5" />
          </Button>
        </div>
        <p v-if="simulationDirectoryError" class="text-sm text-destructive">{{ simulationDirectoryError }}</p>
        <div class="flex flex-wrap gap-2">
          <Button variant="outline" :class="cn('gap-2', settingToneClass.info.buttonSoft)" @click="selectSimulationDirectory">
            <FolderOpen class="h-4 w-4" />
            {{ t('settings.select_simulation_directory') }}
          </Button>
          <Button variant="outline" class="gap-2" @click="resetSimulationDirectory">
            <RotateCw class="h-4 w-4" />
            {{ t('settings.reset_simulation_directory') }}
          </Button>
          <Button variant="outline" class="gap-2" @click="openSimulationDirectory">
            <FolderOpen class="h-4 w-4" />
            {{ t('settings.open_simulation_directory') }}
          </Button>
        </div>
      </div>

      <div
        v-if="questsStore.gameQuestMode === 'simulate' || questsStore.gameQuestMode === 'phoenix'"
        class="ui-recess space-y-3 rounded-xl border border-border/60 p-4"
        data-settings-search
        :data-search-label="t('settings.simulation_discord_version')"
        :data-search-description="t('settings.simulation_discord_version_desc')"
      >
        <div>
          <Label for="simulation-discord-version">{{ t('settings.simulation_discord_version') }}</Label>
          <p class="mt-1 text-xs text-muted-foreground">{{ t('settings.simulation_discord_version_desc') }}</p>
        </div>
        <DropdownMenu>
          <DropdownMenuTrigger as-child>
            <button
              id="simulation-discord-version"
              type="button"
              class="ui-input flex h-10 w-full items-center justify-between gap-2 rounded-[0.625rem] border border-input bg-background px-3 py-2 text-left text-sm"
              :aria-label="t('settings.simulation_discord_version')"
            >
              <span class="min-w-0 truncate">{{ selectedSimulationClientVersion?.label }}</span>
              <ChevronDown class="h-4 w-4 shrink-0 text-muted-foreground" />
            </button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="start" class="max-h-[min(20rem,var(--radix-dropdown-menu-content-available-height))] w-[var(--radix-dropdown-menu-trigger-width)] overflow-y-auto">
            <DropdownMenuRadioGroup
              :model-value="selectedSimulationClientVersion.id"
              @update:model-value="selectSimulationClientVersion"
            >
              <DropdownMenuRadioItem
                v-for="version in simulationClientVersions"
                :key="version.id"
                :value="version.id"
              >
                {{ version.label }}
              </DropdownMenuRadioItem>
            </DropdownMenuRadioGroup>
          </DropdownMenuContent>
        </DropdownMenu>
        <p class="text-xs text-muted-foreground">
          {{ selectedSimulationClientVersion?.family === 'phoenix'
            ? t('settings.simulation_discord_family_phoenix')
            : t('settings.simulation_discord_family_electron') }}
          · {{ questsStore.simulationClientVersionId }}
        </p>
        <p class="text-xs text-muted-foreground">
          {{ questsStore.simulationClientSelectionSource === 'local'
            ? t('settings.simulation_discord_source_local')
            : t('settings.simulation_discord_source_static') }}
        </p>
        <p v-if="questsStore.simulationClientProbeError" class="text-xs text-amber-700 dark:text-amber-300">
          {{ t('settings.simulation_discord_probe_error') }}
        </p>
      </div>

      <AdvancedDisclosure
        :title="t('settings.activity_timing_advanced')"
        :description="t('settings.activity_timing_advanced_desc')"
        tone="warning"
        default-open
      >
        <SettingsStatusPanel v-if="!questsStore.cdpAvailable" tone="warning" :icon="AlertTriangle" class="mb-4">
          {{ t('settings.activity_cdp_required') }}
        </SettingsStatusPanel>
        <div class="grid gap-4 md:grid-cols-2">
          <div class="space-y-2" data-settings-search :data-search-label="t('settings.activity_checkpoint_min')">
            <Label>{{ t('settings.activity_checkpoint_min') }}</Label>
            <div class="flex flex-wrap items-center gap-2">
              <Input
                type="number"
                :model-value="questsStore.activityCheckpointMin"
                min="30"
                :max="questsStore.activityCheckpointMax"
                :aria-label="t('settings.activity_checkpoint_min')"
                class="w-24 max-w-full"
                @blur="commitCheckpointMin"
              />
              <span class="text-sm text-muted-foreground">{{ t('settings.activity_checkpoint_unit') }}</span>
            </div>
          </div>

          <div class="space-y-2" data-settings-search :data-search-label="t('settings.activity_checkpoint_max')">
            <Label>{{ t('settings.activity_checkpoint_max') }}</Label>
            <div class="flex flex-wrap items-center gap-2">
              <Input
                type="number"
                :model-value="questsStore.activityCheckpointMax"
                :min="questsStore.activityCheckpointMin"
                max="900"
                :aria-label="t('settings.activity_checkpoint_max')"
                class="w-24 max-w-full"
                @blur="commitCheckpointMax"
              />
              <span class="text-sm text-muted-foreground">{{ t('settings.activity_checkpoint_unit') }}</span>
            </div>
          </div>
        </div>
      </AdvancedDisclosure>
  </SettingsSectionCard>
</template>
