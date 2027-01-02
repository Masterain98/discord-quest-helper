import { defineStore } from 'pinia'
import { computed, ref, watch } from 'vue'
import type { Quest, QuestSeries, DetectableGame, DesktopClientArg, ExcludedQuest, GameIdleDuration, GameQuestMode, PlatformCapabilities, SimulationClientFamily, SimulationClientVersion, SimulationClientProbe } from '@/api/tauri'
import { firstProgressValue, firstStartableTask, getQuestKind, isVideoTask, playActivityProgressPercentage } from '@/utils/questTasks'
import { canQueueGroupMember } from '@/utils/questGroups'
import { clampGameIdleDuration, loadGameIdleDuration, resolveGameIdleDuration } from '@/utils/durationSetting'
import { resolveSimulationExecutable } from '@/utils/executables'
import { commandErrorMessage } from '@/utils/commandError'
import { QuestNotifications, notificationRewardImage, estimatedCompletionAt } from '@/utils/questNotifications'
import { dispatchNotification } from '@/api/notifications'
import {
  DEFAULT_SIMULATION_CLIENT_VERSION_ID,
  SIMULATION_CLIENT_VERSIONS,
  simulationClientVersionById,
} from '@/config/simulationClientVersions'

/** Quest with optional pre-selected executable name for batch game quest processing */
interface QueueItem extends Quest {
  selectedExeName?: string
}

/**
 * A recoverable, non-fatal quest condition surfaced to the UI.
 *
 * Unlike a thrown Error, a soft error does not abort the queue or read as a
 * system failure — it drives a dialog that can steer the user to a working mode
 * (e.g. CDP) without losing quest context.
 */
export interface QuestSoftError {
  code: 'SIMULATION_EXECUTABLE_OS_UNSUPPORTED' | 'SIMULATION_EXECUTABLE_NOT_FOUND'
  /** English fallback message; the UI localizes by `code` using `gameName`. */
  message: string
  /** Detectable-game name, so the dialog can render a localized message. */
  gameName: string
  questId: string
  recommendedMode?: 'cdp'
  recoverable: true
}

/** Why the quest queue is currently paused. */
export type QueuePauseReason =
  | 'user'
  | 'simulation_incompatible'
  | 'cdp_restart_required'
  | 'authentication_required'
  | 'refresh_failed'
  | 'quest_error'
  | 'discord_rpc_unavailable'
import {
  getQuestsFull,
  getQuestSeries,
  startVideoQuest,
  startStreamQuest,
  stopQuest,
  onQuestProgress,
  onQuestComplete,
  onQuestError,
  createSimulatedGame,
  runSimulatedGame,
  stopSimulatedGame,
  getRunningSimulatedGames,
  fetchDetectableGames,
  connectToDiscordRpc,
  acceptQuest,
  startGameHeartbeatQuest,
  isBackgroundQuestRunning,
  startPlayActivityQuest,
  forceVideoProgress,
  startCdpQuest,
  checkCdpStatus,
  getVirtualCurrencyBalance,
  getVirtualCurrencyTotalRedeemed,
  getPlatformCapabilities,
  getSimulationClientProbe,
  startGameSimulationUsage,
  stopGameSimulationUsage,
} from '@/api/tauri'
import { invoke, isTauri } from '@tauri-apps/api/core'
import { appLocalDataDir, join } from '@tauri-apps/api/path'
import { emit } from '@tauri-apps/api/event'


// localStorage keys
const STORAGE_SPEED_KEY = 'questHelper_speedMultiplier'
const STORAGE_SIMULATION_PATH_KEY = 'questHelper_simulationPath'
const STORAGE_SIMULATION_CLIENT_VERSION_KEY = 'questHelper_simulationClientVersion'
const STORAGE_SIMULATION_CLIENT_FAMILY_KEY = 'questHelper_simulationClientFamily'

