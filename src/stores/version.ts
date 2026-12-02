import { invoke, isTauri } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { ref, computed } from 'vue'
import { defineStore } from 'pinia'
import { useQuestsStore } from '@/stores/quests'

export interface ReleaseInfo {
    tag_name: string
    name?: string | null
    body?: string | null
    prerelease?: boolean
    draft?: boolean
}

interface UpdateStatus {
    current_version: string
    release: ReleaseInfo | null
    page: string | null
    size: number | null
    ready: boolean
    can_download: boolean
    auto_download: boolean
    metered: boolean | null
    error: string | null
}

interface UpdateProgress { version: string; bytes: number; total: number }

function versionParts(version: string): number[] {
    const match = /^v?(\d+)\.(\d+)\.(\d+)(?:-rc(\d+))?$/.exec(version)
    if (!match) return []
    return [Number(match[1]), Number(match[2]), Number(match[3]), match[4] === undefined ? Infinity : Number(match[4])]
}

function compareVersions(a: number[], b: number[]): number {
    for (let i = 0; i < a.length; i++) {
        if (a[i] !== b[i]) return a[i] > b[i] ? 1 : -1
    }
    return 0
}

const RELEASES = 'https://github.com/Masterain98/discord-quest-helper/releases'
const API = 'https://api.github.com/repos/Masterain98/discord-quest-helper/releases'
const CHECK_INTERVAL = 6 * 60 * 60 * 1000

