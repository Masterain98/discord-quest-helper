import catalog from '@/data/discord-client-versions.json'
import type { SimulationClientVersion } from '@/api/tauri'

export const SIMULATION_CLIENT_VERSIONS = catalog as SimulationClientVersion[]

export const DEFAULT_SIMULATION_CLIENT_VERSION_ID = 'electron-1.0.9274'

export function simulationClientVersionById(versionId: string): SimulationClientVersion | undefined {
  return SIMULATION_CLIENT_VERSIONS.find(version => version.id === versionId)
}