export const useQuestsStore = defineStore('quests', () => {
  const notifications = new QuestNotifications(event => {
    // Delivery is independent of task execution. Never surface native errors (or URLs)
    // through the quest error/log path; the notification settings own delivery status.
    void dispatchNotification(event).catch(() => undefined)
  })
  let notificationGeneration = 0
  function notifyStarted(questId: string, generation: number, remainingSeconds: number, speed = 1, source?: Quest) {
    if (generation !== notificationGeneration || activeQuestId.value !== questId) return
    const quest = source ?? quests.value.find(item => item.id === questId)
    if (isQueueRunning.value) notifications.beginQueue()
    notifications.started(questId, quest?.config.messages.quest_name || quest?.config.messages.game_title || questId, {
      reward_image: quest ? notificationRewardImage(quest) : null,
      estimated_complete_at: estimatedCompletionAt(remainingSeconds, speed),
    })
  }
  const quests = ref<Quest[]>([])
  const excludedQuests = ref<ExcludedQuest[]>([])
  const questEnrollmentBlockedUntil = ref<string | null>(null)
  const lastQuestsFetchTime = ref(0)
  const loading = ref(false)
  const refreshing = ref(false)
  const hasLoadedQuests = ref(false)
  const startingQuestId = ref<string | null>(null)
  const stopping = ref(false)
  const stopDialogOpen = ref(false)
  const stopDialogQuestId = ref<string | null>(null)
  const error = ref<string | null>(null)
  const orbsBalance = ref<number | null>(null)
  const orbsBalanceFetchedAt = ref<string | null>(null)
  const orbsBalanceLoading = ref(false)
  const orbsBalanceError = ref<string | null>(null)
  const orbsTotalRedeemed = ref<number | null>(null)
  const orbsTotalRedeemedFetchedAt = ref<string | null>(null)
  const orbsTotalRedeemedLoading = ref(false)
  const orbsTotalRedeemedError = ref<string | null>(null)
  const orbsSummaryLoading = computed(() => orbsBalanceLoading.value || orbsTotalRedeemedLoading.value)

  // Single source of truth for every process-simulation entry point. The
  // asynchronous default is resolved lazily by initSimulationPath().
  const simulationPath = ref(localStorage.getItem(STORAGE_SIMULATION_PATH_KEY) ?? '')
  let simulationPathRevision = 0

  const savedSimulationClientVersion = localStorage.getItem(STORAGE_SIMULATION_CLIENT_VERSION_KEY)
  const savedSimulationClientFamily = localStorage.getItem(STORAGE_SIMULATION_CLIENT_FAMILY_KEY)
  const simulationClientFamily = ref<SimulationClientFamily>(
    savedSimulationClientFamily === 'phoenix' ? 'phoenix' : 'electron',
  )
  const simulationClientVersionId = ref(
    (simulationClientVersionById(savedSimulationClientVersion ?? '')
      || savedSimulationClientVersion?.startsWith('local-'))
      ? savedSimulationClientVersion!
      : DEFAULT_SIMULATION_CLIENT_VERSION_ID,
  )
  const detectedSimulationClientVersions = ref<SimulationClientVersion[]>([])
  const simulationClientSource = ref<SimulationClientProbe['source']>('static')
  const simulationClientProbeError = ref<string | null>(null)
  const simulationClientProbePaths = ref<string[]>([])
  let simulationClientProbeCompleted = false
  let simulationClientProbeRequestId = 0
  let simulationClientSelectionRevision = 0
  const simulationClientVersions = computed<SimulationClientVersion[]>(() => {
    const builtIn = SIMULATION_CLIENT_VERSIONS.map(version => ({
      ...version,
      label: version.label.endsWith('(built-in)') ? version.label : `${version.label} (built-in)`,
    }))
    return [...detectedSimulationClientVersions.value, ...builtIn]
  })
  const simulationClientSelectionSource = computed<'local' | 'static'>(() =>
    detectedSimulationClientVersions.value.some(version => version.id === simulationClientVersionId.value)
      ? 'local'
      : 'static',
  )

  function simulationClientVersionByCurrentId(versionId: string): SimulationClientVersion | undefined {
    return simulationClientVersions.value.find(version => version.id === versionId)
  }

  function mergedSimulationClientVersionById(versionId: string): SimulationClientVersion | undefined {
    const direct = simulationClientVersionByCurrentId(versionId)
    if (direct) return direct
    const builtIn = SIMULATION_CLIENT_VERSIONS.find(version => version.id === versionId)
    return builtIn
      ? simulationClientVersions.value.find(version => (
        version.family === builtIn.family && version.clientVersion === builtIn.clientVersion
      ))
      : undefined
  }

  function resolveSimulationClientFamily(family: SimulationClientFamily): SimulationClientVersion {
    const versions = simulationClientVersions.value.filter(version => version.family === family)
    const parts = (version: string) => version.split('.').map(component => Number(component) || 0)
    const compare = (left: SimulationClientVersion, right: SimulationClientVersion) => {
      const a = parts(left.clientVersion)
      const b = parts(right.clientVersion)
      for (let index = 0; index < Math.max(a.length, b.length); index++) {
        if ((a[index] ?? 0) !== (b[index] ?? 0)) return (b[index] ?? 0) - (a[index] ?? 0)
      }
      return left.id.localeCompare(right.id)
    }
    const local = versions
      .filter(version => version.id.startsWith('local-'))
      .sort(compare)[0]
    return local ?? versions.sort(compare)[0] ?? SIMULATION_CLIENT_VERSIONS.find(version => version.family === family)!
  }

  const resolvedSimulationClientVersion = computed(() => (
    resolveSimulationClientFamily(simulationClientFamily.value)
  ))
  const resolvedSimulationClientSource = computed<'local' | 'static'>(() => (
    resolvedSimulationClientVersion.value.id.startsWith('local-') ? 'local' : 'static'
  ))

  function setSimulationClientFamily(family: SimulationClientFamily): void {
    simulationClientSelectionRevision++
    simulationClientFamily.value = family
    const selected = mergedSimulationClientVersionById(simulationClientVersionId.value)
    if (selected?.family !== family) {
      simulationClientVersionId.value = resolveSimulationClientFamily(family).id
    } else if (selected.id !== simulationClientVersionId.value) {
      // A built-in ID can be hidden by a detected local replacement. Keep the
      // same family/version while switching to the visible merged ID.
      simulationClientVersionId.value = selected.id
    }
  }

  function selectSimulationClientFamily(family: SimulationClientFamily): SimulationClientVersion {
    setSimulationClientFamily(family)
    return mergedSimulationClientVersionById(simulationClientVersionId.value)
      ?? resolveSimulationClientFamily(family)
  }

  function setSimulationClientVersionId(versionId: string): void {
    const selected = simulationClientVersionByCurrentId(versionId)
    if (!selected) {
      throw new Error(`Unknown simulation client version: ${versionId}`)
    }
    simulationClientSelectionRevision++
    simulationClientVersionId.value = versionId
    simulationClientFamily.value = selected.family
  }

  async function applySimulationClientVersion(): Promise<SimulationClientVersion> {
    const selected = simulationClientVersionByCurrentId(simulationClientVersionId.value)
    if (!selected) {
      throw new Error(`Unknown simulation client version: ${simulationClientVersionId.value}`)
    }
    return selected
  }

  async function refreshSimulationClientProbe(preferFamily?: SimulationClientFamily): Promise<SimulationClientProbe> {
    const requestId = ++simulationClientProbeRequestId
    const selectedIdBeforeProbe = simulationClientVersionId.value
    const selectionRevisionBeforeProbe = simulationClientSelectionRevision
    const firstProbe = !simulationClientProbeCompleted
    simulationClientProbeCompleted = true
    try {
      const probe = await getSimulationClientProbe()
      if (requestId !== simulationClientProbeRequestId) return probe
      detectedSimulationClientVersions.value = probe.profiles
      simulationClientSource.value = probe.source
      simulationClientProbeError.value = probe.error
      simulationClientProbePaths.value = probe.paths
      const selectionChangedDuringProbe = simulationClientVersionId.value !== selectedIdBeforeProbe
        || simulationClientSelectionRevision !== selectionRevisionBeforeProbe
      const selectedBeforeProbe = mergedSimulationClientVersionById(
        selectionChangedDuringProbe ? simulationClientVersionId.value : selectedIdBeforeProbe,
      )
      const primary = probe.primaryVersionId
        ? mergedSimulationClientVersionById(probe.primaryVersionId)
        : undefined
      const preferred = preferFamily
        ? probe.profiles.find(profile => profile.family === preferFamily)
          ?? simulationClientVersions.value.find(profile => profile.family === preferFamily)
        : undefined
      let selected = selectedBeforeProbe
      if (!selectionChangedDuringProbe && ((firstProbe && selectionRevisionBeforeProbe === 0 && !savedSimulationClientVersion) || preferFamily)) {
        selected = preferred ?? primary ?? selected
      }
      if (!selected) {
        selected = primary
          ?? simulationClientVersions.value.find(version => (
            version.family === 'electron' && version.clientVersion === '1.0.9274'
          ))
          ?? simulationClientVersions.value.find(version => version.family === 'electron')
          ?? simulationClientVersions.value[0]
      }
      if (selected) {
        simulationClientVersionId.value = selected.id
        simulationClientFamily.value = selected.family
      }
      return probe
    } catch (cause) {
      if (requestId !== simulationClientProbeRequestId) {
        return {
          profiles: [],
          source: 'static',
          primaryVersionId: null,
          paths: [],
          error: cause instanceof Error ? cause.message : String(cause),
        }
      }
      simulationClientSource.value = 'static'
      simulationClientProbeError.value = cause instanceof Error ? cause.message : String(cause)
      simulationClientProbePaths.value = []
      const fallback = simulationClientVersions.value.find(version => (
        version.family === 'electron' && version.clientVersion === '1.0.9274'
      )) ?? simulationClientVersions.value.find(version => version.family === 'electron')
      if (fallback) {
        simulationClientVersionId.value = fallback.id
        simulationClientFamily.value = fallback.family
      }
      return {
        profiles: [],
        source: 'static',
        primaryVersionId: null,
        paths: [],
        error: simulationClientProbeError.value,
      }
    }
  }

  async function syncSimulationClientVersion(): Promise<SimulationClientVersion> {
    if (
      !mergedSimulationClientVersionById(simulationClientVersionId.value)
      || (simulationClientSource.value === 'static' && !simulationClientProbeError.value)
    ) {
      await refreshSimulationClientProbe()
    }
    const modeAtStart = gameQuestMode.value
    if (modeAtStart !== 'simulate' && modeAtStart !== 'phoenix') {
      throw new Error('Simulation profile synchronization is unavailable in the current quest mode')
    }
    for (let attempt = 0; attempt < 2; attempt++) {
      const selected = await applySimulationClientVersion()
      if (gameQuestMode.value !== modeAtStart) {
        await rollbackSimulationClientProfile(selected.id)
        throw new Error('Simulation quest mode changed while the profile was synchronizing')
      }
      try {
        const applied = await invoke<SimulationClientVersion>('set_simulation_client_version', {
          versionId: selected.id,
        })
        appliedSimulationClientVersionId = applied.id
        if (gameQuestMode.value !== modeAtStart) {
          await rollbackSimulationClientProfile(applied.id)
          throw new Error('Simulation quest mode changed while the profile was synchronizing')
        }
        if (simulationClientVersionId.value === selected.id) return applied
      } catch (cause) {
        if (isTauri()) throw cause
        appliedSimulationClientVersionId = selected.id
        return selected
      }
    }
    throw new Error('Simulation client selection changed while the profile was synchronizing')
  }

  async function ensureSimulationClientProfile(): Promise<string | undefined> {
    if (gameQuestMode.value !== 'simulate' && gameQuestMode.value !== 'phoenix') return undefined
    if (!mergedSimulationClientVersionById(simulationClientVersionId.value)) {
      await refreshSimulationClientProbe()
    }
    return (await applySimulationClientVersion()).id
  }

  async function rollbackSimulationClientProfile(profileId: string | undefined): Promise<void> {
    if (!profileId || !isTauri()) return
    await invoke('clear_simulation_client_version', {
      expectedClientId: profileId,
    }).catch(() => undefined)
    if (appliedSimulationClientVersionId === profileId) {
      appliedSimulationClientVersionId = undefined
    }
  }

  function recordAppliedSimulationClientProfile(profileId: string | undefined): void {
    appliedSimulationClientVersionId = profileId
  }

  const activeQuestId = ref<string | null>(null)
  const completingQuestId = ref<string | null>(null)
  const activeQuestType = ref<'video' | 'stream' | 'game' | 'activity' | null>(null)
  const activeQuestProgress = ref(0)
  const activeQuestTargetDuration = ref(0)

  // Local Progress Simulation State
  const localProgress = ref(0)
  const activeGameExe = ref<string | null>(null)

  // Speed multiplier - read from localStorage, default 1, range 0.1 - 2.0
  const savedSpeed = localStorage.getItem(STORAGE_SPEED_KEY)
  let initialSpeed = savedSpeed ? parseFloat(savedSpeed) : 1.0
  // Validate range (0.1 to 2.0)
  if (isNaN(initialSpeed) || initialSpeed < 0.1 || initialSpeed > 2.0) {
    initialSpeed = 1.0
  }
  const speedMultiplier = ref(initialSpeed)

  // Heartbeat interval (seconds) - for Video quests API heartbeat requests
  const STORAGE_INTERVAL_KEY = 'questHelper_heartbeatInterval'
  const savedInterval = localStorage.getItem(STORAGE_INTERVAL_KEY)
  let initialInterval = savedInterval ? parseInt(savedInterval) : 15
  // Validate range (10 to 30)
  if (isNaN(initialInterval) || initialInterval < 10 || initialInterval > 30) {
    initialInterval = 15
  }
  const heartbeatInterval = ref(initialInterval)

  // Game polling interval (seconds) - for Play/Game quests progress detection
  const STORAGE_GAME_POLLING_KEY = 'questHelper_gamePollingInterval'
  const savedGamePolling = localStorage.getItem(STORAGE_GAME_POLLING_KEY)
  let initialGamePolling = savedGamePolling ? parseInt(savedGamePolling) : 120
  // Validate range (30 to 300)
  if (isNaN(initialGamePolling) || initialGamePolling < 30 || initialGamePolling > 300) {
    initialGamePolling = 120
  }
  const gamePollingInterval = ref(initialGamePolling)

  // Game Quest Mode - 'simulate' runs a fake game exe, 'heartbeat' sends direct API heartbeats, 'cdp' injects via CDP
  const STORAGE_GAME_QUEST_MODE_KEY = 'questHelper_gameQuestMode'
  const savedGameQuestMode = localStorage.getItem(STORAGE_GAME_QUEST_MODE_KEY)
  const gameQuestMode = ref<GameQuestMode>(
    savedGameQuestMode === 'heartbeat' ? 'heartbeat'
    : savedGameQuestMode === 'phoenix' ? 'phoenix'
    : savedGameQuestMode === 'cdp' ? 'cdp'
    : 'simulate'
  )

  // Read-only platform capability descriptor (loaded once from the backend).
  const platformCapabilities = ref<PlatformCapabilities | null>(null)
  // True once the first load attempt has settled (success or failure), so the UI
  // can avoid rendering platform-dependent affordances against a null descriptor.
  const platformCapabilitiesReady = ref(false)
  // In-flight load, so the fire-and-forget call at store creation and the
  // awaiting callers (startPlay, the Home pre-selection flows) share one fetch.
  let platformCapabilitiesInFlight: Promise<PlatformCapabilities | null> | null = null

  /**
   * Load the platform capability descriptor. On first run (no saved mode) this
   * applies the platform's default Play-Quest mode — 'cdp' on Linux, 'simulate'
   * on Windows/macOS — without ever overriding a preference the user has set.
   * Safe to call more than once and from several callers concurrently; only the
   * first call fetches, and later ones resolve from the cached descriptor.
   */
  async function initPlatformCapabilities(): Promise<PlatformCapabilities | null> {
    if (platformCapabilities.value) return platformCapabilities.value
    if (platformCapabilitiesInFlight) return platformCapabilitiesInFlight

    platformCapabilitiesInFlight = (async () => {
      try {
        const caps = await getPlatformCapabilities()
        platformCapabilities.value = caps
        // Re-read at resolve time rather than trusting `savedGameQuestMode`,
        // which is a store-setup snapshot. If the user picked a mode from
        // Settings while this fetch was in flight, the `gameQuestMode` watcher
        // has already persisted it, and applying the platform default here
        // would silently clobber that fresh choice.
        const currentSavedMode = localStorage.getItem(STORAGE_GAME_QUEST_MODE_KEY)
        if (
          currentSavedMode === null &&
          (caps.defaultGameQuestMode === 'simulate' ||
            caps.defaultGameQuestMode === 'heartbeat' ||
            caps.defaultGameQuestMode === 'cdp')
        ) {
          gameQuestMode.value = caps.defaultGameQuestMode
        }
        return caps
      } catch (error) {
        console.warn('Failed to load platform capabilities:', error)
        return null
      } finally {
        platformCapabilitiesReady.value = true
        platformCapabilitiesInFlight = null
      }
    })()

    return platformCapabilitiesInFlight
  }

  // Recoverable soft error (e.g. win32-only game on Linux simulate mode) that
  // the UI surfaces as an actionable dialog rather than a fatal error.
  const softError = ref<QuestSoftError | null>(null)
  const queuePauseReason = ref<QueuePauseReason | null>(null)
  // Remember the last Play-Quest request so "switch to CDP and retry" can resume it.
  const lastPlayRequest = ref<{ quest: Quest; secondsNeeded: number; initialProgress: number; selectedExeName?: string } | null>(null)

  // CDP availability status
  const cdpAvailable = ref(false)

  // CDP Port - default 9223, user configurable
  const STORAGE_CDP_PORT_KEY = 'questHelper_cdpPort'
  const savedCdpPort = localStorage.getItem(STORAGE_CDP_PORT_KEY)
  const cdpPort = ref(savedCdpPort ? parseInt(savedCdpPort) : 9223)

  const STORAGE_DESKTOP_CLIENT_KEY = 'questHelper_desktopClient'
  const savedDesktopClient = localStorage.getItem(STORAGE_DESKTOP_CLIENT_KEY)
  const desktopClient = ref<DesktopClientArg>(
    savedDesktopClient === 'official' || savedDesktopClient === 'vesktop' || savedDesktopClient === 'auto'
      ? savedDesktopClient
      : 'auto',
  )

  // Optional display: account Orbs balance. Disabled by default to avoid extra requests.
  const STORAGE_SHOW_ORBS_BALANCE_KEY = 'questHelper_showOrbsBalance'
  const savedShowOrbsBalance = localStorage.getItem(STORAGE_SHOW_ORBS_BALANCE_KEY)
  const showOrbsBalance = ref(savedShowOrbsBalance === null ? true : savedShowOrbsBalance === 'true')

  async function getDefaultSimulationPath(): Promise<string> {
    try {
      const base = await appLocalDataDir()
      return await join(base, 'GameRuntime')
    } catch {
      throw new Error('Failed to resolve the default game simulation directory.')
    }
  }

  async function initSimulationPath(): Promise<string> {
    const configuredPath = simulationPath.value
    if (configuredPath.trim()) {
      return configuredPath
    }

    const defaultPath = await getDefaultSimulationPath()

    // Do not overwrite a path selected while the asynchronous Tauri calls
    // above were in flight.
    const latestConfiguredPath = simulationPath.value
    if (latestConfiguredPath.trim()) return latestConfiguredPath

    simulationPath.value = defaultPath
    return defaultPath
  }

  function setSimulationPath(path: string): void {
    if (!path.trim()) {
      throw new Error('Simulation path cannot be empty')
    }
    simulationPathRevision += 1
    simulationPath.value = path
  }

  async function resetSimulationPath(): Promise<string> {
    const revisionBeforeReset = simulationPathRevision
    const defaultPath = await getDefaultSimulationPath()

    // A later directory selection wins over this in-flight reset.
    if (simulationPathRevision !== revisionBeforeReset && simulationPath.value.trim()) {
      return simulationPath.value
    }

    simulationPathRevision += 1
    simulationPath.value = defaultPath
    return defaultPath
  }

  // Activity quest checkpoint interval (seconds) - min/max time between checkpoints
  const STORAGE_ACTIVITY_CHECKPOINT_MIN_KEY = 'questHelper_activityCheckpointMin'
  const savedCheckpointMin = localStorage.getItem(STORAGE_ACTIVITY_CHECKPOINT_MIN_KEY)
  let initialCheckpointMin = savedCheckpointMin ? parseInt(savedCheckpointMin) : 180
  if (isNaN(initialCheckpointMin) || initialCheckpointMin < 30 || initialCheckpointMin > 600) {
    initialCheckpointMin = 180
  }
  const activityCheckpointMin = ref(initialCheckpointMin)

  const STORAGE_ACTIVITY_CHECKPOINT_MAX_KEY = 'questHelper_activityCheckpointMax'
  const savedCheckpointMax = localStorage.getItem(STORAGE_ACTIVITY_CHECKPOINT_MAX_KEY)
  let initialCheckpointMax = savedCheckpointMax ? parseInt(savedCheckpointMax) : 300
  if (isNaN(initialCheckpointMax) || initialCheckpointMax < 60 || initialCheckpointMax > 900) {
    initialCheckpointMax = 300
  }
  const activityCheckpointMax = ref(initialCheckpointMax)

  // Persist speed changes to localStorage
  watch(speedMultiplier, (newSpeed) => {
    localStorage.setItem(STORAGE_SPEED_KEY, String(newSpeed))
  })

  // Persist heartbeat interval changes
  watch(heartbeatInterval, (newInterval) => {
    localStorage.setItem(STORAGE_INTERVAL_KEY, String(newInterval))
  })

  // Persist game polling interval changes
  watch(gamePollingInterval, (newInterval) => {
    localStorage.setItem(STORAGE_GAME_POLLING_KEY, String(newInterval))
  })

  // Persist game quest mode changes
  watch(gameQuestMode, (newMode) => {
    localStorage.setItem(STORAGE_GAME_QUEST_MODE_KEY, newMode)
    if (newMode !== 'phoenix') {
      const generation = ++simulationClearGeneration
      const expectedClientId = appliedSimulationClientVersionId ?? simulationClientVersionId.value
      void invoke('clear_simulation_client_version', { expectedClientId }).then(() => {
        if (appliedSimulationClientVersionId === expectedClientId) {
          appliedSimulationClientVersionId = undefined
        }
        if (generation !== simulationClearGeneration && gameQuestMode.value === 'phoenix') {
          void syncSimulationClientVersion().catch(() => undefined)
        }
      }).catch(() => undefined)
    } else {
      simulationClearGeneration++
    }
  })

  // Persist CDP port changes
  watch(cdpPort, (newPort) => {
    localStorage.setItem(STORAGE_CDP_PORT_KEY, String(newPort))
  })

  watch(desktopClient, (client) => {
    localStorage.setItem(STORAGE_DESKTOP_CLIENT_KEY, client)
  })

  watch(simulationClientVersionId, (versionId) => {
    localStorage.setItem(STORAGE_SIMULATION_CLIENT_VERSION_KEY, versionId)
  })

  watch(simulationClientFamily, family => {
    localStorage.setItem(STORAGE_SIMULATION_CLIENT_FAMILY_KEY, family)
  })

  watch(showOrbsBalance, (enabled) => {
    localStorage.setItem(STORAGE_SHOW_ORBS_BALANCE_KEY, String(enabled))
    if (enabled && orbsBalance.value == null) {
      fetchOrbsSummary().catch(err => {
        console.warn('Background Orbs balance fetch failed:', err)
      })
    }
  })

  watch(simulationPath, (path) => {
    if (path.trim()) {
      localStorage.setItem(STORAGE_SIMULATION_PATH_KEY, path)
    }
  }, { flush: 'sync' })

  function normalizeCheckpoint(value: number, fallback: number, min: number, max: number): number {
    if (!Number.isFinite(value)) return fallback
    const n = Math.round(value)
    return Math.min(max, Math.max(min, n))
  }

  // Persist activity checkpoint interval changes
  watch(activityCheckpointMin, (newMin) => {
    const normalizedMin = normalizeCheckpoint(newMin, 180, 30, 600)
    if (normalizedMin !== newMin) {
      activityCheckpointMin.value = normalizedMin
      return
    }
    localStorage.setItem(STORAGE_ACTIVITY_CHECKPOINT_MIN_KEY, String(normalizedMin))
    // Ensure max >= min
    if (activityCheckpointMax.value < normalizedMin) {
      activityCheckpointMax.value = normalizedMin
    }
  }, { flush: 'sync' })

  watch(activityCheckpointMax, (newMax) => {
    const normalizedMax = normalizeCheckpoint(newMax, 300, 60, 900)
    if (normalizedMax !== newMax) {
      activityCheckpointMax.value = normalizedMax
      return
    }
    localStorage.setItem(STORAGE_ACTIVITY_CHECKPOINT_MAX_KEY, String(normalizedMax))
    // Ensure min <= max
    if (activityCheckpointMin.value > normalizedMax) {
      activityCheckpointMin.value = normalizedMax
    }
  }, { flush: 'sync' })

  // Post-quest keep-alive: after a simulated game quest completes, keep the
  // game process connected for a while before tearing it down. CDP quests are
  // excluded — the backend drops the spoofed presence before the completion
  // event reaches this store, so there is no connection left to hold.
  const STORAGE_KEEP_ALIVE_ENABLED_KEY = 'questHelper_postQuestKeepAliveEnabled'
  const STORAGE_KEEP_ALIVE_KEY = 'questHelper_postQuestKeepAlive'
  const DEFAULT_KEEP_ALIVE_DURATION: GameIdleDuration = { mode: 'random', fixed: 10, min: 5, max: 15 }
  const postQuestKeepAliveEnabled = ref(localStorage.getItem(STORAGE_KEEP_ALIVE_ENABLED_KEY) === 'true')
  const postQuestKeepAlive = ref(loadGameIdleDuration(STORAGE_KEEP_ALIVE_KEY, DEFAULT_KEEP_ALIVE_DURATION, 1))

  watch(postQuestKeepAliveEnabled, (enabled) => {
    localStorage.setItem(STORAGE_KEEP_ALIVE_ENABLED_KEY, String(enabled))
  }, { flush: 'sync' })
  watch(postQuestKeepAlive, (value) => {
    const next = clampGameIdleDuration(value, 1)
    if (next !== value) postQuestKeepAlive.value = next
    localStorage.setItem(STORAGE_KEEP_ALIVE_KEY, JSON.stringify(next))
  }, { flush: 'sync' })

  let progressUnlisten: (() => void) | null = null
  let completeUnlisten: (() => void) | null = null
  let errorUnlisten: (() => void) | null = null
  let pollingTimer: ReturnType<typeof setInterval> | null = null
  let queueAdvanceTimer: ReturnType<typeof setTimeout> | null = null
  // Guards against overlapping interval callbacks. `setInterval` keeps firing
  // while an async tick is still awaiting cleanup, and two ticks observing the
  // same completed queue item would each shift the shared queue and schedule
  // `processQueue()`, skipping a never-started quest and starting another
  // concurrently.
  let pollingInFlight = false
  // Synchronously claimed by either polling or the completion event before
  // cleanup so both sources cannot advance the same queue item.
  let completionClaimedFor: string | null = null
  let errorClaimedFor: string | null = null
  let simulationClearGeneration = 0
  let appliedSimulationClientVersionId: string | undefined

  // Simulation internal vars
  let simAnimationFrame: number | null = null
  let simLastTime = 0
  let simCurrentSpeed = 1.0

  let questsFetchGeneration = 0
  let questsFetchInFlight: Promise<boolean> | null = null
  const questAccountId = ref<string | null>(null)
  const questSeries = ref<QuestSeries[]>([])
  const seriesLoading = ref(false)
  const seriesFailed = ref(false)
  let seriesAttempted = false
  let seriesInFlight: Promise<void> | null = null

  function resetQuestSeries() {
    questSeries.value = []
    seriesLoading.value = false
    seriesFailed.value = false
    seriesAttempted = false
    seriesInFlight = null
  }

  // Account changes invalidate both cached rows and requests from the old session.
  function setQuestAccount(accountId: string | null) {
    if (questAccountId.value === accountId) return
    notificationGeneration++
    notifications.reset()
    void cancelKeepAliveAndStopGame()
    resetOrbsState()
    questAccountId.value = accountId
    queueStartRevision++
    preparingQueuedQuestId.value = null
    questsFetchGeneration++
    questsFetchInFlight = null
    resetQuestSeries()
    quests.value = []
    excludedQuests.value = []
    questEnrollmentBlockedUntil.value = null
    lastQuestsFetchTime.value = 0
    loading.value = false
    refreshing.value = false
    hasLoadedQuests.value = false
    error.value = null
  }

  async function fetchQuests(silent = false, force = false) {
    // Manual refresh and polling share a request, so an older response cannot
    // replace newer data or finish another request's loading indicator.
    if (questsFetchInFlight) {
      if (!silent) {
        loading.value = !hasLoadedQuests.value && quests.value.length === 0
        refreshing.value = !loading.value
      }
      return questsFetchInFlight
    }
    if (!force && quests.value.length > 0) {
      const now = Date.now()
      // 30 minutes cache
      if (now - lastQuestsFetchTime.value < 30 * 60 * 1000) {
        console.log('Using cached quests list')
        return true
      }
    }

    const generation = questsFetchGeneration
    if (!silent) {
      loading.value = !hasLoadedQuests.value && quests.value.length === 0
      refreshing.value = !loading.value
    }
    error.value = null
    const request = (async () => {
      try {
        console.log('Fetching quests from API...')
        const response = await getQuestsFull()
        if (generation !== questsFetchGeneration) return false
        // Keep unchanged quest props stable; keyed cards retain their local state
        // and only cards whose server data changed need to update.
        const previous = new Map(quests.value.map(quest => [quest.id, quest]))
        const next = response.quests.map(quest => {
          const existing = previous.get(quest.id)
          return existing && JSON.stringify(existing) === JSON.stringify(quest) ? existing : quest
        })
        if (next.length !== quests.value.length || next.some((quest, index) => quest !== quests.value[index])) {
          quests.value = next
        }
        excludedQuests.value = response.excluded_quests || []
        questEnrollmentBlockedUntil.value = response.quest_enrollment_blocked_until || null
        lastQuestsFetchTime.value = Date.now()
        hasLoadedQuests.value = true
        return true
      } catch (e) {
        if (generation === questsFetchGeneration) {
          error.value = e instanceof Error ? e.message : String(e)
        }
        return false
      } finally {
        if (generation === questsFetchGeneration) {
          loading.value = false
          refreshing.value = false
        }
      }
    })()
    questsFetchInFlight = request
    try {
      return await request
    } finally {
      if (questsFetchInFlight === request) questsFetchInFlight = null
    }
  }

  async function fetchQuestSeries(force = false) {
    if (!questAccountId.value) return
    if (seriesInFlight) return seriesInFlight
    if (!force && seriesAttempted) return

    const generation = questsFetchGeneration
    seriesAttempted = true
    seriesLoading.value = true
    const request = (async () => {
      try {
        const series = await getQuestSeries()
        if (generation !== questsFetchGeneration) return
        questSeries.value = series
        seriesFailed.value = false
      } catch {
        if (generation === questsFetchGeneration) seriesFailed.value = true
      } finally {
        if (generation === questsFetchGeneration) seriesLoading.value = false
      }
    })()
    seriesInFlight = request
    try {
      await request
    } finally {
      if (seriesInFlight === request) seriesInFlight = null
    }
  }

  let orbsFetchGeneration = 0
  let orbsSummaryAttempted = false
  let orbsFetchInFlight: Promise<void> | null = null

  async function fetchOrbsSummary(force = false) {
    const generationAtStart = orbsFetchGeneration
    if (!showOrbsBalance.value && !force) return
    if (orbsFetchInFlight) return orbsFetchInFlight
    // Bootstrap and the persistent shell share one attempt per account. A
    // failed endpoint is retried only through an explicit manual refresh.
    if (!force && orbsSummaryAttempted) return
    orbsSummaryAttempted = true

    orbsBalanceLoading.value = true
    orbsTotalRedeemedLoading.value = true
    orbsBalanceError.value = null
    orbsTotalRedeemedError.value = null
    const balanceRequest = (async () => {
      try {
        const balance = await getVirtualCurrencyBalance()
        if (generationAtStart !== orbsFetchGeneration) return
        orbsBalance.value = balance
        orbsBalanceFetchedAt.value = new Date().toISOString()
      } catch (e) {
        if (generationAtStart !== orbsFetchGeneration) return
        orbsBalanceError.value = commandErrorMessage(e)
        throw e
      } finally {
        if (generationAtStart === orbsFetchGeneration) orbsBalanceLoading.value = false
      }
    })()
    const redeemedRequest = (async () => {
      try {
        const redeemed = await getVirtualCurrencyTotalRedeemed()
        if (generationAtStart !== orbsFetchGeneration) return
        orbsTotalRedeemed.value = redeemed
        orbsTotalRedeemedFetchedAt.value = new Date().toISOString()
      } catch (e) {
        if (generationAtStart !== orbsFetchGeneration) return
        orbsTotalRedeemedError.value = commandErrorMessage(e)
        throw e
      } finally {
        if (generationAtStart === orbsFetchGeneration) orbsTotalRedeemedLoading.value = false
      }
    })()
    const request = Promise.allSettled([balanceRequest, redeemedRequest]).then(results => {
      if (generationAtStart !== orbsFetchGeneration) return
      const failure = results.find(result => result.status === 'rejected')
      if (failure?.status === 'rejected') throw failure.reason
    })
    orbsFetchInFlight = request
    try {
      await request
    } finally {
      if (orbsFetchInFlight === request) orbsFetchInFlight = null
    }
  }

  function resetOrbsState() {
    orbsFetchGeneration++
    orbsSummaryAttempted = false
    orbsFetchInFlight = null
    orbsBalance.value = null
    orbsBalanceFetchedAt.value = null
    orbsBalanceLoading.value = false
    orbsBalanceError.value = null
    orbsTotalRedeemed.value = null
    orbsTotalRedeemedFetchedAt.value = null
    orbsTotalRedeemedLoading.value = false
    orbsTotalRedeemedError.value = null
  }

  // Post-quest keep-alive machinery. A scheduled teardown keeps the quest ID
  // claimed (`activeQuestId`, `completionClaimedFor`) so neither polling nor a
  // late completion event can run cleanup twice, and a user Stop stays
  // functional: `stop()` cancels the pending timer and tears down immediately.
  let keepAliveTimer: ReturnType<typeof setTimeout> | null = null
  let keepAliveQuestId: string | null = null
  let keepAliveGeneration = 0
  const keepAliveEndsAt = ref<number | null>(null)

  function cancelKeepAlive(): void {
    if (keepAliveTimer !== null) {
      clearTimeout(keepAliveTimer)
      keepAliveTimer = null
    }
    keepAliveQuestId = null
    keepAliveEndsAt.value = null
    keepAliveGeneration++
  }

  // Cancels a pending keep-alive and closes the game it was holding open:
  // with the timer gone, nothing else would ever tear it down. No-op when no
  // keep-alive is pending, so an in-flight quest is never touched.
  async function cancelKeepAliveAndStopGame(): Promise<void> {
    if (keepAliveQuestId === null) {
      cancelKeepAlive()
      return
    }
    const exe = activeGameExe.value
    cancelKeepAlive()
    if (!exe) return
    try {
      await stopSimulatedGame(exe)
    } catch (cleanupError) {
      console.error('Failed to close the game held open by keep-alive:', cleanupError)
      return
    }
    if (activeGameExe.value === exe) activeGameExe.value = null
  }

  // Webview timers clamp delays above ~2^31 ms, so long keep-alives wait in
  // timer-safe chunks and re-check the configured end time before tearing
  // down (a clamped or early-firing timer must not close the game sooner).
  const KEEP_ALIVE_MAX_TIMER_MS = 2_147_000_000

  function scheduleKeepAliveTeardown(questId: string, teardown: () => Promise<unknown>): boolean {
    if (!postQuestKeepAliveEnabled.value || !activeGameExe.value) return false
    if (keepAliveQuestId === questId) return true
    cancelKeepAlive()
    const minutes = resolveGameIdleDuration(postQuestKeepAlive.value)
    keepAliveQuestId = questId
    keepAliveEndsAt.value = Date.now() + minutes * 60_000
    const generation = keepAliveGeneration
    const wait = (remainingMs: number) => {
      keepAliveTimer = setTimeout(() => {
        keepAliveTimer = null
        if (generation !== keepAliveGeneration) return
        const leftMs = (keepAliveEndsAt.value ?? 0) - Date.now()
        if (leftMs > 0) {
          wait(Math.min(leftMs, KEEP_ALIVE_MAX_TIMER_MS))
          return
        }
        keepAliveQuestId = null
        keepAliveEndsAt.value = null
        // A single quest can become the queue head during the wait. Resolve
        // its completion path now so newly queued tasks survive and advance.
        if (isQueueRunning.value && questQueue.value[0]?.id === questId) {
          void completeQueuedQuest(questId)
        } else {
          void teardown()
        }
      }, Math.min(remainingMs, KEEP_ALIVE_MAX_TIMER_MS))
    }
    wait(minutes * 60_000)
    return true
  }

  /** Closes a completed quest's native game connection, returning the failure detail instead of throwing. */
  async function stopQuestGameConnection(): Promise<string | null> {
    const completedExecutable = activeGameExe.value
    try {
      if (completedExecutable && gameQuestMode.value === 'simulate') {
        await stopSimulatedGame(completedExecutable)
        await emit('event_disconnect')
      }
      await stopGameSimulationUsage()
      return null
    } catch (cleanupError) {
      return cleanupError instanceof Error ? cleanupError.message : String(cleanupError)
    }
  }

  async function completeActiveQuest(questId: string) {
    // Claim completion and null the active ID before the awaited cleanup:
    // stop() relies on `completingQuestId && !activeQuestId` to skip
    // already-owned cleanup, and the completed head must not look startable
    // while history finishes.
    completingQuestId.value = questId
    activeQuestId.value = null
    const cleanupError = await stopQuestGameConnection()
    if (cleanupError !== null) {
      activeQuestId.value = questId
      error.value = cleanupError
      stopProgressSimulation()
      cleanupListeners()
      stopPolling()
      completingQuestId.value = null
      return
    }
    // Normal single quest completion
    activeQuestType.value = null
    activeQuestProgress.value = 0
    activeQuestTargetDuration.value = 0
    activeGameExe.value = null
    localProgress.value = 0
    stopProgressSimulation()
    completingQuestId.value = null

    void fetchQuests(true, true)
    cleanupListeners()
    stopPolling()
  }

  async function completeQueuedQuest(questId: string) {
    completingQuestId.value = questId
    // Same ordering contract as completeActiveQuest: null the ID before the
    // awaited cleanup.
    activeQuestId.value = null
    const cleanupError = await stopQuestGameConnection()
    if (cleanupError !== null) {
      // Keep the queue in place until both native activity and its history
      // segment have been finalized. The user can retry cleanup with Stop.
      activeQuestId.value = questId
      error.value = cleanupError
      isQueueRunning.value = false
      stopProgressSimulation()
      cleanupListeners()
      stopPolling()
      completingQuestId.value = null
      return
    }

    const completedIndex = questQueue.value.findIndex(item => item.id === questId)
    if (completedIndex >= 0) questQueue.value.splice(completedIndex, 1)
    activeQuestType.value = null
    activeQuestProgress.value = 0
    activeQuestTargetDuration.value = 0
    activeGameExe.value = null
    localProgress.value = 0
    stopProgressSimulation()
    cleanupListeners()
    stopPolling()
    completingQuestId.value = null
    void fetchQuests(true, true)
    if (isQueueRunning.value) scheduleNextQueuedQuest()
  }

  async function finishQueuedQuest(questId: string) {
    if (stopping.value) return
    if (!isQueueRunning.value || questQueue.value[0]?.id !== questId || activeQuestId.value !== questId) return
    if (completionClaimedFor === questId) return
    completionClaimedFor = questId
    notifications.completed(questId)
    // While keep-alive holds the game open the quest stays the locked queue
    // head; the queue advances only after the delayed teardown closes it.
    if (scheduleKeepAliveTeardown(questId, () => completeQueuedQuest(questId))) return
    await completeQueuedQuest(questId)
  }

  async function checkActiveQuestStatus() {
    if (stopping.value) return
    if (!activeQuestId.value) return
    const quest = quests.value.find(q => q.id === activeQuestId.value)
    if (!quest) return

    // Check completion
    if (quest.user_status?.completed_at) {
      // If queue is running, handle transition to next quest instead of full stop
      if (isQueueRunning.value && questQueue.value.length > 0) {
        console.log('Queue item completed detected via polling.')
        await finishQueuedQuest(quest.id)
        return
      }

      console.log('Quest completed detected via polling.')
      if (completionClaimedFor === quest.id) return
      completionClaimedFor = quest.id
      notifications.completed(quest.id)
      activeQuestProgress.value = 100
      // Polling stays alive during keep-alive: the claim plus the scheduled
      // quest ID make repeated ticks no-ops, and stop() remains the
      // user-facing immediate exit.
      if (scheduleKeepAliveTeardown(quest.id, () => stop('all'))) return
      await stop()
      stopPolling()
      return
    }

    // Update progress
    const progressObj = quest.user_status?.progress
    let currentSeconds = 0
    if (progressObj && typeof progressObj === 'object') {
      const vals = Object.values(progressObj as Record<string, { value?: number }>)
      if (vals.length > 0 && vals[0]?.value) currentSeconds = vals[0].value
    }

    const target = activeQuestTargetDuration.value
    if (target > 0) {
      const pct = (currentSeconds / target) * 100
      activeQuestProgress.value = pct
    }
  }

  function startPolling() {
    if (pollingTimer) clearInterval(pollingTimer)
    // Use user-configurable game polling interval (in seconds, convert to ms)
    const intervalMs = gamePollingInterval.value * 1000
    pollingTimer = setInterval(async () => {
      // Serialize ticks: when a previous tick is still awaiting `fetchQuests`
      // or completion cleanup, skip this one instead of overlapping it.
      if (pollingInFlight) return
      pollingInFlight = true
      try {
        await fetchQuests(true, true)
        await checkActiveQuestStatus()
      } finally {
        pollingInFlight = false
      }
    }, intervalMs)
  }

  function stopPolling() {
    if (pollingTimer) {
      clearInterval(pollingTimer)
      pollingTimer = null
    }
    pollingInFlight = false
    completionClaimedFor = null
  }

  // --- Local Progress Simulation ---
  function startProgressSimulation(speed: number) {
    stopProgressSimulation() // Clear any existing
    simCurrentSpeed = speed
    simLastTime = Date.now()
    localProgress.value = activeQuestProgress.value

    // Loop
    const loop = () => {
      if (!activeQuestId.value || activeQuestProgress.value >= 100) {
        stopProgressSimulation()
        return
      }

      const now = Date.now()
      const deltaSeconds = (now - simLastTime) / 1000
      simLastTime = now

      const targetSeconds = activeQuestTargetDuration.value
      if (targetSeconds > 0) {
        const addedPercent = (deltaSeconds * simCurrentSpeed / targetSeconds) * 100
        localProgress.value += addedPercent
      }

      // Clamp logic:
      // Always at least activeQuestProgress (blue bar)
      // Never more than 100
      localProgress.value = Math.max(localProgress.value, activeQuestProgress.value)
      localProgress.value = Math.min(localProgress.value, 100)

      simAnimationFrame = requestAnimationFrame(loop)
    }

    simAnimationFrame = requestAnimationFrame(loop)
  }

  function stopProgressSimulation() {
    if (simAnimationFrame !== null) {
      cancelAnimationFrame(simAnimationFrame)
      simAnimationFrame = null
    }
  }

  // Watch activeQuestProgress to re-anchor local progress
  // If backend reports new progress (blue bar jumps), update local (green bar) to ensure it's not lagging behind
  watch(activeQuestProgress, (newVal) => {
    localProgress.value = Math.max(localProgress.value, newVal)
  })

  // Update a quest's enrollment status locally (no full refresh)
  function updateQuestEnrollment(questId: string, enrolledAt: string) {
    const questIndex = quests.value.findIndex(q => q.id === questId)
    if (questIndex !== -1) {
      const quest = quests.value[questIndex]
      // Create new user_status or update existing one
      quests.value[questIndex] = {
        ...quest,
        user_status: {
          ...quest.user_status,
          enrolled_at: enrolledAt,
          completed_at: quest.user_status?.completed_at || null,
          claimed_at: quest.user_status?.claimed_at || null,
          progress: quest.user_status?.progress || {}
        }
      }
    }
  }

  async function startVideo(questId: string, secondsNeeded: number, initialProgress: number) {
    if (updateFinished) return
    const startEpoch = updateStartEpoch
    const notificationEpoch = notificationGeneration
    startingQuestId.value = questId
    try {
      const progressPct = (secondsNeeded > 0) ? (initialProgress / secondsNeeded) * 100 : 0

      if (gameQuestMode.value === 'phoenix') {
        const profile = await syncSimulationClientVersion()
        if (!canContinueStart(startEpoch)) {
          await rollbackSimulationClientProfile(profile.id)
          return
        }
      }
      if (gameQuestMode.value === 'cdp') {
        // CDP mode: use Discord's internal api.post() for video progress
        await startCdpQuest(questId, 'video', '', '', secondsNeeded, initialProgress, cdpPort.value)
      } else {
        console.log(`[startVideo] mode=${gameQuestMode.value} speed=${speedMultiplier.value}x interval=${heartbeatInterval.value}s`)
        await startVideoQuest(questId, secondsNeeded, progressPct, speedMultiplier.value, heartbeatInterval.value)
      }

      if (!canContinueStart(startEpoch)) {
        await restoreInterruptedQuest(questId, 'video', progressPct, secondsNeeded, notificationEpoch)
        return
      }
      activeQuestId.value = questId
      activeQuestType.value = 'video'
      activeQuestProgress.value = progressPct
      activeQuestTargetDuration.value = secondsNeeded

      // CDP video progress is server-enforced real-time; don't inflate local simulation
      startProgressSimulation(gameQuestMode.value === 'cdp' ? 1.0 : speedMultiplier.value)
      setupListeners()
      notifyStarted(questId, notificationEpoch, secondsNeeded - initialProgress, gameQuestMode.value === 'cdp' ? 1 : speedMultiplier.value)
    } catch (e) {
      error.value = e instanceof Error ? e.message : String(e)
      throw e
    } finally {
      startingQuestId.value = null
    }
  }

  async function startStream(questId: string, streamKey: string, secondsNeeded: number, initialProgress: number) {
    if (updateFinished) return
    const startEpoch = updateStartEpoch
    const notificationEpoch = notificationGeneration
    startingQuestId.value = questId
    try {
      const progressPct = (secondsNeeded > 0) ? (initialProgress / secondsNeeded) * 100 : 0
      if (gameQuestMode.value === 'phoenix') {
        const profile = await syncSimulationClientVersion()
        if (!canContinueStart(startEpoch)) {
          await rollbackSimulationClientProfile(profile.id)
          return
        }
      }
      await startStreamQuest(questId, streamKey, secondsNeeded, progressPct)
      if (!canContinueStart(startEpoch)) {
        await restoreInterruptedQuest(questId, 'stream', progressPct, secondsNeeded, notificationEpoch)
        return
      }
      activeQuestId.value = questId
      activeQuestType.value = 'stream'
      activeQuestProgress.value = progressPct
      activeQuestTargetDuration.value = secondsNeeded

      startProgressSimulation(1.0)
      setupListeners()
      notifyStarted(questId, notificationEpoch, secondsNeeded - initialProgress)
    } catch (e) {
      error.value = e instanceof Error ? e.message : String(e)
      throw e
    } finally {
      startingQuestId.value = null
    }
  }

  async function startPlay(quest: Quest, secondsNeeded: number, initialProgress: number, selectedExeName?: string) {
    if (updateFinished) return
    const startEpoch = updateStartEpoch
    const notificationEpoch = notificationGeneration
    startingQuestId.value = quest.id
    error.value = null
    let appliedProfileId: string | undefined
    let preserveActiveState = false
    // Remember the request so a soft error can offer "switch to CDP and retry".
    lastPlayRequest.value = { quest, secondsNeeded, initialProgress, selectedExeName }
    try {
      // 1. Get Application ID
      const appId = quest.config.application?.id
      if (!appId) throw new Error('Quest missing application ID')
      const appName = quest.config.application?.name || quest.config.messages.game_title || 'Game'
      const progressPct = secondsNeeded > 0 ? (initialProgress / secondsNeeded) * 100 : 0
      const startHistory = () => startGameSimulationUsage(appId, appName)
      const restore = (executable?: string) => restoreInterruptedQuest(
        quest.id, 'game', progressPct, secondsNeeded, notificationEpoch, { startHistory, executable }
      )

      // Phoenix uses the selected local client profile with direct API calls.
      // The legacy heartbeat and Electron-compatible process paths remain
      // separate for existing installations.
      if (gameQuestMode.value === 'cdp') {
        // CDP mode - inject into Discord client, no game simulation needed
        console.log(`Starting game quest via CDP for AppID: ${appId}`)
        await startCdpQuest(
          quest.id,
          'play',
          appId,
          appName,
          secondsNeeded,
          initialProgress,
          cdpPort.value
        )
        if (!canContinueStart(startEpoch)) {
          await restore()
          return
        }

        activeQuestId.value = quest.id
        activeQuestType.value = 'game'
        activeQuestProgress.value = progressPct
        activeQuestTargetDuration.value = secondsNeeded

        startProgressSimulation(1.0)
        setupListeners()

      } else if (gameQuestMode.value === 'phoenix') {
        console.log(`Starting Phoenix simulation for AppID: ${appId}`)
        appliedProfileId = (await syncSimulationClientVersion()).id
        if (!canContinueStart(startEpoch)) {
          await rollbackSimulationClientProfile(appliedProfileId)
          return
        }
        activeQuestId.value = quest.id
        activeQuestType.value = 'game'
        activeQuestProgress.value = progressPct
        activeQuestTargetDuration.value = secondsNeeded
        startProgressSimulation(1.0)
        setupListeners()
        await startGameHeartbeatQuest(
          quest.id,
          appId,
          secondsNeeded,
          progressPct
        )
        if (!canContinueStart(startEpoch)) {
          await restore()
          return
        }

      } else if (gameQuestMode.value === 'heartbeat') {
        // [LEGACY] Direct heartbeat mode - no game simulation needed
        console.log(`Starting game quest via direct heartbeat for AppID: ${appId}`)

        activeQuestId.value = quest.id
        activeQuestType.value = 'game'
        activeQuestProgress.value = progressPct
        activeQuestTargetDuration.value = secondsNeeded
        startProgressSimulation(1.0)
        setupListeners()
        await startGameHeartbeatQuest(
          quest.id,
          appId,
          secondsNeeded,
          progressPct
        )
        if (!canContinueStart(startEpoch)) {
          await restore()
          return
        }

      } else {
        // Simulate mode - original behavior
        // 2. Fetch detectable games to find executable name
        // Use cached list if available
        const gamesList = await getDetectableGames()
        if (!canContinueStart(startEpoch)) return
        const game = gamesList.find(g => g.id === appId)
        if (!game) throw new Error(`Game not found in Discord's detectable list (AppID: ${appId})`)

        // Resolve a platform-compatible executable. On Windows/macOS this stays
        // win32-first; on Linux a native `linux` executable is preferred and a
        // win32-only game raises a recoverable soft error steering the user to
        // CDP mode (a Windows binary can't be process-simulated on Linux).
        // Await rather than reading the ref: capabilities load fire-and-forget
        // at store creation, and a null descriptor here would fall back to
        // 'win32' and happily accept a Windows executable on Linux — exactly
        // the case the soft error below exists to prevent. Resolves instantly
        // once loaded.
        const caps = await initPlatformCapabilities()
        if (!canContinueStart(startEpoch)) return
        if (!caps) {
          throw new Error('Unable to determine platform capabilities. Please try again.')
        }
        const hostOs = caps.os
        const resolution = resolveSimulationExecutable(game.executables, hostOs, selectedExeName)
        if (resolution.kind === 'win32_only_on_linux') {
          softError.value = {
            code: 'SIMULATION_EXECUTABLE_OS_UNSUPPORTED',
            message: `"${game.name}" only provides a Windows executable, which cannot be process-simulated on Linux. Switch to CDP mode to complete this quest.`,
            gameName: game.name,
            questId: quest.id,
            recommendedMode: 'cdp',
            recoverable: true,
          }
          if (isQueueRunning.value) queuePauseReason.value = 'simulation_incompatible'
          return
        }
        if (resolution.kind === 'not_found') {
          softError.value = {
            code: 'SIMULATION_EXECUTABLE_NOT_FOUND',
            message: `No compatible executable definition for game ${game.name}. Switch to CDP mode to complete this quest.`,
            gameName: game.name,
            questId: quest.id,
            recommendedMode: 'cdp',
            recoverable: true,
          }
          if (isQueueRunning.value) queuePauseReason.value = 'simulation_incompatible'
          return
        }
        const exeName = resolution.executable.name

        // Commit the selected request identity only after the host and game
        // executable have passed compatibility checks. Unsupported process
        // simulations therefore cannot leave a Phoenix/Electron identity
        // behind for a later request.
        const profile = await syncSimulationClientVersion()
        appliedProfileId = profile.id
        if (!canContinueStart(startEpoch)) {
          await rollbackSimulationClientProfile(profile.id)
          return
        }

        console.log(`Starting simulated game for ${game.name} (${exeName})...`)

        // 3. Resolve the configured simulation directory once so create and
        // run always use the same path for this quest.
        const installPath = await initSimulationPath()
        if (!canContinueStart(startEpoch)) {
          await rollbackSimulationClientProfile(appliedProfileId)
          return
        }

        // 4. Create simulated game executable
        await createSimulatedGame(installPath, exeName, appId)
        if (!canContinueStart(startEpoch)) {
          await rollbackSimulationClientProfile(appliedProfileId)
          return
        }
        activeGameExe.value = exeName

        // 5. Run simulated game
        await runSimulatedGame(game.name, installPath, exeName, appId)
        if (!canContinueStart(startEpoch)) {
          await restore(exeName)
          await rollbackSimulationClientProfile(appliedProfileId)
          return
        }

        // 6. Connect RPC
        const activity = {
          app_id: appId,
          state: "In Game",
          details: `Playing ${game.name}`,
          largeImageKey: "logo",
          largeImageText: game.name,
          timestamp: Date.now()
        }

        try {
          await connectToDiscordRpc(JSON.stringify(activity), 'connect')
        } catch (e) {
          if (canContinueStart(startEpoch)) throw e
        }
        if (!canContinueStart(startEpoch)) {
          await restore(exeName)
          await rollbackSimulationClientProfile(appliedProfileId)
          return
        }

        // 7. Update state
        activeQuestId.value = quest.id
        activeQuestType.value = 'game'
        activeQuestProgress.value = progressPct
        activeQuestTargetDuration.value = secondsNeeded

        startProgressSimulation(1.0)

        // Start polling for Play quests (no backend events)
        setupListeners()
        startPolling()
      }
      try {
        await startHistory()
        if (!canContinueStart(startEpoch)) {
          await rollbackSimulationClientProfile(appliedProfileId)
          return
        }
      } catch (historyError) {
        if (!canContinueStart(startEpoch)) {
          await rollbackSimulationClientProfile(appliedProfileId)
          return
        }
        // A quest must not keep running without its account-scoped history
        // segment: roll back the started work and fail the start so the UI does
        // not report success for a simulation that cannot be recorded.
        try {
          await teardownQuestSimulation()
        } catch (cleanupError) {
          preserveActiveState = true
          const detail = historyError instanceof Error ? historyError.message : String(historyError)
          throw new Error(`Failed to start game simulation history: ${detail}; cleanup failed: ${cleanupError}`)
        }
        const detail = historyError instanceof Error ? historyError.message : String(historyError)
        throw new Error(`Failed to start game simulation history: ${detail}`)
      }
      notifyStarted(quest.id, notificationEpoch, secondsNeeded - initialProgress, 1, quest)
    } catch (e) {
      if (!canContinueStart(startEpoch)) {
        await rollbackSimulationClientProfile(appliedProfileId)
        return
      }
      error.value = e instanceof Error ? e.message : String(e)
      if (gameQuestMode.value === 'simulate' && !activeQuestId.value && appliedProfileId) {
        await invoke('clear_simulation_client_version', {
          expectedClientId: appliedProfileId,
        }).catch(() => undefined)
      }
      if (activeQuestId.value === quest.id && !preserveActiveState) {
        activeQuestId.value = null
        activeQuestType.value = null
        activeQuestProgress.value = 0
        activeQuestTargetDuration.value = 0
        stopProgressSimulation()
        cleanupListeners()
      }
      if (preserveActiveState) {
        stopProgressSimulation()
        cleanupListeners()
      }
      // Clean up if started (only for simulate mode)
      if (activeGameExe.value) {
        const executable = activeGameExe.value
        try {
          await stopSimulatedGame(executable)
          activeGameExe.value = null
        } catch (cleanupError) {
          error.value += `. Game cleanup also failed: ${String(cleanupError)}`
          activeQuestId.value = quest.id
          activeQuestType.value = 'game'
          activeQuestProgress.value = secondsNeeded > 0 ? (initialProgress / secondsNeeded) * 100 : 0
          activeQuestTargetDuration.value = secondsNeeded
        }
        await emit('event_disconnect').catch(() => undefined)
      }
      throw e
    } finally {
      startingQuestId.value = null
    }
  }

  async function startActivity(quest: Quest) {
    if (updateFinished) return
    const startEpoch = updateStartEpoch
    const notificationEpoch = notificationGeneration
    startingQuestId.value = quest.id
    error.value = null
    try {
      // Activity quests require CDP mode
      if (!cdpAvailable.value) {
        throw new Error('Activity quests require CDP mode. Please start Discord with --remote-debugging-port and enable CDP in Settings.')
      }

      // Get checkpoint count from task config (default 3)
      const tasks = quest.config.task_config_v2?.tasks ?? quest.config.task_config?.tasks
      const activityTaskEntry = tasks ? Object.entries(tasks).find(([key, task]) =>
        (task.type || key) === 'ACHIEVEMENT_IN_ACTIVITY'
      ) : null
      const activityTaskKey = activityTaskEntry?.[0]
      const activityTask = activityTaskEntry?.[1] ?? null
      if (!activityTaskEntry || !activityTask) {
        throw new Error('Quest does not contain a supported checkpoint Activity task')
      }
      const checkpointCount = activityTask?.target || 3
      const currentProgress = quest.user_status?.progress
      const currentCheckpointValue = activityTaskKey && currentProgress?.[activityTaskKey]?.value != null
        ? currentProgress[activityTaskKey].value ?? 0
        : Object.values(currentProgress ?? {})[0]?.value ?? 0
      const completedCheckpoints = Math.min(
        checkpointCount,
        Math.max(0, Math.floor(currentCheckpointValue))
      )
      const remainingCheckpointCount = Math.max(0, checkpointCount - completedCheckpoints)

      if (remainingCheckpointCount === 0) {
        throw new Error('Activity quest already has all checkpoints submitted. Refresh quests or claim the reward in Discord.')
      }

      // Generate random checkpoint times within [min, max] range
      const min = activityCheckpointMin.value
      const max = activityCheckpointMax.value
      const allCheckpointTimes: number[] = []
      for (let i = 0; i < checkpointCount; i++) {
        allCheckpointTimes.push(Math.floor(Math.random() * (max - min + 1)) + min)
      }
      const checkpointTimes = allCheckpointTimes.slice(completedCheckpoints)
      const totalSeconds = allCheckpointTimes.reduce((sum, t) => sum + t, 0)
      const remainingSeconds = checkpointTimes.reduce((sum, t) => sum + t, 0)
      const progressPct = checkpointCount > 0 ? (completedCheckpoints / checkpointCount) * 100 : 0

      console.log(`Starting activity quest via CDP: completed=${completedCheckpoints}/${checkpointCount}, remaining=${remainingCheckpointCount}, times=[${checkpointTimes.join(', ')}], remaining=${remainingSeconds}s, estimatedTotal=${totalSeconds}s`)

      const appId = quest.config.application?.id || ''
      const appName = quest.config.application?.name || quest.config.messages?.quest_name || 'Activity'

      await startCdpQuest(
        quest.id,
        'activity',
        appId,
        appName,
        totalSeconds,
        completedCheckpoints,
        cdpPort.value,
        checkpointTimes
      )
      if (!canContinueStart(startEpoch)) {
        await restoreInterruptedQuest(quest.id, 'activity', progressPct, totalSeconds, notificationEpoch)
        return
      }

      activeQuestId.value = quest.id
      activeQuestType.value = 'activity'
      activeQuestProgress.value = progressPct
      activeQuestTargetDuration.value = totalSeconds

      startProgressSimulation(1.0)
      setupListeners()

      notifyStarted(quest.id, notificationEpoch, remainingSeconds, 1, quest)
    } catch (e) {
      error.value = e instanceof Error ? e.message : String(e)
      throw e
    } finally {
      startingQuestId.value = null
    }
  }

  async function startPlayActivity(quest: Quest, secondsNeeded: number, initialProgress: number) {
    if (updateFinished) return
    const startEpoch = updateStartEpoch
    const notificationEpoch = notificationGeneration
    startingQuestId.value = quest.id
    error.value = null
    let preserveActiveState = false
    try {
      const appId = quest.config.application?.id
      if (!appId) throw new Error('Cloud game Activity quest is missing an application ID')
      const appName = quest.config.application?.name || quest.config.messages.game_title || 'Activity'
      const startHistory = () => startGameSimulationUsage(appId, appName)

      if (gameQuestMode.value === 'cdp' && !cdpAvailable.value) {
        throw new Error('CDP mode is selected but Discord CDP is not available')
      }
      if (gameQuestMode.value === 'phoenix') {
        await syncSimulationClientVersion()
      }

      const progressPct = playActivityProgressPercentage(initialProgress, secondsNeeded)

      console.log(
        `Starting PLAY_ACTIVITY quest: mode=${gameQuestMode.value}, progress=${initialProgress}/${secondsNeeded}s, heartbeat=${heartbeatInterval.value}s, polling=${gamePollingInterval.value}s`
      )

      activeQuestId.value = quest.id
      activeQuestType.value = 'activity'
      activeQuestProgress.value = progressPct
      activeQuestTargetDuration.value = secondsNeeded

      startProgressSimulation(1.0)
      setupListeners()

      await startPlayActivityQuest(
        quest.id,
        appId,
        secondsNeeded,
        initialProgress,
        gameQuestMode.value,
        cdpPort.value,
        heartbeatInterval.value,
        gamePollingInterval.value
      )
      if (!canContinueStart(startEpoch)) {
        await restoreInterruptedQuest(
          quest.id, 'activity', progressPct, secondsNeeded, notificationEpoch, { startHistory }
        )
        return
      }
      try {
        await startHistory()
        if (!canContinueStart(startEpoch)) return
      } catch (historyError) {
        if (!canContinueStart(startEpoch)) return
        // Roll back the already-started activity simulation; running it without
        // an account-scoped history segment would silently break accounting.
        const detail = historyError instanceof Error ? historyError.message : String(historyError)
        try {
          await teardownQuestSimulation()
        } catch (cleanupError) {
          preserveActiveState = true
          const cleanupDetail = cleanupError instanceof Error ? cleanupError.message : String(cleanupError)
          throw new Error(`Failed to start activity simulation history: ${detail}. Cleanup also failed: ${cleanupDetail}`)
        }
        throw new Error(`Failed to start activity simulation history: ${detail}`)
      }
      notifyStarted(quest.id, notificationEpoch, secondsNeeded - initialProgress, 1, quest)
    } catch (e) {
      if (!canContinueStart(startEpoch)) {
        acknowledgeStoppedQuest(quest.id)
        return
      }
      if (!preserveActiveState && activeQuestId.value === quest.id) {
        activeQuestId.value = null
        activeQuestType.value = null
        activeQuestProgress.value = 0
        activeQuestTargetDuration.value = 0
        localProgress.value = 0
        stopProgressSimulation()
        cleanupListeners()
      }
      error.value = e instanceof Error ? e.message : String(e)
      throw e
    } finally {
      startingQuestId.value = null
    }
  }

  /**
   * Roll back work started by `startPlay` when a later step fails, without
   * touching quest state that was never claimed. Used by the history-tracking
   * failure path, where a process/CDP session and Discord presence may already
   * be live for a start that is about to report an error.
   */
  async function teardownQuestSimulation() {
    const failures: string[] = []
    const exeToStop = activeGameExe.value
    if (gameQuestMode.value === 'simulate' && (exeToStop || activeQuestType.value === 'game')) {
      if (exeToStop) {
        try {
          await stopSimulatedGame(exeToStop)
          activeGameExe.value = null
        } catch (cleanupError) {
          failures.push(cleanupError instanceof Error ? cleanupError.message : String(cleanupError))
        }
      }
      try {
        await emit('event_disconnect')
      } catch (cleanupError) {
        failures.push(cleanupError instanceof Error ? cleanupError.message : String(cleanupError))
      }
    }
    try {
      await stopQuest()
    } catch (cleanupError) {
      failures.push(cleanupError instanceof Error ? cleanupError.message : String(cleanupError))
    }
    try {
      await stopGameSimulationUsage()
    } catch (cleanupError) {
      failures.push(cleanupError instanceof Error ? cleanupError.message : String(cleanupError))
    }

    if (failures.length > 0) throw new Error(failures.join('; '))

    activeQuestId.value = null
    activeQuestType.value = null
    activeQuestProgress.value = 0
    activeQuestTargetDuration.value = 0
    localProgress.value = 0
    stopProgressSimulation()
    cleanupListeners()
    stopPolling()
  }

  async function stop(scope: 'current' | 'all' = 'all'): Promise<boolean> {
    if (stopping.value || (scope === 'current' && !activeQuestId.value)) return false
    // Stop during keep-alive means "close it now": cancel the pending delayed
    // teardown and let this function do the immediate cleanup.
    cancelKeepAlive()
    const stoppedQuestId = activeQuestId.value
    notificationGeneration++
    notifications.abandonQueue()
    cancelQueueAdvance()
    queueStartRevision++
    preparingQueuedQuestId.value = null
    isQueueRunning.value = false
    stopDialogOpen.value = false

    // Completion already owns native cleanup; stopping the remaining queue
    // must not run the same cleanup a second time.
    if (completingQuestId.value && !stoppedQuestId) {
      questQueue.value = []
      return true
    }

    stopping.value = true
    let stoppedSuccessfully = false
    console.log('questsStore.stop() called')

    stopProgressSimulation()
    stopPolling()

    try {
      // Force Save Logic for Video Quests (skip in CDP mode — progress is server-managed)
      if (activeQuestId.value && activeQuestType.value === 'video' && activeQuestTargetDuration.value > 0 && gameQuestMode.value !== 'cdp') {
        try {
          const currentSeconds = (localProgress.value / 100) * activeQuestTargetDuration.value
          // Only force if we have significant progress
          if (currentSeconds > 0) {
            console.log(`Force submitting video progress: ${currentSeconds.toFixed(1)}s (ID: ${activeQuestId.value})`)
            await forceVideoProgress(activeQuestId.value, currentSeconds)
          }
        } catch (e) {
          console.error('Failed to force submit progress on stop:', e)
        }
      }

      let exeToStop = activeGameExe.value

      // Recovery: If activeGameExe is missing but we have a quest, try to find it
      // Only applies to simulate mode — CDP/heartbeat modes never create a real process
      if (!exeToStop && activeQuestId.value && activeQuestType.value === 'game' && gameQuestMode.value === 'simulate') {
        console.warn('activeGameExe is null, attempting to recover from activeQuestId...')
        const quest = quests.value.find(q => q.id === activeQuestId.value)
        if (quest && quest.config.application?.id) {
          try {
            const appId = quest.config.application.id
            const detectableGames = await fetchDetectableGames()
            const game = detectableGames.find(g => g.id === appId)
            if (game) {
              const winExe = game.executables.find(e => e.os === 'win32')
              if (winExe) {
                exeToStop = winExe.name
                console.log('Recovered executable name:', exeToStop)
              }
            }
          } catch (err) {
            console.error('Failed to recover executable name:', err)
          }
        }
      }

      // Stop simulated game if running (simulate mode only)
      if (exeToStop && gameQuestMode.value === 'simulate') {
        try {
          console.log(`Stopping simulated game: ${exeToStop}`)
          await stopSimulatedGame(exeToStop)
          // Disconnect RPC
          await emit('event_disconnect')
        } catch (e) {
          error.value = e instanceof Error ? e.message : String(e)
          return false
        }
        activeGameExe.value = null
      }

      try {
        await stopQuest()
      } catch (e) {
        error.value = e instanceof Error ? e.message : String(e)
        return false
      }
      try {
        await stopGameSimulationUsage()
      } catch (historyError) {
        error.value = historyError instanceof Error ? historyError.message : String(historyError)
        return false
      }

      if (scope === 'all') {
        questQueue.value = []
      } else {
        questQueue.value = questQueue.value.filter(item => item.id !== stoppedQuestId)
      }
      activeQuestId.value = null
      activeQuestType.value = null
      activeQuestProgress.value = 0
      activeQuestTargetDuration.value = 0
      localProgress.value = 0

      cleanupListeners()
      notifications.cancelActive()
      stoppedSuccessfully = true

      // Refresh quests to get latest status
      await fetchQuests(true, true)
      return true

    } finally {
      stopping.value = false
      if (stoppedSuccessfully && scope === 'current' && questQueue.value.length > 0) {
        isQueueRunning.value = true
        scheduleNextQueuedQuest()
      }
    }
  }

  function setupListeners() {
    cleanupListeners()
    errorClaimedFor = null

    console.log('Setting up quest progress listeners...')

    onQuestProgress((progress) => {
      console.log('Received quest-progress event:', progress)
      activeQuestProgress.value = progress
      // For Play quests, update local state or log since no direct feedback loop? 
      // Discord RPC is one-way, but we might listen to Discord Gateway for activity updates if needed.
      // But user_status updates come from backend polling or events.
    }).then((unlisten) => {
      progressUnlisten = unlisten
      console.log('Quest progress listener ready')
    })

    const listenedQuestId = activeQuestId.value
    onQuestComplete(async () => {
      console.log('Received quest-complete event')
      if (stopping.value) return
      if (!listenedQuestId || activeQuestId.value !== listenedQuestId) return

      // If queue is running, handle transition
      if (isQueueRunning.value && questQueue.value.length > 0) {
        await finishQueuedQuest(listenedQuestId)
      } else {
        if (completionClaimedFor === listenedQuestId) return
        completionClaimedFor = listenedQuestId
        notifications.completed(listenedQuestId)
        if (scheduleKeepAliveTeardown(listenedQuestId, () => completeActiveQuest(listenedQuestId))) return
        await completeActiveQuest(listenedQuestId)
      }
    }).then((unlisten) => {
      completeUnlisten = unlisten
      console.log('Quest complete listener ready')
    })

    onQuestError(async (err) => {
      if (!listenedQuestId || activeQuestId.value !== listenedQuestId) return
      if (errorClaimedFor === listenedQuestId) return
      errorClaimedFor = listenedQuestId
      notifications.failed()
      console.log('Received quest-error event:', err)
      updateStartEpoch++
      queueStartRevision++
      const failedQueuedQuest = isQueueRunning.value && questQueue.value[0]?.id === listenedQuestId
      // An errored quest is not a completed one; drop any pending keep-alive.
      cancelKeepAlive()
      const failedExecutable = activeGameExe.value
      if (failedExecutable && gameQuestMode.value === 'simulate') {
        await stopSimulatedGame(failedExecutable).catch(() => undefined)
        await emit('event_disconnect').catch(() => undefined)
      }
      await stopGameSimulationUsage().catch(() => undefined)
      error.value = err
      activeQuestId.value = null
      activeQuestType.value = null
      activeQuestProgress.value = 0
      activeQuestTargetDuration.value = 0
      activeGameExe.value = null
      localProgress.value = 0
      startingQuestId.value = null
      completingQuestId.value = null
      stopProgressSimulation()

      cleanupListeners()
      if (failedQueuedQuest && questQueue.value[0]?.id === listenedQuestId) {
        questQueue.value.splice(0, 1)
        isQueueRunning.value = false
        queuePauseReason.value = 'quest_error'
      } else if (isQueueRunning.value) {
        isQueueRunning.value = false
        queuePauseReason.value = 'quest_error'
        preparingQueuedQuestId.value = null
        cancelQueueAdvance()
      }
    }).then((unlisten) => {
      errorUnlisten = unlisten
      console.log('Quest error listener ready')
    })
  }

  function cleanupListeners() {
    stopPolling()
    clearTimeout(interruptedQuestCheck)
    interruptedQuestCheck = undefined
    if (progressUnlisten) {
      progressUnlisten()
      progressUnlisten = null
    }
    if (completeUnlisten) {
      completeUnlisten()
      completeUnlisten = null
    }
    if (errorUnlisten) {
      errorUnlisten()
      errorUnlisten = null
    }
  }

  function setSpeedMultiplier(speed: number) {
    speedMultiplier.value = speed
  }

  async function acceptQuestWrapper(questId: string) {
    try {
      await acceptQuest(questId)
      // Optimistic update
      updateQuestEnrollment(questId, new Date().toISOString())
    } catch (e) {
      error.value = e instanceof Error ? e.message : String(e)
      throw e
    }
  }

  async function acceptAllQuests(questIds: string[]) {
    error.value = null
    let successCount = 0
    let failCount = 0
    try {
      for (const id of questIds) {
        try {
          await acceptQuest(id)
          updateQuestEnrollment(id, new Date().toISOString())
          successCount++
          // Small delay to be nice to API
          await new Promise(r => setTimeout(r, 500))
        } catch (e) {
          console.error(`Failed to accept quest ${id}:`, e)
          failCount++
        }
      }
    } finally {
      if (failCount > 0) {
        error.value = `Accepted ${successCount} quests, failed ${failCount}`
      }
    }
  }


  // Refined Complete All Video:
  // We can't blocking-wait in the UI thread for 15 mins x N quests.
  // But we can start a "Queue Mode".
  const questQueue = ref<QueueItem[]>([])
  const preparingQueuedQuestId = ref<string | null>(null)
  let queueStartRevision = 0
  const isQueueRunning = ref(false)
  const lockedQueueQuestId = computed(() =>
    activeQuestId.value ?? startingQuestId.value ?? completingQuestId.value ?? preparingQueuedQuestId.value
  )
  const upcomingQuests = computed(() =>
    questQueue.value.filter(item => item.id !== lockedQueueQuestId.value)
  )
  const queueEditingDisabled = computed(() =>
    stopping.value || startingQuestId.value !== null || completingQuestId.value !== null || preparingQueuedQuestId.value !== null
  )

  function cancelQueueAdvance() {
    if (queueAdvanceTimer !== null) clearTimeout(queueAdvanceTimer)
    queueAdvanceTimer = null
  }

  function scheduleNextQueuedQuest() {
    cancelQueueAdvance()
    queueAdvanceTimer = setTimeout(() => {
      queueAdvanceTimer = null
      if (isQueueRunning.value) void processQueue()
    }, 2000)
  }

  function requestStop() {
    if (stopping.value || (!activeQuestId.value && questQueue.value.length === 0)) return
    if (activeQuestId.value && upcomingQuests.value.length === 0) {
      void stop('all').catch(stopError => { console.error('Failed to stop quests:', stopError) })
      return
    }
    stopDialogQuestId.value = activeQuestId.value
    stopDialogOpen.value = true
  }

  function removeQueuedQuest(questId: string): boolean {
    if (queueEditingDisabled.value || questId === lockedQueueQuestId.value) return false
    const index = questQueue.value.findIndex(item => item.id === questId)
    if (index < 0) return false
    questQueue.value.splice(index, 1)
    if (questQueue.value.length === 0) {
      notifications.abandonQueue()
      isQueueRunning.value = false
      cancelQueueAdvance()
    }
    return true
  }

  function moveQueuedQuest(questId: string, direction: -1 | 1): boolean {
    if (queueEditingDisabled.value) return false
    const upcoming = upcomingQuests.value
    const from = upcoming.findIndex(item => item.id === questId)
    const to = from + direction
    if (from < 0 || to < 0 || to >= upcoming.length) return false
    const fromIndex = questQueue.value.findIndex(item => item.id === upcoming[from].id)
    const toIndex = questQueue.value.findIndex(item => item.id === upcoming[to].id)
    const moved = questQueue.value[fromIndex]
    questQueue.value[fromIndex] = questQueue.value[toIndex]
    questQueue.value[toIndex] = moved
    return true
  }

  function reorderQueuedQuest(questId: string, targetQuestId: string, placement: 'before' | 'after'): boolean {
    if (queueEditingDisabled.value || questId === targetQuestId) return false
    const upcoming = upcomingQuests.value
    if (!upcoming.some(item => item.id === questId) || !upcoming.some(item => item.id === targetQuestId)) return false
    const from = questQueue.value.findIndex(item => item.id === questId)
    const target = questQueue.value.findIndex(item => item.id === targetQuestId)
    const insertion = target + (placement === 'after' ? 1 : 0) - (from < target ? 1 : 0)
    if (from === insertion) return false
    const [item] = questQueue.value.splice(from, 1)
    questQueue.value.splice(insertion, 0, item)
    return true
  }

  function clearUpcomingQueue() {
    if (queueEditingDisabled.value) return
    notifications.abandonQueue()
    questQueue.value = questQueue.value.filter(item => item.id === lockedQueueQuestId.value)
    if (questQueue.value.length === 0) {
      isQueueRunning.value = false
      cancelQueueAdvance()
    }
  }

  async function processQueue() {
    if (stopping.value || lockedQueueQuestId.value || updateFinished) return
    cancelQueueAdvance()
    if (questQueue.value.length === 0) {
      notifications.drained()
      isQueueRunning.value = false
      return
    }

    notifications.beginQueue()
    const revision = ++queueStartRevision
    isQueueRunning.value = true
    queuePauseReason.value = null
    try {
      preparingQueuedQuestId.value = questQueue.value[0].id
      const refreshed = await fetchQuests(true, true)
      // Stop/account changes invalidate pending refreshes before native startup.
      if (revision !== queueStartRevision || !isQueueRunning.value || stopping.value) return
      // Another entry point may have claimed execution while refresh was pending.
      if (activeQuestId.value || startingQuestId.value || completingQuestId.value) {
        isQueueRunning.value = false
        return
      }
      if (!refreshed) {
        isQueueRunning.value = false
        queuePauseReason.value = 'refresh_failed'
        return
      }
      while (questQueue.value.length > 0) {
        const queued = questQueue.value[0]
        preparingQueuedQuestId.value = queued.id
        const latest = quests.value.find(quest => quest.id === queued.id)
        if (!latest || !canQueueGroupMember(latest)) {
          notifications.skipped()
          questQueue.value.shift()
          continue
        }
        const task = firstStartableTask(latest)!
        const seconds = task.target!
        const progress = firstProgressValue(latest, task.key)
        // Keep the ID locked as ownership passes from refresh to native startup.
        startingQuestId.value = latest.id
        preparingQueuedQuestId.value = null
        if (isVideoTask(task)) {
          await startVideo(latest.id, seconds, progress)
        } else {
          await startPlay(latest, seconds, progress, queued.selectedExeName)
        }
        return // Existing completion handlers advance the serial queue.
      }
      notifications.drained()
      isQueueRunning.value = false
    } catch (e) {
      if (revision !== queueStartRevision) return
      error.value = e instanceof Error ? e.message : String(e)
      if (e instanceof Error && e.name === 'DiscordRpcUnavailableError') {
        isQueueRunning.value = false
        queuePauseReason.value = 'discord_rpc_unavailable'
        return
      }
      notifications.failed()
      questQueue.value.shift()
      if (isQueueRunning.value) scheduleNextQueuedQuest()
    } finally {
      if (revision === queueStartRevision) preparingQueuedQuestId.value = null
    }
  }

  function addGroupToQueue(ids: string[], selections = new Map<string, string>()): number {
    if (queueEditingDisabled.value) return 0
    let added = 0
    for (const id of new Set(ids)) {
      const quest = quests.value.find(item => item.id === id)
      if (!quest || !canQueueGroupMember(quest) || id === activeQuestId.value || questQueue.value.some(item => item.id === id)) continue
      const item: QueueItem = { ...quest, selectedExeName: selections.get(id) }
      if (activeQuestId.value) {
        if (addToQueueBehindActive(item)) added++
      } else {
        questQueue.value.push(item)
        added++
      }
    }
    return added
  }

  function removeQueuedQuests(ids: string[]): boolean {
    if (queueEditingDisabled.value) return false
    const members = new Set(ids)
    questQueue.value = questQueue.value.filter(item => item.id === lockedQueueQuestId.value || !members.has(item.id))
    if (!questQueue.value.length) {
      notifications.abandonQueue()
      isQueueRunning.value = false
      cancelQueueAdvance()
    }
    return true
  }

  async function stopGroup(ids: string[]): Promise<boolean> {
    if (!removeQueuedQuests(ids)) return false
    if (activeQuestId.value && ids.includes(activeQuestId.value)) return stop('current')
    return true
  }

  function addToQueueBehindActive(q: Quest): boolean {
    const activeId = activeQuestId.value
    if (queueEditingDisabled.value) return false
    if (!activeId || activeId === q.id || getQuestKind(q) === 'activity' || q.user_status?.completed_at) return false
    if (questQueue.value.some(item => item.id === q.id)) return false

    const activeQuest = quests.value.find(item => item.id === activeId)
    if (!activeQuest) return false

    // Manually started quests are not normally stored in the queue. Add the
    // active quest as the queue head so the existing completion flow advances
    // to newly queued quests once it finishes.
    if (questQueue.value[0]?.id !== activeId) {
      const activeIndex = questQueue.value.findIndex(item => item.id === activeId)
      if (activeIndex >= 0) {
        const [queuedActiveQuest] = questQueue.value.splice(activeIndex, 1)
        questQueue.value.unshift(queuedActiveQuest)
      } else {
        questQueue.value.unshift(activeQuest)
      }
    }

    questQueue.value.push(q)
    notifications.beginQueue()
    isQueueRunning.value = true
    return true
  }

  // We need to modify `onQuestComplete` to trigger next in queue.
  // See `setupListeners`.

  // --- Detectable Games Caching ---
  const detectableGames = ref<DetectableGame[]>([])
  const fetchingGames = ref(false)
  let detectableGamesInFlight: Promise<DetectableGame[]> | null = null

  async function getDetectableGames(force = false): Promise<DetectableGame[]> {
    if (detectableGamesInFlight) return detectableGamesInFlight
    if (!force && detectableGames.value.length > 0) {
      console.log('Returning cached detectable games')
      return detectableGames.value
    }

    fetchingGames.value = true
    const request = fetchDetectableGames().then(games => {
      detectableGames.value = games
      return games
    })
    detectableGamesInFlight = request
    try {
      console.log('Fetching detectable games from API...')
      await request
      console.log(`Fetched ${detectableGames.value.length} detectable games successfully.`)
      return detectableGames.value
    } catch (e) {
      console.error('Failed to fetch detectable games:', e)
      throw e
    } finally {
      detectableGamesInFlight = null
      fetchingGames.value = false
    }
  }

  let updateStartEpoch = 0
  let updateFinished: Promise<void> | undefined
  let finishUpdate: (() => void) | undefined
  let interruptedQuestCheck: ReturnType<typeof setTimeout> | undefined

  function canContinueStart(epoch: number) {
    return !updateFinished && updateStartEpoch === epoch
  }

  function pauseQueueForUpdate() {
    if (updateFinished) return
    updateFinished = new Promise(resolve => { finishUpdate = resolve })
    updateStartEpoch++
    queueStartRevision++
    cancelQueueAdvance()
    isQueueRunning.value = false
    preparingQueuedQuestId.value = null
  }

  function resumeActivityStartsAfterUpdate() {
    finishUpdate?.()
    finishUpdate = undefined
    updateFinished = undefined
  }

  // A native start can succeed while the installer is waiting for its stop.
  // Restore its controls only when installation returns and Rust still owns it.
  async function restoreInterruptedQuest(
    questId: string,
    type: NonNullable<typeof activeQuestType.value>,
    progress: number,
    duration: number,
    notificationEpoch: number,
    { startHistory, executable }: { startHistory?: () => Promise<boolean>; executable?: string } = {},
  ) {
    const isCurrent = () => notificationGeneration === notificationEpoch
      && (!activeQuestId.value || activeQuestId.value === questId)
    let needsHistory = Boolean(startHistory)
    let historyStarted = false

    function showControls() {
      if (activeQuestId.value === questId) return
      if (executable) activeGameExe.value = executable
      activeQuestId.value = questId
      activeQuestType.value = type
      activeQuestProgress.value = progress
      activeQuestTargetDuration.value = duration
      localProgress.value = progress
      setupListeners()
      if (executable) startPolling()
    }

    async function checkRecovery(): Promise<boolean> {
      if (!isCurrent()) return false
      if (updateFinished) return true
      const epoch = updateStartEpoch
      let running: boolean | undefined
      try {
        running = executable
          ? (await getRunningSimulatedGames()).includes(simulatedGameName(executable))
          : await isBackgroundQuestRunning(questId)
      } catch (cause) {
        console.error('Could not check the interrupted quest:', cause)
      }
      if (!isCurrent()) return false
      if (!canContinueStart(epoch)) return true
      if (running === false) {
        if (historyStarted) {
          try {
            await stopGameSimulationUsage()
          } catch (cause) {
            if (isCurrent()) error.value = `Failed to finish game simulation history: ${String(cause)}`
            return isCurrent()
          }
          if (!isCurrent()) return false
        }
        if (executable) acknowledgeStoppedQuestGame(executable)
        else acknowledgeStoppedQuest(questId)
        return false
      }
      if (running && needsHistory && startHistory) {
        try {
          if (!await startHistory()) throw new Error('No active account is available for simulation history')
          needsHistory = false
          historyStarted = true
        } catch (cause) {
          if (!isCurrent()) return false
          if (!canContinueStart(epoch)) return true
          showControls()
          error.value = `Failed to start game simulation history: ${String(cause)}`
          try {
            await teardownQuestSimulation()
          } catch (cleanupError) {
            error.value += `. Cleanup also failed: ${String(cleanupError)}`
          }
          return false
        }
        if (!isCurrent()) return false
        if (!canContinueStart(epoch)) return true
      }
      // Keep Stop available even while Rust's ownership check is retrying.
      showControls()
      return true
    }

    const monitor = () => {
      const check = setTimeout(async () => {
        if (interruptedQuestCheck === check && await checkRecovery() && interruptedQuestCheck === check) {
          monitor()
        }
      }, 1_000)
      interruptedQuestCheck = check
    }
    while (updateFinished) await updateFinished
    if (!isCurrent()) return
    clearTimeout(interruptedQuestCheck)
    if (await checkRecovery()) monitor()
  }

  function acknowledgeStoppedQuest(questId: string) {
    if (activeQuestId.value === questId) clearActiveQuest()
  }

  function simulatedGameName(executable: string) {
    return executable.split(/[\\/]/).pop() ?? executable
  }

  function acknowledgeStoppedQuestGame(executable: string) {
    if (!activeGameExe.value || simulatedGameName(activeGameExe.value) !== simulatedGameName(executable)) return
    cancelKeepAlive()
    activeGameExe.value = null
    clearActiveQuest()
  }

  function clearActiveQuest() {
    activeQuestId.value = null
    activeQuestType.value = null
    activeQuestProgress.value = 0
    activeQuestTargetDuration.value = 0
    localProgress.value = 0
    stopProgressSimulation()
    stopPolling()
    cleanupListeners()
  }

  function acknowledgeUpdateCleanup() {
    cancelKeepAlive()
    activeGameExe.value = null
    clearActiveQuest()
  }

  function resetForLogout() {
    notificationGeneration++
    notifications.reset()
    queueStartRevision++
    preparingQueuedQuestId.value = null
    cancelQueueAdvance()
    void cancelKeepAliveAndStopGame()
    stopDialogOpen.value = false
    stopDialogQuestId.value = null
    completingQuestId.value = null
    questAccountId.value = null
    resetOrbsState()
    questsFetchGeneration++
    questsFetchInFlight = null
    resetQuestSeries()
    quests.value = []
    excludedQuests.value = []
    questEnrollmentBlockedUntil.value = null
    lastQuestsFetchTime.value = 0
    loading.value = false
    refreshing.value = false
    hasLoadedQuests.value = false
    startingQuestId.value = null
    error.value = null
    activeQuestId.value = null
    activeQuestType.value = null
    activeQuestProgress.value = 0
    activeQuestTargetDuration.value = 0
    localProgress.value = 0
    activeGameExe.value = null
    questQueue.value = []
    isQueueRunning.value = false
    stopping.value = false
    detectableGames.value = []
    fetchingGames.value = false
    cdpAvailable.value = false
    // Recoverable-error state is per-session: a dialog left open (or a queued
    // retry) must not reappear against the next account's quests.
    softError.value = null
    queuePauseReason.value = null
    lastPlayRequest.value = null
    stopProgressSimulation()
    cleanupListeners()
    stopPolling()
  }

  // Check CDP availability and auto-fallback if mode is 'cdp' but CDP isn't reachable
  async function initCdpMode(options: { preserveMode?: boolean } = {}) {
    try {
      const status = await checkCdpStatus(cdpPort.value)
      cdpAvailable.value = status.connected
      if (gameQuestMode.value === 'cdp' && !status.connected && !options.preserveMode) {
        console.warn('CDP mode selected but CDP not available — falling back to simulate mode')
        gameQuestMode.value = 'simulate'
      }
    } catch {
      cdpAvailable.value = false
      if (gameQuestMode.value === 'cdp' && !options.preserveMode) {
        console.warn('CDP check failed — falling back to simulate mode')
        gameQuestMode.value = 'simulate'
      }
    }
  }

  /**
   * Recover from a recoverable soft error (e.g. a win32-only game on Linux) by
   * switching to CDP mode and retrying the same quest / resuming the queue.
   * Falls back to a clear error if CDP can't be reached.
   */
  async function switchToCdpAndRetry(): Promise<void> {
    const req = lastPlayRequest.value
    gameQuestMode.value = 'cdp'

    // Confirm the CDP port is actually reachable; initCdpMode flips back to
    // simulate when it isn't, so re-check availability afterward. The soft
    // error and pause reason are only cleared once CDP is confirmed: dropping
    // them on a failed check would leave a paused queue reporting "running"
    // with no active quest and no way to retry from the dialog.
    await initCdpMode()
    if (!cdpAvailable.value) {
      error.value =
        'CDP mode is not available. Start Discord with CDP enabled (Settings → Discord integration), then try again.'
      return
    }

    error.value = null
    softError.value = null
    queuePauseReason.value = null

    if (isQueueRunning.value) {
      await processQueue()
    } else if (req) {
      try {
        await startPlay(req.quest, req.secondsNeeded, req.initialProgress, req.selectedExeName)
      } catch (error) {
        // startPlay already records the user-facing error; do not let the
        // dialog action become an unhandled rejection.
        console.warn('CDP retry failed:', error)
      }
    }
  }

  /**
   * Dismiss a soft error without switching modes. If a queue was paused because
   * the current item is simulation-incompatible, the user's cancel means
   * "skip it" — drop the head item and continue the queue.
   */
  function dismissSoftError(): void {
    const wasSimIncompatible = queuePauseReason.value === 'simulation_incompatible'
    softError.value = null
    queuePauseReason.value = null

    if (wasSimIncompatible && isQueueRunning.value && questQueue.value.length > 0) {
      notifications.skipped()
      questQueue.value.shift()
      void processQueue()
    }
  }

  // Load platform capabilities on store creation so the Linux CDP-first default
  // and platform-aware executable resolution are ready before any quest runs.
  // Fire-and-forget; failure is handled inside the action.
  void initPlatformCapabilities()

  return {
    quests,
    excludedQuests,
    questEnrollmentBlockedUntil,
    loading,
    refreshing,
    hasLoadedQuests,
    questSeries,
    seriesLoading,
    seriesFailed,
    questAccountId,
    setQuestAccount,
    startingQuestId,
    preparingQueuedQuestId,
    error,
    orbsBalance,
    orbsBalanceFetchedAt,
    orbsBalanceLoading,
    orbsBalanceError,
    orbsTotalRedeemed,
    orbsTotalRedeemedFetchedAt,
    orbsTotalRedeemedLoading,
    orbsTotalRedeemedError,
    orbsSummaryLoading,
    showOrbsBalance,
    simulationPath,
    initSimulationPath,
    setSimulationPath,
    resetSimulationPath,
    simulationClientVersions,
    resolveSimulationClientFamily,
    simulationClientFamily,
    setSimulationClientFamily,
    resolvedSimulationClientVersion,
    resolvedSimulationClientSource,
    selectSimulationClientFamily,
    simulationClientSource,
    simulationClientSelectionSource,
    simulationClientProbeError,
    simulationClientProbePaths,
    refreshSimulationClientProbe,
    simulationClientVersionId,
    setSimulationClientVersionId,
    applySimulationClientVersion,
    syncSimulationClientVersion,
    ensureSimulationClientProfile,
    recordAppliedSimulationClientProfile,
    activityCheckpointMin,
    activityCheckpointMax,
    postQuestKeepAliveEnabled,
    postQuestKeepAlive,
    keepAliveEndsAt,
    activeQuestId,
    completingQuestId,
    activeQuestType,
    activeQuestProgress,
    activeQuestTargetDuration,
    localProgress, // Export local progress
    speedMultiplier,
    heartbeatInterval,
    gamePollingInterval,
    gameQuestMode,
    cdpPort,
    desktopClient,
    cdpAvailable,
    stopping,
    activeGameExe,
    questQueue, // Export queue
    isQueueRunning,
    upcomingQuests,
    queueEditingDisabled,
    stopDialogOpen,
    stopDialogQuestId,
    requestStop,
    removeQueuedQuest,
    moveQueuedQuest,
    reorderQueuedQuest,
    clearUpcomingQueue,
    fetchQuests,
    fetchQuestSeries,
    fetchOrbsSummary,
    updateQuestEnrollment,
    startVideo,
    startStream,
    startPlay,
    startActivity,
    startPlayActivity,
    stop,
    setSpeedMultiplier,
    acceptQuest: acceptQuestWrapper,
    acceptAllQuests,
    // Add to queue logic needs integration with listeners
    addToQueue: (q: Quest, selectedExeName?: string) => {
      if (getQuestKind(q) !== 'activity' && !questQueue.value.find(x => x.id === q.id)) {
        const item: QueueItem = { ...q, selectedExeName }
        questQueue.value.push(item)
      }
    },
    addToQueueBehindActive,
    addGroupToQueue,
    removeQueuedQuests,
    stopGroup,
    startQueue: processQueue,
    clearQueue: () => stop('all'),
    // Game Process Caching
    detectableGames,
    getDetectableGames,
    resetForLogout,
    pauseQueueForUpdate,
    resumeActivityStartsAfterUpdate,
    acknowledgeStoppedQuest,
    acknowledgeStoppedQuestGame,
    acknowledgeUpdateCleanup,
    initCdpMode,
    // Platform capabilities + Linux soft-error recovery
    platformCapabilities,
    platformCapabilitiesReady,
    initPlatformCapabilities,
    softError,
    queuePauseReason,
    lastPlayRequest,
    switchToCdpAndRetry,
    dismissSoftError
  }
})
