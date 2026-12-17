import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import type { Quest, QuestSeries } from '@/api/tauri'
import { useQuestsStore } from './quests'

const mocks = vi.hoisted(() => ({
  getQuestsFull: vi.fn(),
  getQuestSeries: vi.fn(),
  startCdpQuest: vi.fn(),
  startVideoQuest: vi.fn(),
  startStreamQuest: vi.fn(),
  startPlayActivityQuest: vi.fn(),
  createSimulatedGame: vi.fn().mockResolvedValue(undefined),
  runSimulatedGame: vi.fn(),
  connectToDiscordRpc: vi.fn(),
  stopSimulatedGame: vi.fn().mockResolvedValue(undefined),
  getRunningSimulatedGames: vi.fn(),
  fetchDetectableGames: vi.fn(),
  startGameSimulationUsage: vi.fn().mockResolvedValue(true),
  stopQuest: vi.fn().mockResolvedValue(undefined),
  stopGameSimulationUsage: vi.fn().mockResolvedValue(undefined),
  isBackgroundQuestRunning: vi.fn().mockResolvedValue(false),
}))

vi.mock('@/api/tauri', () => ({
  ...mocks,
  getPlatformCapabilities: vi.fn().mockResolvedValue({
    os: 'windows', defaultGameQuestMode: 'simulate', executableOsPriority: ['win32'],
  }),
  onQuestProgress: vi.fn().mockResolvedValue(() => undefined),
  onQuestComplete: vi.fn().mockResolvedValue(() => undefined),
  onQuestError: vi.fn().mockResolvedValue(() => undefined),
}))

vi.mock('@tauri-apps/api/event', () => ({
  emit: vi.fn().mockResolvedValue(undefined),
  listen: vi.fn().mockResolvedValue(() => undefined),
}))

function deferred<T>() {
  let resolve!: (value: T) => void
  let reject!: (reason: Error) => void
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej })
  return { promise, resolve, reject }
}

function quest(id: string, type = 'PLAY_ON_DESKTOP'): Quest {
  return {
    id,
    config: {
      application: { id: 'app', name: 'Game', link: '' },
      messages: { quest_name: id },
      task_config: { tasks: { [type]: { type, target: 3 } } },
    },
    user_status: { enrolled_at: '2026-10-01', completed_at: null, claimed_at: null, progress: {} },
  }
}

function response(quests: Quest[]) {
  return { quests, excluded_quests: [] }
}

beforeEach(() => {
  const values = new Map<string, string>()
  vi.stubGlobal('localStorage', {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => values.set(key, value),
  })
  vi.stubGlobal('requestAnimationFrame', vi.fn())
  vi.stubGlobal('cancelAnimationFrame', vi.fn())
  vi.clearAllMocks()
  setActivePinia(createPinia())
})

afterEach(() => vi.unstubAllGlobals())

