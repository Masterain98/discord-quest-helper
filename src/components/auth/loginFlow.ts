import type {
  AuthProgress,
  CdpLaunchTarget,
  CdpStatus,
  ClientSelection,
  DesktopClientInventory,
  DesktopClientState,
  ProviderId,
  RunningDesktopCdpSession,
} from '@/api/tauri'

export type { CdpLaunchTarget }

export type LoginMethod = 'local' | 'cdp' | 'manual'
export type LoginProgressState = 'running' | 'waiting' | 'success' | 'error' | 'neutral'
export type CdpAvailability = 'checking' | 'ready' | 'starting' | 'offline' | 'error'

export interface LoginProgressPresentation {
  key: string
  params?: Record<string, number>
  state: LoginProgressState
}

export function presentAuthProgress(progress: AuthProgress): LoginProgressPresentation {
  switch (progress.phase) {
    case 'extracting_tokens':
      return { key: 'auth.progress.extracting_tokens', state: 'running' }
    case 'validating_tokens':
      return {
        key: 'auth.progress.validating_tokens',
        params: { current: progress.current ?? 0, total: progress.total ?? 0 },
        state: 'running',
      }
    case 'accounts_found':
      return {
        key: 'auth.progress.accounts_found',
        params: { count: progress.valid_accounts ?? 0 },
        state: (progress.valid_accounts ?? 0) > 0 ? 'success' : 'error',
      }
    case 'validating_token':
      return { key: 'auth.progress.validating_token', state: 'running' }
    case 'capturing_cdp_session':
      return { key: 'auth.progress.capturing_cdp_session', state: 'running' }
    case 'validating_cdp_session':
      return { key: 'auth.progress.validating_cdp_session', state: 'running' }
    case 'preparing_session':
      return { key: 'auth.progress.preparing_session', state: 'running' }
    case 'syncing_client_info':
      return { key: 'auth.progress.syncing_client_info', state: 'running' }
    case 'complete':
      return { key: 'auth.progress.complete', state: 'success' }
  }
}

export function classifyCdpAvailability(
  checking: boolean,
  status: CdpStatus | null,
  probeFailed: boolean,
): CdpAvailability {
  if (checking && !status) return 'checking'
  if (probeFailed) return 'error'
  // No candidate is inconclusive about startup: unrelated CDP endpoints and
  // empty target lists have this status too. Only explicit loading is a wait state.
  if (status?.runtime && ['probeFailed', 'unsupported', 'noCandidate'].includes(status.runtime.runtimeStatus) && status.available) return 'error'
  if (status?.connected) return 'ready'
  if (status?.available) return 'starting'
  return 'offline'
}

export function shouldPollCdp(options: {
  busy: boolean
  authenticated: boolean
  visible: boolean
}): boolean {
  return !options.busy && !options.authenticated && options.visible
}

export function cdpLoginEndpointError(snapshot: DesktopClientState): string | null {
  if (snapshot.endpoint.status === 'occupiedNonCdp') return 'auth.cdp_port_occupied'
  if (snapshot.endpoint.status !== 'cdpWithoutDiscordTarget') return null
  const loading = snapshot.endpoint.runtime?.runtimeStatus === 'loading'
  const owner = snapshot.endpoint.ownerProviderId
  const knownOwner = owner && snapshot.processes.some(process => (
    process.running && process.providerId === owner
    && snapshot.installations.some(installation => (
      installation.id === process.installationId
      && installation.providerId === owner
      && installation.validation === 'valid' && installation.capabilities.cdp
    ))
  ))
  if (loading && knownOwner) return null
  return loading ? 'auth.cdp_runtime_loading' : 'auth.cdp_runtime_unavailable'
}

export function canBeginLogin(activeMethod: LoginMethod | null, storeLoading: boolean): boolean {
  return activeMethod === null && !storeLoading
}

export function usesVesktopForCdpLogin(inventory: DesktopClientInventory | null): boolean {
  if (!inventory || inventory.cdpOwner === 'equibop') return false
  if (inventory.cdpOwner === 'vesktop') return true
  return inventory.vesktopInstalled && !inventory.officialInstalled
}

