<script setup lang="ts">
import { ref, computed } from 'vue'
import { AlertTriangle, ArrowUpRight, Atom, Check, ChevronDown, Flame, Wifi } from 'lucide-vue-next'
import { useI18n } from 'vue-i18n'
import RailPopover from './RailPopover.vue'
import { useQuestsStore } from '@/stores/quests'
import { navigateToTab } from '@/utils/navigate'
import {
  simulationClientFamilyForQuestMode,
  showsPhoenixVersionControl,
} from './questModeSelection'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu'

const { t } = useI18n()
defineProps<{ suspended?: boolean }>()
const questsStore = useQuestsStore()
const open = ref(false)
const simulateOption = ref<HTMLButtonElement | null>(null)
const phoenixOption = ref<HTMLButtonElement | null>(null)
const cdpOption = ref<HTMLButtonElement | null>(null)
const phoenixSimulationClientVersions = computed(() => (
  questsStore.simulationClientVersions.filter(version => version.family === 'phoenix')
))
const selectedSimulationClientVersion = computed(() => (
  phoenixSimulationClientVersions.value.find(version => version.id === questsStore.simulationClientVersionId)
    ?? questsStore.resolveSimulationClientFamily('phoenix')
))

const modeState = computed(() => {
  if (questsStore.gameQuestMode === 'cdp') {
    return {
      tone: questsStore.cdpAvailable ? 'success' : 'warning',
      icon: questsStore.cdpAvailable ? Wifi : AlertTriangle,
      label: t(questsStore.cdpAvailable ? 'header.mode.cdp_connected' : 'header.mode.cdp_disconnected'),
      note: questsStore.cdpAvailable ? null : t('settings.game_mode_cdp_unavailable'),
    }
  }
  if (questsStore.gameQuestMode === 'heartbeat') {
    return {
      tone: 'danger',
      icon: AlertTriangle,
      label: t('header.mode.heartbeat'),
      note: `${t('settings.tooltip_heartbeat_title')} · ${t('settings.tooltip_heartbeat_1')} · ${t('settings.tooltip_heartbeat_3')}`,
    }
  }
  if (questsStore.gameQuestMode === 'phoenix') {
    return {
      tone: 'success',
      icon: Flame,
      label: t('settings.tooltip_phoenix_title'),
      note: t('settings.tooltip_phoenix_1'),
    }
  }
  return {
    tone: 'neutral',
    icon: Atom,
    label: t('header.mode.simulate'),
    note: null,
  }
})

async function selectMode(mode: 'simulate' | 'phoenix' | 'cdp') {
  if (mode === 'cdp' && !questsStore.cdpAvailable) {
    open.value = false
    navigateToTab('settings', 'discord_integration')
    return
  }
  questsStore.gameQuestMode = mode
  const family = simulationClientFamilyForQuestMode(mode)
  if (!family) return
  questsStore.setSimulationClientFamily(family)
  await questsStore.refreshSimulationClientProbe()
  if (questsStore.gameQuestMode === mode) {
    // Re-resolve after probing so a local Phoenix profile takes precedence over
    // the built-in fallback when the mode is switched from the rail.
    questsStore.setSimulationClientFamily(family)
  }
}

function selectSimulationClientVersion(versionId: string) {
  try {
    questsStore.setSimulationClientVersionId(versionId)
  } catch {
    return
  }
  const selected = phoenixSimulationClientVersions.value.find(version => version.id === versionId)
  if (selected) questsStore.setSimulationClientFamily(selected.family)
}

function focusSelectedMode(event: Event) {
  const target = questsStore.gameQuestMode === 'cdp'
    ? cdpOption.value
    : questsStore.gameQuestMode === 'phoenix'
      ? phoenixOption.value
      : simulateOption.value
  if (target) {
    event.preventDefault()
    target.focus({ preventScroll: true })
  }
}
</script>