describe('quest list loading and refresh', () => {
  it('refreshes series independently and discards stale responses across accounts', async () => {
    const store = useQuestsStore()
    const series: QuestSeries = {
      id: 'bonus', title: 'Series', member_ids: ['member'], hero_asset: null, expires_at: null,
      rewards: [], reward_status: { claimed_at: '2026-12-10T00:00:00Z' },
    }
    store.setQuestAccount('old')
    mocks.getQuestSeries.mockResolvedValueOnce([series])
    await store.fetchQuestSeries()

    const pending = deferred<QuestSeries[]>()
    mocks.getQuestSeries.mockReturnValueOnce(pending.promise)
    const oldRefresh = store.fetchQuestSeries(true)
    const shared = store.fetchQuestSeries(true)
    expect(mocks.getQuestSeries).toHaveBeenCalledTimes(2)

    store.setQuestAccount('new')
    expect(store.questSeries).toEqual([])
    mocks.getQuestSeries.mockResolvedValueOnce([{ ...series, reward_status: null }])
    await store.fetchQuestSeries()
    pending.resolve([series])
    await Promise.all([oldRefresh, shared])
    expect(store.questSeries[0].reward_status).toBeNull()

    mocks.getQuestSeries.mockRejectedValueOnce(new Error('Offline'))
    await store.fetchQuestSeries(true)
    expect(store.seriesFailed).toBe(true)
    expect(store.questSeries).toHaveLength(1)
    expect(store.loading || store.refreshing).toBe(false)
    store.resetForLogout()
    expect(store.questSeries).toEqual([])
    expect(store.seriesFailed).toBe(false)
  })

  it('drops cached completion and ignores late responses when accounts change', async () => {
    const store = useQuestsStore()
    store.setQuestAccount('old')
    const oldRequest = deferred<ReturnType<typeof response>>()
    mocks.getQuestsFull.mockReturnValueOnce(oldRequest.promise)
    const oldFetch = store.fetchQuests(true, true)
    store.quests = [{ ...quest('old-completed'), user_status: { completed_at: 'done' } }]
    store.setQuestAccount('new')
    expect(store.quests).toEqual([])
    expect(store.hasLoadedQuests).toBe(false)
    const newRequest = deferred<ReturnType<typeof response>>()
    mocks.getQuestsFull.mockReturnValueOnce(newRequest.promise)
    const newFetch = store.fetchQuests()
    oldRequest.resolve(response([quest('old-completed')]))
    await oldFetch
    expect(store.quests).toEqual([])
    expect(store.loading).toBe(true)
    newRequest.resolve(response([quest('new-quest')]))
    await newFetch
    expect(store.quests.map(q => q.id)).toEqual(['new-quest'])
    expect(store.questAccountId).toBe('new')
  })

  it('invalidates requests on logout and preserves state when the same account is selected', async () => {
    const store = useQuestsStore()
    store.setQuestAccount('account')
    store.quests = [quest('existing')]
    store.setQuestAccount('account')
    expect(store.quests).toHaveLength(1)
    const pending = deferred<ReturnType<typeof response>>()
    mocks.getQuestsFull.mockReturnValueOnce(pending.promise)
    const fetch = store.fetchQuests(true, true)
    store.setQuestAccount(null)
    pending.resolve(response([quest('late')]))
    await fetch
    expect(store.quests).toEqual([])
    expect(store.questAccountId).toBeNull()
    expect(store.hasLoadedQuests).toBe(false)
  })

  it('uses list loading only until the first fetch completes', async () => {
    const pending = deferred<ReturnType<typeof response>>()
    mocks.getQuestsFull.mockReturnValueOnce(pending.promise)
    const store = useQuestsStore()
    const fetch = store.fetchQuests()
    expect(store.loading).toBe(true)
    expect(store.refreshing).toBe(false)
    pending.resolve(response([]))
    await fetch
    expect(store.hasLoadedQuests).toBe(true)

    const refresh = deferred<ReturnType<typeof response>>()
    mocks.getQuestsFull.mockReturnValueOnce(refresh.promise)
    const next = store.fetchQuests(false, true)
    expect(store.loading).toBe(false)
    expect(store.refreshing).toBe(true)
    refresh.resolve(response([]))
    await next
    expect(store.refreshing).toBe(false)
  })

  it('retains cards during refresh and replaces only changed quest data', async () => {
    const store = useQuestsStore()
    store.quests = [quest('first'), quest('second')]
    const first = store.quests[0]
    const second = store.quests[1]
    const pending = deferred<ReturnType<typeof response>>()
    mocks.getQuestsFull.mockReturnValueOnce(pending.promise)
    const fetch = store.fetchQuests(false, true)
    expect(store.loading).toBe(false)
    expect(store.refreshing).toBe(true)
    expect(store.quests[0]).toBe(first)
    const changed = quest('second')
    changed.user_status!.progress = { PLAY_ON_DESKTOP: { value: 2 } }
    pending.resolve(response([quest('first'), changed, quest('third')]))
    await fetch
    expect(store.quests[0]).toBe(first)
    expect(store.quests[1]).not.toBe(second)
    expect(store.quests[1].user_status?.progress?.PLAY_ON_DESKTOP?.value).toBe(2)
    expect(store.quests.map(item => item.id)).toEqual(['first', 'second', 'third'])
  })

  it('shares an in-flight poll with manual refresh and keeps the indicator until it settles', async () => {
    const pending = deferred<ReturnType<typeof response>>()
    mocks.getQuestsFull.mockReturnValueOnce(pending.promise)
    const store = useQuestsStore()
    store.quests = [quest('first')]
    const poll = store.fetchQuests(true, true)
    const refresh = store.fetchQuests(false, true)
    expect(mocks.getQuestsFull).toHaveBeenCalledTimes(1)
    expect(store.refreshing).toBe(true)
    pending.resolve(response([quest('first')]))
    await Promise.all([poll, refresh])
    expect(store.refreshing).toBe(false)
  })

  it('keeps existing cards after a failed refresh', async () => {
    mocks.getQuestsFull.mockRejectedValueOnce(new Error('Network unavailable'))
    const store = useQuestsStore()
    store.quests = [quest('first')]
    const first = store.quests[0]
    await store.fetchQuests(false, true)
    expect(store.quests[0]).toBe(first)
    expect(store.loading).toBe(false)
    expect(store.refreshing).toBe(false)
    expect(store.error).toBe('Network unavailable')
  })

  it('ignores an old response after logout without finishing the next account fetch', async () => {
    const old = deferred<ReturnType<typeof response>>()
    const current = deferred<ReturnType<typeof response>>()
    mocks.getQuestsFull.mockReturnValueOnce(old.promise).mockReturnValueOnce(current.promise)
    const store = useQuestsStore()
    const previous = store.fetchQuests()
    store.resetForLogout()
    const next = store.fetchQuests()
    old.resolve(response([quest('old-account')]))
    await previous
    expect(store.quests).toEqual([])
    expect(store.loading).toBe(true)
    expect(store.hasLoadedQuests).toBe(false)
    current.resolve(response([quest('new-account')]))
    await next
    expect(store.quests[0].id).toBe('new-account')
    expect(store.loading).toBe(false)
  })
})

