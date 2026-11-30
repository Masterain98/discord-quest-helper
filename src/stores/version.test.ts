import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { useVersionStore } from './version'

const mocks = vi.hoisted(() => ({
    invoke: vi.fn(),
    isTauri: vi.fn(() => true),
    listen: vi.fn(),
    pauseQueueForUpdate: vi.fn(),
    resumeActivityStartsAfterUpdate: vi.fn(),
    acknowledgeStoppedQuest: vi.fn(),
    acknowledgeStoppedQuestGame: vi.fn(),
}))
vi.mock('@tauri-apps/api/core', () => ({ invoke: mocks.invoke, isTauri: mocks.isTauri }))
vi.mock('@tauri-apps/api/event', () => ({ listen: mocks.listen }))
vi.mock('@/stores/quests', () => ({
    useQuestsStore: () => ({
        pauseQueueForUpdate: mocks.pauseQueueForUpdate,
        resumeActivityStartsAfterUpdate: mocks.resumeActivityStartsAfterUpdate,
        acknowledgeStoppedQuest: mocks.acknowledgeStoppedQuest,
        acknowledgeStoppedQuestGame: mocks.acknowledgeStoppedQuestGame,
    }),
}))

function status(overrides: Record<string, unknown> = {}) {
    return {
        current_version: '0.12.1',
        release: { tag_name: '0.13.0', body: '## Changes' },
        page: 'https://github.com/Masterain98/discord-quest-helper/releases/tag/0.13.0',
        size: 100,
        can_download: true,
        ready: false,
        auto_download: true,
        metered: false,
        error: null,
        ...overrides,
    }
}

describe('application updates', () => {
    beforeEach(() => {
        vi.clearAllMocks()
        mocks.invoke.mockReset()
        mocks.isTauri.mockReturnValue(true)
        mocks.listen.mockResolvedValue(vi.fn())
        vi.stubGlobal('localStorage', { getItem: vi.fn(() => null), setItem: vi.fn() })
        setActivePinia(createPinia())
    })

    it('prompts after the automatic download is ready', async () => {
        const store = useVersionStore()
        let indicatorDuringDownload: boolean | undefined
        mocks.invoke.mockResolvedValueOnce(status()).mockImplementationOnce(async () => {
            indicatorDuringDownload = store.showUpdateIndicator
            return status({ ready: true })
        })
        await store.checkForUpdate()
        expect(mocks.invoke).toHaveBeenNthCalledWith(2, 'download_app_update', { version: '0.13.0', manual: false })
        expect(indicatorDuringDownload).toBe(false)
        expect(store.status?.ready).toBe(true)
        expect(store.showUpdateIndicator).toBe(true)
        expect(store.latestRelease?.body).toBe('## Changes')
    })

    it('waits for manual download on a metered connection', async () => {
        mocks.invoke
            .mockResolvedValueOnce(status({ auto_download: false, metered: true }))
            .mockResolvedValueOnce(status({ ready: true }))
        const store = useVersionStore()
        await store.checkForUpdate()
        expect(store.autoDownloadOnMetered).toBe(false)
        expect(mocks.invoke).toHaveBeenCalledWith('check_app_update', {
            prerelease: false, autoDownload: true, autoDownloadOnMetered: false,
        })
        expect(store.showUpdateIndicator).toBe(true)
        expect(mocks.invoke).toHaveBeenCalledTimes(1)
        await store.download()
        expect(mocks.invoke).toHaveBeenLastCalledWith('download_app_update', { version: '0.13.0', manual: true })
    })

    it('saves metered auto-download opt-in and checks again with that preference', async () => {
        mocks.invoke
            .mockResolvedValueOnce(status({ metered: true }))
            .mockResolvedValueOnce(status({ metered: true, ready: true, auto_download: false }))
        const store = useVersionStore()
        store.setAutoDownloadOnMetered(true)
        expect(localStorage.setItem).toHaveBeenCalledWith('autoDownloadUpdatesOnMetered', 'true')
        expect(mocks.invoke).toHaveBeenNthCalledWith(1, 'check_app_update', {
            prerelease: false, autoDownload: true, autoDownloadOnMetered: true,
        })
        await vi.waitFor(() => expect(store.status?.ready).toBe(true))
        expect(mocks.invoke).toHaveBeenNthCalledWith(2, 'download_app_update', { version: '0.13.0', manual: false })
    })

    it('keeps a verified package available after a cleanup error', async () => {
        mocks.invoke
            .mockResolvedValueOnce(status({ ready: true, auto_download: false, error: 'connection_error' }))
            .mockImplementationOnce(async () => {
                mocks.listen.mock.calls.find(([event]) => event === 'app-update-cleanup-started')?.[1]()
                mocks.listen.mock.calls.find(([event]) => event === 'app-update-quest-stopped')?.[1]({ payload: 'finished-quest' })
                throw 'cleanup'
            })
        const store = useVersionStore()
        await store.checkForUpdate()
        await store.install()
        expect(mocks.pauseQueueForUpdate).toHaveBeenCalledOnce()
        expect(mocks.acknowledgeStoppedQuest).toHaveBeenCalledWith('finished-quest')
        expect(store.isInstalling).toBe(false)
        expect(store.status?.ready).toBe(true)
        expect(store.updateError).toBe('cleanup')
    })

    it('leaves the quest queue unchanged when the package fails preflight', async () => {
        mocks.invoke
            .mockResolvedValueOnce(status({ ready: true, auto_download: false }))
            .mockRejectedValueOnce('signature')
        const store = useVersionStore()
        await store.checkForUpdate()
        await store.install()
        expect(mocks.pauseQueueForUpdate).not.toHaveBeenCalled()
        expect(store.status?.ready).toBe(false)
    })

    it('leaves the release link available when the package needs a manual update', async () => {
        mocks.invoke.mockResolvedValueOnce(status({ can_download: false, auto_download: false }))
        const store = useVersionStore()
        await store.checkForUpdate()
        expect(mocks.invoke).toHaveBeenCalledTimes(1)
        expect(store.showUpdateIndicator).toBe(true)
        expect(store.releasePage).toContain('/releases/tag/0.13.0')
    })

    it('selects the RC feed using the embedded desktop version before the first check', async () => {
        mocks.invoke
            .mockResolvedValueOnce('0.13.0-rc2')
            .mockResolvedValueOnce(status({ current_version: '0.13.0-rc2', auto_download: false }))
        const store = useVersionStore()
        try {
            await store.initialize()
            expect(mocks.invoke).toHaveBeenNthCalledWith(2, 'check_app_update', {
                prerelease: true, autoDownload: true, autoDownloadOnMetered: false,
            })
        } finally {
            store.dispose()
        }
    })

    it('restores saved stable-only and metered-download preferences on an RC build', async () => {
        const savedPreferences: Record<string, string> = {
            checkPreRelease: 'false',
            autoDownloadUpdatesOnMetered: 'true',
        }
        vi.mocked(localStorage.getItem).mockImplementation(key => savedPreferences[key] ?? null)
        mocks.invoke
            .mockResolvedValueOnce('0.13.0-rc2')
            .mockResolvedValueOnce(status({ current_version: '0.13.0-rc2', auto_download: false }))
        const store = useVersionStore()
        try {
            await store.initialize()
            expect(mocks.invoke).toHaveBeenNthCalledWith(2, 'check_app_update', {
                prerelease: false, autoDownload: true, autoDownloadOnMetered: true,
            })
        } finally {
            store.dispose()
        }
    })
})