<template>
  <RailPopover v-model:open="open" :suspended="suspended" :label="`${t('sidebar.mode')}: ${modeState.label}`" @open-auto-focus="focusSelectedMode">
    <template #trigger>
      <button type="button" :aria-label="`${t('sidebar.mode')}: ${modeState.label}`" :data-tone="modeState.tone" :class="['app-rail-button rail-tool-button rail-mode-trigger', open && 'rail-tool-button-open']">
        <component :is="modeState.icon" class="h-4 w-4" :stroke-width="1.7" aria-hidden="true" />
      </button>
    </template>
    <div class="rail-panel-heading">
      <span class="rail-panel-glyph ui-icon-tile"><component :is="modeState.icon" class="h-4 w-4" :stroke-width="1.7" aria-hidden="true" /></span>
      <h3 class="text-sm font-semibold">{{ t('sidebar.mode') }}</h3>
    </div>
    <p v-if="modeState.note" class="rail-mode-note" :data-tone="modeState.tone" role="status">
      <AlertTriangle class="mt-0.5 h-3.5 w-3.5 shrink-0" :stroke-width="1.7" aria-hidden="true" />
      <span>{{ modeState.note }}</span>
    </p>
    <div class="rail-mode-choices ui-recess" role="group" :aria-label="t('settings.game_quest_mode')">
      <button
        ref="simulateOption"
        type="button"
        class="rail-mode-option"
        :aria-pressed="questsStore.gameQuestMode === 'simulate'"
        @click="selectMode('simulate')"
      >
        <Atom class="rail-mode-option-icon" :stroke-width="1.7" aria-hidden="true" />
        <span class="rail-mode-option-copy">
          <span class="rail-mode-option-title">{{ t('settings.tooltip_simulate_title') }}</span>
          <span class="rail-mode-option-description">{{ t('settings.tooltip_simulate_1') }}</span>
        </span>
        <span class="rail-mode-selection" aria-hidden="true"><Check v-if="questsStore.gameQuestMode === 'simulate'" /></span>
      </button>
      <button
        ref="phoenixOption"
        type="button"
        class="rail-mode-option"
        :aria-pressed="questsStore.gameQuestMode === 'phoenix'"
        @click="selectMode('phoenix')"
      >
        <Flame class="rail-mode-option-icon" :stroke-width="1.7" aria-hidden="true" />
        <span class="rail-mode-option-copy">
          <span class="rail-mode-option-title">{{ t('settings.tooltip_phoenix_title') }}</span>
          <span class="rail-mode-option-description">{{ t('settings.tooltip_phoenix_1') }}</span>
        </span>
        <span class="rail-mode-selection" aria-hidden="true"><Check v-if="questsStore.gameQuestMode === 'phoenix'" /></span>
      </button>
      <div v-if="showsPhoenixVersionControl(questsStore.gameQuestMode)" class="px-3 pb-3 pt-1">
        <label for="rail-simulation-discord-version" class="mb-1.5 block text-xs text-muted-foreground">
          {{ t('settings.simulation_discord_version') }}
        </label>
        <DropdownMenu>
          <DropdownMenuTrigger as-child>
            <button
              type="button"
              class="ui-input flex h-9 w-full items-center justify-between gap-2 rounded-md border border-input bg-background px-2 text-left text-xs"
              :aria-label="t('settings.simulation_discord_version')"
              @click.stop
            >
              <span class="min-w-0 truncate">{{ selectedSimulationClientVersion?.label }}</span>
              <ChevronDown class="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
            </button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="start" class="max-h-[min(20rem,var(--radix-dropdown-menu-content-available-height))] w-[var(--radix-dropdown-menu-trigger-width)] overflow-y-auto">
            <DropdownMenuRadioGroup
              :model-value="selectedSimulationClientVersion.id"
              @update:model-value="selectSimulationClientVersion"
            >
              <DropdownMenuRadioItem
                v-for="version in phoenixSimulationClientVersions"
                :key="version.id"
                :value="version.id"
              >
                {{ version.label }}
              </DropdownMenuRadioItem>
            </DropdownMenuRadioGroup>
          </DropdownMenuContent>
        </DropdownMenu>
        <p class="mt-1 text-[0.6875rem] text-muted-foreground">
          {{ questsStore.simulationClientSelectionSource === 'local'
            ? t('settings.simulation_discord_source_local')
            : t('settings.simulation_discord_source_static') }}
        </p>
      </div>
      <button
        ref="cdpOption"
        type="button"
        class="rail-mode-option"
        :aria-pressed="questsStore.gameQuestMode === 'cdp'"
        @click="selectMode('cdp')"
      >
        <Wifi class="rail-mode-option-icon" :stroke-width="1.7" aria-hidden="true" />
        <span class="rail-mode-option-copy">
          <span class="rail-mode-option-title">{{ t('settings.tooltip_cdp_title') }}</span>
          <span class="rail-mode-option-description">{{ t('settings.tooltip_cdp_2') }}</span>
          <span class="rail-mode-connection" :data-connected="questsStore.cdpAvailable">
            <span class="rail-mode-connection-light" aria-hidden="true" />
            {{ questsStore.cdpAvailable ? t('settings.game_mode_cdp_connected') : t('settings.cdp_disconnected_short') }}
            <ArrowUpRight v-if="!questsStore.cdpAvailable" class="h-3 w-3 shrink-0" aria-hidden="true" />
          </span>
        </span>
        <span class="rail-mode-selection" aria-hidden="true"><Check v-if="questsStore.gameQuestMode === 'cdp'" /></span>
      </button>
    </div>
  </RailPopover>
</template>
