import { describe, expect, it } from 'vitest'
import {
  DEFAULT_SIMULATION_CLIENT_VERSION_ID,
  SIMULATION_CLIENT_VERSIONS,
  simulationClientVersionById,
} from './simulationClientVersions'

describe('simulation client version catalog', () => {
  it('keeps the current Electron fallback and Phoenix profiles in one catalog', () => {
    expect(simulationClientVersionById(DEFAULT_SIMULATION_CLIENT_VERSION_ID)?.clientVersion).toBe('1.0.9274')
    expect(simulationClientVersionById('phoenix-2.0.101652')?.nativeBuildNumber).toBe(101652)
    expect(simulationClientVersionById('phoenix-2.0.102170')?.nativeBuildNumber).toBe(102170)
  })

  it('does not expose duplicate profile ids', () => {
    const ids = SIMULATION_CLIENT_VERSIONS.map(version => version.id)
    expect(new Set(ids).size).toBe(ids.length)
    expect(ids).toEqual(['electron-1.0.9274', 'phoenix-2.0.101652', 'phoenix-2.0.102170'])
  })
})
