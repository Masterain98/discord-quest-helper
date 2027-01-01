import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { useQuestsStore } from './quests'
import type { SimulationClientProbe } from '@/api/tauri'

const mocks = vi.hoisted(() => ({
  getPlatformCapabilities: vi.fn(),
  getSimulationClientProbe: vi.fn(),
  invoke: vi.fn(),
}))

vi.mock('@/api/tauri', () => mocks)
vi.mock('@tauri-apps/api/event', () => ({ emit: vi.fn() }))
vi.mock('@tauri-apps/api/core', () => ({ invoke: mocks.invoke }))

function createMemoryStorage(): Storage {
  const values = new Map<string, string>()
  return {
    get length() { return values.size },
    clear: () => values.clear(),
    getItem: key => values.get(key) ?? null,
    key: index => [...values.keys()][index] ?? null,
    removeItem: key => values.delete(key),
    setItem: (key, value) => values.set(key, String(value)),
  }
}

describe('local simulation client probing', () => {
  beforeEach(() => {
    vi.stubGlobal('localStorage', createMemoryStorage())
    setActivePinia(createPinia())
    vi.clearAllMocks()
    mocks.invoke.mockResolvedValue(undefined)
    mocks.getPlatformCapabilities.mockResolvedValue({
      os: 'windows',
      defaultGameQuestMode: 'simulate',
      executableOsPriority: ['win32'],
    })
  })

  it('merges locally detected profiles and selects the detected primary profile', async () => {
    const probe: SimulationClientProbe = {
      profiles: [{
        id: 'local-phoenix-2.0.102170',
        family: 'phoenix',
        label: 'Phoenix 2.0.102170',
        clientVersion: '2.0.102170',
        clientBuildNumber: 698224,
        nativeBuildNumber: 102170,
        browserVersion: '44.12.1',
      }],
      source: 'local',
      primaryVersionId: 'local-phoenix-2.0.102170',
      paths: ['C:\\Users\\Test\\Discord\\phoenix-2.0.102170\\Discord.exe'],
      error: null,
    }
    mocks.getSimulationClientProbe.mockResolvedValue(probe)

    const store = useQuestsStore()
    await expect(store.refreshSimulationClientProbe()).resolves.toEqual(probe)

    expect(store.simulationClientSource).toBe('local')
    expect(store.simulationClientVersionId).toBe('local-phoenix-2.0.102170')
    expect(store.resolveSimulationClientFamily('phoenix').id).toBe('local-phoenix-2.0.102170')
    expect(store.simulationClientVersions.some(version => version.id === probe.primaryVersionId)).toBe(true)
    expect(localStorage.getItem('questHelper_simulationClientVersion')).toBe(probe.primaryVersionId)
  })

  it('keeps static profiles when local probing fails', async () => {
    mocks.getSimulationClientProbe.mockRejectedValue(new Error('probe unavailable'))

    const store = useQuestsStore()
    const result = await store.refreshSimulationClientProbe()

    expect(result.source).toBe('static')
    expect(store.simulationClientSource).toBe('static')
    expect(store.simulationClientProbeError).toContain('probe unavailable')
    expect(store.simulationClientVersions.some(version => version.id === 'phoenix-2.0.102170')).toBe(true)
  })

  it('preserves an explicit version when the family is set again', () => {
    const store = useQuestsStore()

    store.setSimulationClientVersionId('phoenix-2.0.101652')
    store.setSimulationClientFamily('phoenix')

    expect(store.simulationClientVersionId).toBe('phoenix-2.0.101652')
    expect(store.simulationClientFamily).toBe('phoenix')
  })

  it('preserves an explicit version when a later probe has a different primary', async () => {
    const probe: SimulationClientProbe = {
      profiles: [{
        id: 'local-phoenix-2.0.102170',
        family: 'phoenix',
        label: 'Phoenix 2.0.102170',
        clientVersion: '2.0.102170',
        clientBuildNumber: 698224,
        nativeBuildNumber: 102170,
        browserVersion: '44.12.1',
      }],
      source: 'local',
      primaryVersionId: 'local-phoenix-2.0.102170',
      paths: [],
      error: null,
    }
    mocks.getSimulationClientProbe.mockResolvedValue(probe)

    const store = useQuestsStore()
    store.setSimulationClientVersionId('phoenix-2.0.101652')
    await store.refreshSimulationClientProbe()

    expect(store.simulationClientVersionId).toBe('phoenix-2.0.101652')
  })

  it('reconciles a hidden built-in ID to the detected local replacement', async () => {
    localStorage.setItem('questHelper_simulationClientVersion', 'electron-1.0.9274')
    const probe: SimulationClientProbe = {
      profiles: [{
        id: 'local-electron-1.0.9274',
        family: 'electron',
        label: 'Discord Electron 1.0.9274',
        clientVersion: '1.0.9274',
        clientBuildNumber: 696846,
        nativeBuildNumber: 101645,
        browserVersion: '44.12.1',
      }],
      source: 'local',
      primaryVersionId: 'local-electron-1.0.9274',
      paths: [],
      error: null,
    }
    mocks.getSimulationClientProbe.mockResolvedValue(probe)

    const store = useQuestsStore()
    await store.refreshSimulationClientProbe()

    expect(store.simulationClientVersionId).toBe('local-electron-1.0.9274')
    expect(store.simulationClientVersions.some(version => version.id === store.simulationClientVersionId)).toBe(true)
  })

  it('syncs the selected Phoenix version before a Phoenix request', async () => {
    const probe: SimulationClientProbe = {
      profiles: [{
        id: 'local-phoenix-2.0.102170',
        family: 'phoenix',
        label: 'Phoenix 2.0.102170',
        clientVersion: '2.0.102170',
        clientBuildNumber: 698224,
        nativeBuildNumber: 102170,
        browserVersion: '44.12.1',
      }],
      source: 'local',
      primaryVersionId: 'local-phoenix-2.0.102170',
      paths: [],
      error: null,
    }
    mocks.getSimulationClientProbe.mockResolvedValue(probe)

    const store = useQuestsStore()
    await store.refreshSimulationClientProbe()
    store.setSimulationClientFamily('phoenix')
    mocks.invoke.mockClear()

    await store.syncSimulationClientVersion()

    expect(store.simulationClientVersionId).toBe('local-phoenix-2.0.102170')
    expect(mocks.invoke).toHaveBeenCalledWith('set_simulation_client_version', {
      versionId: 'local-phoenix-2.0.102170',
    })
  })
})