export function installedCdpLaunchTargets(
  inventory: DesktopClientInventory | null,
): CdpLaunchTarget[] {
  if (!inventory) return []
  const targets: CdpLaunchTarget[] = []
  if (inventory.stableInstalled) targets.push('stable')
  if (inventory.ptbInstalled) targets.push('ptb')
  if (inventory.canaryInstalled) targets.push('canary')
  if (inventory.vesktopInstalled) targets.push('vesktop')
  return targets
}

export function hasUnchanneledOfficialMacInstallation(
  installations: DesktopClientState['installations'],
): boolean {
  return installations.some(installation => (
    installation.providerId === 'discord.official'
    && installation.validation === 'valid'
    && installation.variantId === null
    && installation.launchTarget.kind === 'macBundle'
  ))
}

export function selectionForCdpLaunchTarget(
  snapshot: DesktopClientState | null,
  target: CdpLaunchTarget | null,
): ClientSelection {
  if (target === 'vesktop') return { kind: 'provider', providerId: 'vencord.vesktop', variantId: null }
  if (target === 'stable') {
    const hasStandardStable = snapshot?.installations.some(installation => (
      installation.providerId === 'discord.official'
      && installation.validation === 'valid'
      && installation.variantId === 'stable'
      && installation.source !== 'user'
    ))
    if (!hasStandardStable) {
      const customOfficial = snapshot?.installations.find(installation => (
        installation.providerId === 'discord.official'
        && installation.validation === 'valid'
        && installation.variantId === null
        && installation.launchTarget.kind === 'macBundle'
      ))
      if (customOfficial) return { kind: 'installation', installationId: customOfficial.id }
    }
    return { kind: 'provider', providerId: 'discord.official', variantId: target }
  }
  if (target === 'ptb' || target === 'canary') {
    return { kind: 'provider', providerId: 'discord.official', variantId: target }
  }
  return snapshot?.selection ?? { kind: 'auto' }
}

export async function resolveCurrentCdpOwnerSelection(
  snapshot: DesktopClientState,
  listSessions: () => Promise<RunningDesktopCdpSession[]>,
): Promise<ClientSelection> {
  const { owner, ownerProviderId, status, port } = snapshot.endpoint
  if (!ownerProviderId || status !== 'discordReady') {
    throw new Error('The current CDP owner is no longer available.')
  }
  // Equibop can only be attached in Auto mode. It has no launchable installation.
  if (owner === 'equibop' && ownerProviderId === 'equicord.equibop') return { kind: 'auto' }
  const session = findCurrentCdpOwnerSession(await listSessions(), port, ownerProviderId)
  if (!session) throw new Error('The current CDP owner could not be mapped to one exact installation.')
  return selectionForCurrentCdpOwner(snapshot, session)
}

export function selectionForCurrentCdpOwner(
  snapshot: DesktopClientState,
  ownerSession: Pick<RunningDesktopCdpSession, 'providerId' | 'installationId' | 'variantId'>,
): ClientSelection {
  if (
    ownerSession.installationId
    && snapshot.installations.some(installation => installation.id === ownerSession.installationId)
  ) {
    return { kind: 'installation', installationId: ownerSession.installationId }
  }
  return {
    kind: 'provider',
    providerId: ownerSession.providerId,
    variantId: ownerSession.variantId,
  }
}

export function findCurrentCdpOwnerSession(
  sessions: RunningDesktopCdpSession[],
  port: number,
  providerId: ProviderId,
): RunningDesktopCdpSession | null {
  const matches = sessions.filter(session => (
    session.port === port && session.providerId === providerId
  ))
  return matches.length === 1 ? matches[0] : null
}

export function shouldAskCdpLaunchTarget(
  cdpAvailable: boolean,
  targets: CdpLaunchTarget[],
): boolean {
  return !cdpAvailable && targets.length > 1
}

export function startCdpPolling(callback: () => void, intervalMs = 5_000): () => void {
  const timer = setInterval(callback, intervalMs)
  return () => clearInterval(timer)
}