describe('per-quest startup', () => {
  const cases = [
    { name: 'game', mock: mocks.startCdpQuest, start: (store: ReturnType<typeof useQuestsStore>) => store.startPlay(quest('first'), 60, 0) },
    { name: 'checkpoint activity', mock: mocks.startCdpQuest, start: (store: ReturnType<typeof useQuestsStore>) => store.startActivity(quest('first', 'ACHIEVEMENT_IN_ACTIVITY')) },
    { name: 'cloud activity', mock: mocks.startPlayActivityQuest, start: (store: ReturnType<typeof useQuestsStore>) => store.startPlayActivity(quest('first', 'PLAY_ACTIVITY'), 60, 0) },
    { name: 'video', mock: mocks.startVideoQuest, start: (store: ReturnType<typeof useQuestsStore>) => store.startVideo('first', 60, 0) },
    { name: 'stream', mock: mocks.startStreamQuest, start: (store: ReturnType<typeof useQuestsStore>) => store.startStream('first', 'stream', 60, 0) },
  ]

  it('does not restore a game quest when the installer confirmed its stop', async () => {
    const pending = deferred<void>()
    mocks.startCdpQuest.mockReturnValueOnce(pending.promise)
    const store = useQuestsStore()
    store.gameQuestMode = 'cdp'
    const start = store.startPlay(quest('first'), 60, 0)

    store.pauseQueueForUpdate()
    store.acknowledgeUpdateCleanup()
    store.resumeActivityStartsAfterUpdate()
    pending.resolve()
    await start

    expect(store.activeQuestId).toBeNull()
    expect(mocks.startGameSimulationUsage).not.toHaveBeenCalled()
  })

  it('keeps Stop available when update cleanup times out after a native start', async () => {
    const pending = deferred<void>()
    mocks.startCdpQuest.mockReturnValueOnce(pending.promise)
    mocks.isBackgroundQuestRunning.mockResolvedValueOnce(true)
    const store = useQuestsStore()
    store.gameQuestMode = 'cdp'
    const start = store.startPlay(quest('first'), 60, 0)

    store.pauseQueueForUpdate()
    pending.resolve()
    await Promise.resolve()
    expect(mocks.isBackgroundQuestRunning).not.toHaveBeenCalled()
    store.resumeActivityStartsAfterUpdate()
    await start

    expect(mocks.isBackgroundQuestRunning).toHaveBeenCalledExactlyOnceWith('first')
    expect(store.startingQuestId).toBeNull()
    expect(store.activeQuestId).toBe('first')
    expect(mocks.startGameSimulationUsage).toHaveBeenCalledExactlyOnceWith('app', 'Game')
    expect(await store.stop('current')).toBe(true)
    expect(mocks.stopQuest).toHaveBeenCalledOnce()
    expect(store.activeQuestId).toBeNull()
  })

  it('restores Stop for a simulated process that the installer could not stop', async () => {
    const launched = deferred<void>()
    mocks.runSimulatedGame.mockReturnValueOnce(launched.promise)
    mocks.fetchDetectableGames.mockResolvedValueOnce([
      { id: 'app', name: 'Game', executables: [{ name: 'bin/Game.exe', os: 'win32' }] },
    ])
    mocks.getRunningSimulatedGames.mockResolvedValueOnce(['Game.exe'])
    const store = useQuestsStore()
    store.gameQuestMode = 'simulate'
    store.simulationPath = 'C:\\Games'
    const start = store.startPlay(quest('first'), 60, 0)
    await vi.waitFor(() => expect(mocks.runSimulatedGame).toHaveBeenCalledOnce())

    store.pauseQueueForUpdate()
    launched.resolve()
    store.resumeActivityStartsAfterUpdate()
    await start

    expect(store.activeQuestId).toBe('first')
    expect(mocks.startGameSimulationUsage).toHaveBeenCalledExactlyOnceWith('app', 'Game')
    expect(await store.stop('current')).toBe(true)
    expect(mocks.stopSimulatedGame).toHaveBeenCalledExactlyOnceWith('bin/Game.exe')
  })

  it('keeps the current queue item available for manual retry when Discord is closed', async () => {
    const store = useQuestsStore()
    const queued = quest('first')
    store.gameQuestMode = 'simulate'
    store.simulationPath = 'C:\\Games'
    store.questQueue = [queued]
    mocks.getQuestsFull.mockResolvedValueOnce(response([queued]))
    mocks.fetchDetectableGames.mockResolvedValueOnce([
      { id: 'app', name: 'Game', executables: [{ name: 'Game.exe', os: 'win32' }] },
    ])
    mocks.runSimulatedGame.mockResolvedValueOnce(undefined)
    const error = new Error('Open Discord and try starting again.')
    error.name = 'DiscordRpcUnavailableError'
    mocks.connectToDiscordRpc.mockRejectedValueOnce(error)

    await store.startQueue()

    expect(store.isQueueRunning).toBe(false)
    expect(store.queuePauseReason).toBe('discord_rpc_unavailable')
    expect(store.questQueue.map(item => item.id)).toEqual(['first'])
    expect(store.error).toBe(error.message)
    expect(mocks.connectToDiscordRpc).toHaveBeenCalledOnce()
    expect(mocks.stopSimulatedGame).toHaveBeenCalledWith('Game.exe')
  })

  it('keeps Stop available while retrying an interrupted ownership check', async () => {
    const pending = deferred<void>()
    mocks.startCdpQuest.mockReturnValueOnce(pending.promise)
    mocks.isBackgroundQuestRunning
      .mockRejectedValueOnce(new Error('temporary IPC failure'))
      .mockResolvedValueOnce(true)
    const store = useQuestsStore()
    store.gameQuestMode = 'cdp'
    vi.useFakeTimers()
    try {
      const start = store.startPlay(quest('first'), 60, 0)
      store.pauseQueueForUpdate()
      pending.resolve()
      store.resumeActivityStartsAfterUpdate()
      await start
      expect(store.activeQuestId).toBe('first')
      expect(mocks.startGameSimulationUsage).not.toHaveBeenCalled()

      await vi.advanceTimersByTimeAsync(1_000)
      expect(store.activeQuestId).toBe('first')
      expect(mocks.startGameSimulationUsage).toHaveBeenCalledExactlyOnceWith('app', 'Game')
    } finally {
      store.resetForLogout()
      vi.useRealTimers()
    }
  })

  it('clears the recovered quest if its delayed cancellation finishes without an event', async () => {
    vi.useFakeTimers()
    const pending = deferred<void>()
    mocks.startCdpQuest.mockReturnValueOnce(pending.promise)
    mocks.isBackgroundQuestRunning.mockResolvedValueOnce(true)
    const store = useQuestsStore()
    store.gameQuestMode = 'cdp'
    try {
      const start = store.startPlay(quest('first'), 60, 0)
      store.pauseQueueForUpdate()
      store.resumeActivityStartsAfterUpdate()
      pending.resolve()
      await start
      expect(store.activeQuestId).toBe('first')

      await vi.advanceTimersByTimeAsync(1_000)
      expect(store.activeQuestId).toBeNull()
    } finally {
      store.resetForLogout()
      vi.useRealTimers()
    }
  })

  it.each(cases)('keeps the list visible during $name startup and clears only startup on success', async ({ name, mock, start }) => {
    const pending = deferred<void>()
    mock.mockReturnValueOnce(pending.promise)
    const store = useQuestsStore()
    store.gameQuestMode = name === 'game' || name === 'checkpoint activity' ? 'cdp' : 'simulate'
    store.cdpAvailable = true
    store.quests = [quest('first'), quest('second')]
    const first = store.quests[0]
    const startup = start(store)
    expect(store.startingQuestId).toBe('first')
    expect(store.loading).toBe(false)
    expect(store.refreshing).toBe(false)
    expect(store.quests[0]).toBe(first)
    pending.resolve()
    await startup
    expect(store.startingQuestId).toBeNull()
    expect(store.activeQuestId).toBe('first')
    store.resetForLogout()
  })

  it('does not clear list loading when startup fails during the initial fetch', async () => {
    const pending = deferred<ReturnType<typeof response>>()
    mocks.getQuestsFull.mockReturnValueOnce(pending.promise)
    mocks.startCdpQuest.mockRejectedValueOnce(new Error('CDP unavailable'))
    const store = useQuestsStore()
    store.gameQuestMode = 'cdp'
    const fetch = store.fetchQuests()
    await expect(store.startPlay(quest('first'), 60, 0)).rejects.toThrow('CDP unavailable')
    expect(store.startingQuestId).toBeNull()
    expect(store.loading).toBe(true)
    pending.resolve(response([quest('first')]))
    await fetch
    expect(store.loading).toBe(false)
  })
})