export const useVersionStore = defineStore('version', () => {
    const currentVersion = ref('Dev')
    const latestRelease = ref<ReleaseInfo | null>(null)
    const status = ref<UpdateStatus | null>(null)
    const checkError = ref<string | null>(null)
    const updateError = ref<string | null>(null)
    const isChecking = ref(false)
    const isDownloading = ref(false)
    const isInstalling = ref(false)
    const hasChecked = ref(false)
    const checkPreRelease = ref(localStorage.getItem('checkPreRelease') === 'true')
    const autoDownload = ref(localStorage.getItem('autoDownloadUpdates') !== 'false')
    const autoDownloadOnMetered = ref(localStorage.getItem('autoDownloadUpdatesOnMetered') === 'true')
    const progress = ref(0)

    const isPreRelease = computed(() => /-rc\d+$/.test(currentVersion.value))
    const hasUpdate = computed(() => latestRelease.value !== null)
    const isLatest = computed(() => hasChecked.value && !hasUpdate.value && !checkError.value)
    const busy = computed(() => isChecking.value || isDownloading.value || isInstalling.value)
    const releasePage = computed(() => status.value?.page ?? (latestRelease.value
        ? `${RELEASES}/tag/${latestRelease.value.tag_name}` : RELEASES))
    const showUpdateIndicator = computed(() => hasUpdate.value
        && (!status.value?.auto_download || status.value?.ready || !!updateError.value))
    let timer: ReturnType<typeof setInterval> | undefined
    let gameStoppedListener: Promise<() => void> | undefined

    function applyStatus(next: UpdateStatus) {
        status.value = next
        currentVersion.value = next.current_version
        latestRelease.value = next.release
        checkError.value = next.error === 'portable_install' ? null : next.error
        updateError.value = next.error === 'portable_install' ? next.error : null
    }

    async function checkBrowser() {
        const response = await fetch(checkPreRelease.value ? API : API + '/latest', {
            headers: { Accept: 'application/vnd.github+json' },
        })
        if (!response.ok) throw new Error('check')
        const value: ReleaseInfo | ReleaseInfo[] = await response.json()
        const current = versionParts(currentVersion.value)
        const releases = Array.isArray(value) ? value : [value]
        const candidates = releases.map(release => ({ release, version: versionParts(release.tag_name) }))
            .filter(({ release, version }) => !release.draft && version.length > 0 && current.length > 0
                && (checkPreRelease.value || (!release.prerelease && version[3] === Infinity))
                && compareVersions(version, current) > 0)
            .sort((a, b) => compareVersions(b.version, a.version))
        latestRelease.value = candidates[0]?.release ?? null
    }

    async function checkForUpdate() {
        if (busy.value) return
        isChecking.value = true
        checkError.value = null
        updateError.value = null
        try {
            if (isTauri()) {
                applyStatus(await invoke<UpdateStatus>('check_app_update', {
                    prerelease: checkPreRelease.value, autoDownload: autoDownload.value,
                    autoDownloadOnMetered: autoDownloadOnMetered.value,
                }))
            } else {
                await checkBrowser()
            }
            hasChecked.value = true
        } catch (error) {
            checkError.value = typeof error === 'string' ? error : 'check'
        } finally {
            isChecking.value = false
        }
        if (status.value?.can_download && status.value.auto_download && !updateError.value) {
            await download(false)
        }
    }

    async function download(manual = true) {
        const version = latestRelease.value?.tag_name
        if (!version || busy.value || !status.value?.can_download) return
        isDownloading.value = true
        progress.value = 0
        updateError.value = null
        let unlisten: (() => void) | undefined
        try {
            unlisten = await listen<UpdateProgress>('app-update-progress', ({ payload }) => {
                if (payload.version === version) progress.value = payload.total > 0 ? 100 * payload.bytes / payload.total : 0
            })
            applyStatus(await invoke<UpdateStatus>('download_app_update', { version, manual }))
        } catch (error) {
            updateError.value = typeof error === 'string' ? error : 'download'
        } finally {
            unlisten?.()
            isDownloading.value = false
        }
    }

    async function install() {
        const version = latestRelease.value?.tag_name
        if (!status.value?.ready || !version || busy.value) return
        isInstalling.value = true
        updateError.value = null
        const quests = useQuestsStore()
        let unlistenCleanup: (() => void) | undefined
        let unlistenQuest: (() => void) | undefined
        let unlisten: (() => void) | undefined
        try {
            unlistenCleanup = await listen('app-update-cleanup-started', () => quests.pauseQueueForUpdate())
            unlistenQuest = await listen<string>('app-update-quest-stopped', ({ payload }) => quests.acknowledgeStoppedQuest(payload))
            gameStoppedListener ??= listen<string>('app-update-game-stopped', ({ payload }) => quests.acknowledgeStoppedQuestGame(payload))
                .catch(error => {
                    gameStoppedListener = undefined
                    throw error
                })
            await gameStoppedListener
            unlisten = await listen('app-update-work-stopped', () => quests.acknowledgeUpdateCleanup())
            await invoke('install_app_update', { version })
        } catch (error) {
            updateError.value = typeof error === 'string' ? error : 'install'
            if (status.value && ['invalid_package', 'signature', 'cache'].includes(updateError.value)) {
                status.value.ready = false
            }
            isInstalling.value = false
        } finally {
            unlistenCleanup?.()
            unlistenQuest?.()
            unlisten?.()
            if (!isInstalling.value) quests.resumeActivityStartsAfterUpdate()
        }
    }

    function setCheckPreRelease(value: boolean) {
        if (busy.value) return
        checkPreRelease.value = value
        localStorage.setItem('checkPreRelease', String(value))
        hasChecked.value = false
        status.value = null
        latestRelease.value = null
        void checkForUpdate()
    }

    function setAutoDownload(value: boolean) {
        if (busy.value) return
        autoDownload.value = value
        localStorage.setItem('autoDownloadUpdates', String(value))
        void checkForUpdate()
    }

    function setAutoDownloadOnMetered(value: boolean) {
        if (busy.value || !autoDownload.value) return
        autoDownloadOnMetered.value = value
        localStorage.setItem('autoDownloadUpdatesOnMetered', String(value))
        void checkForUpdate()
    }

    async function initialize() {
        try {
            if (isTauri()) {
                currentVersion.value = await invoke<string>('current_app_release')
            } else {
                const response = await fetch('/version.txt')
                if (response.ok) currentVersion.value = (await response.text()).trim() || 'Dev'
            }
        } catch {
            // The normal desktop check also returns the embedded version.
        }
        if (isPreRelease.value && localStorage.getItem('checkPreRelease') === null) {
            checkPreRelease.value = true
        }
        timer ??= setInterval(() => { void checkForUpdate() }, CHECK_INTERVAL)
        await checkForUpdate()
    }

    function dispose() {
        clearInterval(timer)
        timer = undefined
        void gameStoppedListener?.then(unlisten => unlisten()).catch(() => undefined)
        gameStoppedListener = undefined
    }

    return {
        currentVersion, latestRelease, releasePage, status, checkError, updateError, isChecking,
        isDownloading, isInstalling, hasChecked, hasUpdate, isLatest, isPreRelease, checkPreRelease,
        autoDownload, progress, showUpdateIndicator, busy, checkForUpdate, download, install, setCheckPreRelease,
        setAutoDownload, autoDownloadOnMetered, setAutoDownloadOnMetered, initialize, dispose,
    }
})
