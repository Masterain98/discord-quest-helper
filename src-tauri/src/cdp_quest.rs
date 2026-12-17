//! CDP-based quest completion module
//!
//! Injects JavaScript into the Discord client via Chrome DevTools Protocol to manipulate
//! Discord's internal webpack stores (RunningGameStore, QuestsStore, FluxDispatcher, etc.),
//! making Discord itself send signed heartbeats for quest progress.
//!
//! Inspired by the approach described in aamiaa's CompleteDiscordQuest.js
//! (https://gist.github.com/aamiaa/204cd9d42013ded9faf646fae7f89fbb).
//! This is a clean-room Rust/CDP reimplementation; no source code was copied.

use anyhow::{Context, Result};
use std::time::Duration;
use tauri::Emitter;
use tokio::time::{sleep, sleep_until, Instant};

use crate::cdp_client;
use crate::cdp_game_spoof::{
    align_play_activity_heartbeat_secs, cdp_video_timeout_secs, cdp_video_timing,
    cleanup_verify_from_json, cleanup_verify_is_clean, path_templates, with_bridge, DetectableOs,
    SimulatedProcessHint,
};
use crate::models::PlayActivityHeartbeatStatus;
use discord_cdp_launch_core::is_discord_auxiliary_page;

const CDP_CLEANUP_ATTEMPTS: u32 = 5;
const CDP_CLEANUP_CANCEL_ATTEMPTS: u32 = 1;
const CDP_CLEANUP_VERIFY_TIMEOUT_SECS: u64 = 10;

/// JavaScript: Initialize quest-related Discord webpack modules and store them in window.__dqh_cdp.
///
/// Finds and caches references to:
/// - `RunningGameStore` — for spoofing running games
/// - `QuestsStore` — for querying quest progress
/// - `FluxDispatcher` — for dispatching state change events
/// - `ApplicationStreamingStore` — for spoofing stream metadata
/// - `api` — Discord's internal HTTP module (for video quests)
///
/// FRAGILE: Relies on Discord's internal webpack module structure.
const JS_INIT_QUEST_MODULES: &str = r#"
(async () => {
    try {
        const DQH_INIT_VERSION = 9;
        const required = __DQH_REQUIRED__;
        const discoverOnly = __DQH_DISCOVER_ONLY__;
        let wpRequire = webpackChunkdiscord_app.push([[Symbol()], {}, r => r]);
        webpackChunkdiscord_app.pop();

        let modules = {
            RunningGameStore: null,
            QuestsStore: null,
            FluxDispatcher: null,
            ApplicationStreamingStore: null,
            api: null,
            NativeUtils: null,
            DetectableGameStore: null
        };

        // Phase 1: Scan all webpack modules for stores (prototype-based detection)
        // and collect API module candidates (anything with get + post)
        let apiCandidates = [];
        for (const m of Object.values(wpRequire.c)) {
            try {
                const exp = m?.exports;
                if (!exp) continue;
                for (const val of [exp, ...Object.values(exp)]) {
                    try {
                        if (!val) continue;

                        // FluxDispatcher: __proto__ has flushWaitQueue (gist pattern)
                        if (!modules.FluxDispatcher && val?.__proto__?.flushWaitQueue) {
                            modules.FluxDispatcher = val;
                        }

                        // ApplicationStreamingStore: __proto__ has getStreamerActiveStreamMetadata
                        if (!modules.ApplicationStreamingStore && val?.__proto__?.getStreamerActiveStreamMetadata) {
                            modules.ApplicationStreamingStore = val;
                        }

                        // RunningGameStore: Flux store whose getRunningGames() returns an
                        // Array. Dozens of i18n modules expose a getRunningGames function
                        // that returns {locale, ast}; those must not win.
                        if (!modules.RunningGameStore && typeof val?.getRunningGames === "function") {
                            try {
                                const games = val.getRunningGames();
                                if (Array.isArray(games)) {
                                    modules.RunningGameStore = val;
                                }
                            } catch(e) {}
                        }

                        // QuestsStore: __proto__ has getQuest
                        if (!modules.QuestsStore && val?.__proto__?.getQuest) {
                            modules.QuestsStore = val;
                        }

                        // Native utils wrapper used by RunningGameStore to register
                        // setObservedGamesCallback. Translation proxies also expose
                        // these names, but claim an own getRunningGames property;
                        // the native wrapper does not (same exclusion as HTTP).
                        if (!modules.NativeUtils && !Object.hasOwn(val, "getRunningGames") && typeof val?.getDiscordUtils === "function" && typeof val?.setObservedGamesCallback === "function" && typeof val?.setGameCandidateOverrides === "function") {
                            modules.NativeUtils = val;
                        }

                        // Translation exports synthesize ALL of these methods, even
                        // through property descriptors. Only the real store exposes
                        // an Array via its games getter; never call a games function.
                        if (!modules.DetectableGameStore && typeof val?.getDetectableGame === "function" && typeof val?.getGameByExecutable === "function" && typeof val?.findGame === "function") {
                            if (Array.isArray(val.games)) modules.DetectableGameStore = val;
                        }

                        // Collect API candidates: any module with get + post functions
                        if (typeof val?.get === 'function' && typeof val?.post === 'function') {
                            apiCandidates.push(val);
                        }
                    } catch(e) {}
                }
            } catch (e) {
                continue;
            }
        }

        // Structural discovery never sends an API request. Discord's HTTP facade
        // is an object accepting request options. The callable low-level HTTP
        // library is also a webpack root export with the same method names, but
        // takes URL strings and must not create a false ambiguous match.
        // Reject translation proxies and require one unambiguous object facade.
        function hasConcreteMethod(candidate, name) {
            const seen = new Set();
            for (let owner = candidate; owner && !seen.has(owner); owner = Object.getPrototypeOf(owner)) {
                seen.add(owner);
                const descriptor = Object.getOwnPropertyDescriptor(owner, name);
                if (descriptor) {
                    return typeof (descriptor.get ? Reflect.get(candidate, name) : descriptor.value) === "function";
                }
            }
            return false;
        }
        const apiMatches = [...new Set(apiCandidates)].filter(candidate => {
            try {
                return typeof candidate === "object" &&
                    !Object.hasOwn(candidate, "getRunningGames") &&
                    ["get", "post", "put", "patch", "del"].every(name => hasConcreteMethod(candidate, name));
            } catch (_) { return false; }
        });
        modules.api = apiMatches.length === 1 ? apiMatches[0] : null;
        const missing = required.filter(([name, method]) => typeof modules[name]?.[method] !== "function")
            .map(([name, method]) => name + "." + method);
        // Web wrappers can expose the same JS methods while discord_utils is
        // unavailable. RUNNING_GAMES_CHANGE then throws asynchronously inside
        // Discord's session/overlay subscribers, after injection reports success.
        if (required.some(([name]) => name === "RunningGameStore")) {
            try {
                const native = modules.NativeUtils?.getDiscordUtils?.();
                if (!native || !["object", "function"].includes(typeof native)) {
                    missing.push("NativeUtils.discord_utils");
                } else if (typeof native.setGameCandidateOverrides !== "function") {
                    // This wrapper calls the native method unconditionally.
                    // Window/fullscreen and global-lock methods are optional.
                    missing.push("NativeUtils.discord_utils.setGameCandidateOverrides");
                }
            } catch (_) {
                missing.push("NativeUtils.discord_utils");
            }
        }
        if (missing.length) return JSON.stringify({success:false, code:"cdp_capability_missing", missing});
        if (discoverOnly) return JSON.stringify({success:true});
        const previous = window.__dqh_cdp;
        if (previous?.initialized && previous._initVersion === DQH_INIT_VERSION &&
            required.every(([name, method]) => typeof previous[name]?.[method] === "function")) {
            return JSON.stringify({success:true, cached:true});
        }
        // Adding an optional operation must retain patch bookkeeping and originals.
        if (previous?.initialized && previous._initVersion === DQH_INIT_VERSION) {
            for (const [name, module] of Object.entries(modules)) {
                if (!previous[name] && module) {
                    previous[name] = module;
                    if (name === "RunningGameStore") {
                        for (const method of ["getRunningGames", "getGameForPID", "getVisibleRunningGames",
                            "getVisibleGame", "getCurrentGameForAnalytics", "getGameForName"]) {
                            previous["_orig" + method[0].toUpperCase() + method.slice(1)] = module[method] || null;
                        }
                    }
                    if (name === "ApplicationStreamingStore") {
                        previous._origGetStreamerActiveStreamMetadata = module.getStreamerActiveStreamMetadata;
                    }
                }
            }
            return JSON.stringify({success:true, cached:true});
        }

        Object.defineProperty(window, "__dqh_cdp", {
            value: {
                ...modules,
                initialized: true,
                _initVersion: DQH_INIT_VERSION,
                // Save original functions for cleanup
            _origGetRunningGames: modules.RunningGameStore?.getRunningGames,
            _origGetGameForPID: modules.RunningGameStore?.getGameForPID || null,
            _origGetVisibleRunningGames: modules.RunningGameStore?.getVisibleRunningGames || null,
            _origGetVisibleGame: modules.RunningGameStore?.getVisibleGame || null,
            _origGetCurrentGameForAnalytics: modules.RunningGameStore?.getCurrentGameForAnalytics || null,
            _origGetGameForName: modules.RunningGameStore?.getGameForName || null,
            _origGetStreamerActiveStreamMetadata: modules.ApplicationStreamingStore?.getStreamerActiveStreamMetadata
            },
            writable: true,
            configurable: true,
            enumerable: false
        });

        return JSON.stringify({ success: true, cached: false, apiCandidates: apiCandidates.length });
    } catch (e) {
        return JSON.stringify({ success: false, error: String(e) });
    }
})()
"#;

/// Build the JavaScript payload that sends an activity quest heartbeat (`POST /quests/{id}/heartbeat`)
/// via Discord's internal API client and parses `PLAY_ACTIVITY`, `ACHIEVEMENT_IN_ACTIVITY`, or `ACHIEVEMENT_IN_GAME` progress.
fn js_play_activity_heartbeat(
    quest_id: &str,
    application_id: Option<&str>,
    terminal: bool,
) -> String {
    let quest_id_json = serde_json::to_string(quest_id).unwrap_or_else(|_| "\"\"".to_string());
    let payload = if terminal {
        serde_json::json!({ "terminal": true })
    } else {
        serde_json::json!({
            "application_id": application_id.unwrap_or_default(),
            "terminal": false
        })
    };
    let payload_json = payload.to_string();

    format!(
        r#"
(async () => {{
    try {{
        const dqh = window.__dqh_cdp;
        if (!dqh?.initialized || !dqh.api) {{
            return JSON.stringify({{ success: false, error: "Modules not initialized" }});
        }}

        const questId = {quest_id_json};
        const response = await Promise.race([
            dqh.api.post({{
                url: "/quests/" + questId + "/heartbeat",
                body: {payload_json}
            }}),
            new Promise((_, reject) => setTimeout(
                () => reject(new Error("PLAY_ACTIVITY heartbeat timed out")),
                15000
            ))
        ]);
        const body = response?.body;
        const progress = Number(
            body?.progress?.PLAY_ACTIVITY?.value
                ?? body?.progress?.ACHIEVEMENT_IN_ACTIVITY?.value
                ?? body?.progress?.ACHIEVEMENT_IN_GAME?.value
        );
        if (!body || !Number.isFinite(progress)) {{
            return JSON.stringify({{
                success: false,
                error: "Heartbeat response missing progress.PLAY_ACTIVITY.value"
            }});
        }}

        return JSON.stringify({{
            success: true,
            progress,
            completed: body.completed_at != null
                || body?.progress?.PLAY_ACTIVITY?.completed_at != null
                || body?.progress?.ACHIEVEMENT_IN_ACTIVITY?.completed_at != null
                || body?.progress?.ACHIEVEMENT_IN_GAME?.completed_at != null
        }});
    }} catch (error) {{
        return JSON.stringify({{ success: false, error: String(error) }});
    }}
}})()
"#,
    )
}

/// Build the JavaScript payload that fetches `/quests/@me` via Discord's internal API client
/// and extracts current `PLAY_ACTIVITY`, `ACHIEVEMENT_IN_ACTIVITY`, or `ACHIEVEMENT_IN_GAME` progress and completion status.
fn js_play_activity_status(quest_id: &str) -> String {
    let quest_id_json = serde_json::to_string(quest_id).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        r#"
(async () => {{
    try {{
        const dqh = window.__dqh_cdp;
        if (!dqh?.initialized || !dqh.api) {{
            return JSON.stringify({{ success: false, error: "Modules not initialized" }});
        }}

        const questId = {quest_id_json};
        const response = await Promise.race([
            dqh.api.get({{ url: "/quests/@me" }}),
            new Promise((_, reject) => setTimeout(
                () => reject(new Error("PLAY_ACTIVITY status request timed out")),
                15000
            ))
        ]);
        const body = response?.body;
        const quests = Array.isArray(body) ? body : body?.quests;
        if (!Array.isArray(quests)) {{
            return JSON.stringify({{ success: false, error: "Quest list response has no quests array" }});
        }}

        const quest = quests.find(item => item?.id === questId);
        if (!quest) {{
            return JSON.stringify({{ success: false, error: "Quest not found in /quests/@me" }});
        }}
        const userStatus = quest.user_status ?? quest.userStatus;
        const progress = Number(
            userStatus?.progress?.PLAY_ACTIVITY?.value
                ?? userStatus?.progress?.ACHIEVEMENT_IN_ACTIVITY?.value
                ?? userStatus?.progress?.ACHIEVEMENT_IN_GAME?.value
                ?? 0
        );
        const completedAt = userStatus?.completed_at ?? userStatus?.completedAt ?? null;

        return JSON.stringify({{
            success: true,
            progress: Number.isFinite(progress) ? progress : 0,
            completed: completedAt != null
        }});
    }} catch (error) {{
        return JSON.stringify({{ success: false, error: String(error) }});
    }}
}})()
"#,
    )
}

/// Generate JS to spoof a running game in RunningGameStore.
///
/// Always injects via the native observer callback (append, never prepend),
/// then dispatches `RUNNING_GAMES_CHANGE` so Discord's own heartbeat system
/// picks the synthetic game up. A synthetic positive PID is used when no real
/// process hint exists because Discord's earlier process-monitor subscribers
/// require a numeric PID before the quest heartbeat subscriber can run.
fn js_spoof_play_game(app_id: &str, app_name: &str) -> String {
    js_spoof_play_game_for(
        app_id,
        app_name,
        DetectableOs::from_host(),
        crate::game_simulator::simulated_process_hints(),
    )
}

/// Build the JavaScript payload that injects a spoofed running game entry for `host_os`
/// and optional `process_hints` into `RunningGameStore`.
fn js_spoof_play_game_for(
    app_id: &str,
    app_name: &str,
    host_os: DetectableOs,
    process_hints: Vec<SimulatedProcessHint>,
) -> String {
    let safe_app_id = serde_json::to_string(app_id).unwrap_or_else(|_| "\"\"".to_string());
    let safe_app_name = serde_json::to_string(app_name).unwrap_or_else(|_| "\"\"".to_string());
    let host_os_json =
        serde_json::to_string(host_os.as_api_tag()).unwrap_or_else(|_| "\"win32\"".to_string());
    let os_priority_json = serde_json::to_string(host_os.cdp_executable_os_priority())
        .unwrap_or_else(|_| "[\"win32\"]".to_string());
    let templates = path_templates(host_os);
    let path_templates_json = serde_json::json!({
        "cmdLine": templates.cmd_line,
        "exePath": templates.exe_path,
    })
    .to_string();
    let hints_json = serde_json::to_string(&process_hints).unwrap_or_else(|_| "[]".to_string());
    let host_hw_token_json =
        serde_json::to_string(crate::cdp_game_spoof::local_machine_renderer_hw_token())
            .unwrap_or_else(|_| "\"\"".to_string());
    let unix_host = if host_os.is_unix() { "true" } else { "false" };

    format!(
        r#"
(async () => {{
    try {{
        const dqh = window.__dqh_cdp;
        if (!dqh || !dqh.initialized) return JSON.stringify({{ success: false, error: "Modules not initialized" }});

        const hostOs = {host_os_json};
        const osPriority = {os_priority_json};
        const pathTemplates = {path_templates_json};
        const processHints = {hints_json};
        const hostHwToken = {host_hw_token_json};
        const unixHost = {unix_host};

        function sanitizeApp(name) {{
            return String(name || "Game").replace(/[\/\\:*?"<>|]/g, " ").replace(/\s+/g, " ").trim();
        }}
        function normalizeExe(raw) {{
            let file = String(raw || "").replace(/^>+/, "");
            file = file.split(/[\/\\]/).pop() || file;
            if (unixHost && /\.exe$/i.test(file)) file = file.replace(/\.exe$/i, "");
            return file;
        }}
        function appSlug(app) {{
            return app.toLowerCase().split(/\s+/).filter(Boolean).join("-");
        }}
        function render(template, app, exe) {{
            return String(template)
                .split("{{app}}").join(app)
                .split("{{app_lower}}").join(app.toLowerCase())
                .split("{{app_slug}}").join(appSlug(app))
                .split("{{exe}}").join(exe);
        }}
        function sameGame(game, fake) {{
            if (!game || !fake) return false;
            if (String(game.id) === String(fake.id)) return true;
            return fake.pid != null && game.pid === fake.pid;
        }}
        function mergeFake(games, fake) {{
            const list = Array.isArray(games) ? games.slice() : [];
            if (!fake) return list;
            if (list.some(g => sameGame(g, fake))) return list;
            list.push(fake);
            return list;
        }}
        function allocateSyntheticPid(games) {{
            const syntheticPidMin = 1000000000;
            const syntheticPidRange = 1000000000;
            const used = new Set((Array.isArray(games) ? games : [])
                .map(game => Number(game && game.pid))
                .filter(pid => Number.isInteger(pid) && pid > 0));
            for (let attempt = 0; attempt < 32; attempt++) {{
                const candidate = syntheticPidMin + Math.floor(Math.random() * syntheticPidRange);
                if (!used.has(candidate)) return candidate;
            }}
            for (let offset = 0; offset <= used.size; offset++) {{
                const candidate = syntheticPidMin + offset;
                if (!used.has(candidate)) return candidate;
            }}
            throw new Error("Could not allocate a synthetic game PID");
        }}
        function detectableGamesPayload() {{
            const store = dqh.DetectableGameStore;
            if (!store) return [];
            const raw = store.games;
            // GAMES_DATABASE_UPDATE is persisted by Discord. A malformed row is
            // inserted before its name is read, breaking every subsequent boot.
            // Fail closed for the whole payload, including cached/legacy bridges.
            if (!Array.isArray(raw) || !raw.every(game => game &&
                typeof game.id === "string" && typeof game.name === "string" &&
                Array.isArray(game.executables) && game.executables.every(exe =>
                    exe && typeof exe.name === "string" && typeof exe.os === "string") &&
                Array.isArray(game.aliases) && game.aliases.every(alias => typeof alias === "string") &&
                Array.isArray(game.thirdPartySkus))) return [];
            // The event consumes API names, whereas the store uses camelCase.
            return raw.map(game => ({{ ...game, third_party_skus: game.thirdPartySkus }}));
        }}
        function reregisterObserver() {{
            try {{
                const games = detectableGamesPayload();
                dqh._detectableGamesPayload = games;
                if (games.length > 0 && dqh.FluxDispatcher) {{
                    const pending = dqh.FluxDispatcher.dispatch({{ type: "GAMES_DATABASE_UPDATE", games }});
                    if (pending && typeof pending.then === "function") pending.catch(() => {{}});
                }}
            }} catch(e) {{}}
        }}

        const applicationId = {safe_app_id};
        const applicationName = {safe_app_name};
        let exeName = unixHost ? sanitizeApp(applicationName) : sanitizeApp(applicationName) + ".exe";
        let allExeNames = [];
        let selectedOs = null;
        let appDataDebug = null;
        try {{
            const res = await dqh.api.get({{ url: "/applications/public?application_ids=" + applicationId }});
            if (res && res.body && res.body[0]) {{
                const appData = res.body[0];
                appDataDebug = appData.name;
                const allExes = appData.executables || [];
                allExeNames = allExes.map(x => x && x.name).filter(Boolean);
                let selected = null;
                for (const os of osPriority) {{
                    selected = allExes.find(x => x && x.os === os && typeof x.name === "string" && x.name.trim().length > 0);
                    if (selected) {{ selectedOs = os; break; }}
                }}
                if (!selected && allExes[0] && typeof allExes[0].name === "string" && allExes[0].name.trim().length > 0) {{
                    selected = allExes[0];
                    selectedOs = allExes[0].os || null;
                }}
                if (selected && selected.name) {{
                    exeName = normalizeExe(selected.name);
                }}
            }}
        }} catch(e) {{}}

        exeName = normalizeExe(exeName);
        const hint = (processHints || []).find(h => {{
            const base = String(h.exePath || "").split(/[\/\\]/).pop() || "";
            return (h.exeName && h.exeName.toLowerCase() === exeName.toLowerCase())
                || base.toLowerCase() === exeName.toLowerCase();
        }});
        const builtCmd = render(pathTemplates.cmdLine, sanitizeApp(applicationName), exeName);
        const builtPath = render(pathTemplates.exePath, sanitizeApp(applicationName), exeName);

        let seenMatch = null;
        let seenGames = [];
        try {{
            const seen = typeof dqh.RunningGameStore.getGamesSeen === "function"
                ? dqh.RunningGameStore.getGamesSeen(false)
                : [];
            if (Array.isArray(seen)) {{
                seenGames = seen;
                seenMatch = seen.find(g => g && String(g.id) === String(applicationId)) || null;
            }}
        }} catch(e) {{}}

        const fakeGame = {{
            id: applicationId,
            name: applicationName,
            origGameName: applicationName,
            processName: applicationName,
            hidden: false,
            elevated: false,
            sandboxed: false,
            lastFocused: 0,
            start: Date.now(),
            exePath: (hint && hint.exePath) || (seenMatch && seenMatch.exePath) || builtPath,
            exeName: exeName,
            cmdLine: (hint && hint.cmdLine) || (seenMatch && seenMatch.cmdLine) || builtCmd,
            windowHandle: null,
            fullscreenType: null,
            isLauncher: false,
            distributor: seenMatch && seenMatch.distributor !== undefined ? seenMatch.distributor : undefined,
            sku: seenMatch && seenMatch.sku !== undefined ? seenMatch.sku : undefined,
            gameMetadata: undefined,
            executableFingerprint: undefined
        }};
        if (seenMatch && seenMatch.nativeProcessObserverId != null) {{
            fakeGame.nativeProcessObserverId = seenMatch.nativeProcessObserverId;
        }}
        if (hint && hint.pid) {{
            fakeGame.pid = hint.pid;
            fakeGame.pidPath = [hint.pid];
            try {{
                const utils = dqh.NativeUtils && dqh.NativeUtils.getDiscordUtils && dqh.NativeUtils.getDiscordUtils();
                if (utils && typeof utils.getWindowHandleFromPid === "function") {{
                    const handle = utils.getWindowHandleFromPid(hint.pid);
                    if (handle != null && handle !== "0") fakeGame.windowHandle = String(handle);
                }}
                if (utils && typeof utils.getWindowFullscreenTypeByPid === "function") {{
                    const fullscreen = utils.getWindowFullscreenTypeByPid(hint.pid);
                    if (fullscreen != null) fakeGame.fullscreenType = fullscreen;
                }} else if (dqh.NativeUtils && typeof dqh.NativeUtils.GetWindowFullscreenTypeByPid === "function") {{
                    const fullscreen = dqh.NativeUtils.GetWindowFullscreenTypeByPid(hint.pid);
                    if (fullscreen != null) fakeGame.fullscreenType = fullscreen;
                }}
            }} catch(e) {{}}
        }}

        let realGames = [];
        try {{
            const rawReal = dqh._origGetRunningGames.call(dqh.RunningGameStore);
            if (Array.isArray(rawReal)) realGames.push(...rawReal);
        }} catch(e) {{
            try {{
                const rawReal = dqh._origGetRunningGames();
                if (Array.isArray(rawReal)) realGames.push(...rawReal);
            }} catch(e2) {{}}
        }}
        if (!(hint && hint.pid)) {{
            // Discord's native game/session subscribers call PID APIs before
            // QuestProgressManager. They accept a positive integer even when
            // no OS process exists, while an absent PID aborts the dispatch.
            // Use a high synthetic value instead of monitoring an unrelated
            // real process; avoid collisions with games already in the store.
            fakeGame.pid = allocateSyntheticPid(realGames);
        }}

        // Synthesize a valid 196-char Base64 executableFingerprint matching
        // discord_utils.node (sub_a3990 -> sub_a4120 -> sub_1350, 0x92 = 146 bytes)
        let fingerprintError = null;
        dqh._lastFingerprintError = null;
        try {{
            if (typeof crypto !== "undefined" && crypto.subtle && typeof crypto.subtle.digest === "function") {{
                const enc = new TextEncoder();
                const sha256 = async (text) => new Uint8Array(await crypto.subtle.digest("SHA-256", enc.encode(text)));
                let currentUserId = "";
                try {{
                    const wpReq = webpackChunkdiscord_app.push([[Symbol()], {{}}, r => r]);
                    webpackChunkdiscord_app.pop();
                    for (const m of Object.values(wpReq.c)) {{
                        try {{
                            const exp = m?.exports;
                            const u = exp?.default?.getCurrentUser?.() || exp?.Ay?.getCurrentUser?.();
                            if (u && u.id) {{ currentUserId = String(u.id); break; }}
                            const authId = exp?.default?.getId?.() || exp?.Ay?.getId?.();
                            if (typeof authId === "string" && /^\d+$/.test(authId)) {{ currentUserId = authId; break; }}
                        }} catch(_) {{}}
                    }}
                }} catch(_) {{}}
                if (!currentUserId) {{
                    fingerprintError = "missing_current_user_id";
                    dqh._lastFingerprintError = fingerprintError;
                }} else {{
                    const xorKey = await sha256(currentUserId + "https://discord.com/careers");
                    let harvestedHw = null;
                    for (const cand of realGames) {{
                        if (!cand || typeof cand.executableFingerprint !== "string" || cand.executableFingerprint.length !== 196) continue;
                        try {{
                            const raw = Uint8Array.from(atob(cand.executableFingerprint), c => c.charCodeAt(0));
                            if (raw.length === 0x92 && raw[0] === 0x01) {{
                                const plain = new Uint8Array(0x92);
                                plain[0] = raw[0];
                                for (let i = 1; i < 0x92; i++) plain[i] = raw[i] ^ xorKey[(i - 1) & 31];
                                const plainView = new DataView(plain.buffer);
                                const flags = plain[1];
                                const fileSizeLow = plainView.getUint32(0x02, true);
                                const fileSizeHigh = plainView.getUint32(0x06, true);
                                const tds = plainView.getUint32(0x0A, true);
                                const imgSize = plainView.getUint32(0x0E, true);
                                // File signing status does not determine the machine/user hash.
                                if ((flags & 0xFC) === 0
                                    && fileSizeHigh === 0 && fileSizeLow >= 4096
                                    && tds >= 0x386D4380 && tds <= 0x7FFFFFFF
                                    && imgSize >= 0x1000 && (imgSize & 0xFFF) === 0) {{
                                    harvestedHw = plain.slice(0x32, 0x52);
                                    break;
                                }}
                            }}
                        }} catch(_) {{}}
                    }}
                    const normPath = String(fakeGame.exePath || "").toLowerCase().replace(/\\/g, "/").split("/").filter(Boolean).slice(-2).join("/");
                    const seed = applicationId + ":" + normPath;
                    const seedHash = await sha256("seed:" + seed);
                    const seedView = new DataView(seedHash.buffer);
                    const baseMb = 20 + (seedView.getUint32(0, true) % 120);
                    const extraBytes = (seedView.getUint32(4, true) % 1024) * 512;
                    const fileSize = BigInt(baseMb * 1024 * 1024 + extraBytes);
                    const timeDateStamp = (1704067200 + (seedView.getUint32(8, true) % 55000000)) >>> 0;
                    const pages = 0x3800 + (seedView.getUint16(12, true) % 0x4000);
                    const sizeOfImage = (pages * 0x1000) >>> 0;
                    const hPeHeaders = await sha256("PE_HEADERS_V1:" + seed + ":" + timeDateStamp + ":" + sizeOfImage);
                    const hSections = await sha256("PE_SECTIONS_V1:" + seed + ":" + sizeOfImage);
                    const hCert = await sha256("AUTHENTICODE_CERT_V1:" + seed);
                    const buf = new Uint8Array(0x92);
                    const pktView = new DataView(buf.buffer);
                    const isPe64 = selectedOs === "win32" || normPath.endsWith(".exe");
                    buf[0x00] = 0x01; // version = 1 (un-XORed in sub_1350)
                    buf[0x01] = isPe64 ? 0x03 : 0x01; // flags = is_signed (0x01) | is_pe64 (0x02 for Windows PE64)
                    pktView.setBigUint64(0x02, fileSize, true);
                    pktView.setUint32(0x0A, timeDateStamp, true);
                    pktView.setUint32(0x0E, sizeOfImage, true);
                    buf.set(hPeHeaders, 0x12);
                    if (harvestedHw && harvestedHw.length === 32) {{
                        buf.set(harvestedHw, 0x32);
                    }} else {{
                        const hHw = (typeof hostHwToken === "string" && hostHwToken.length > 0)
                            ? await sha256(hostHwToken + ":" + currentUserId)
                            : await sha256("hw:" + hostOs + ":" + (navigator.hardwareConcurrency || 8) + ":" + currentUserId);
                        buf.set(hHw, 0x32);
                    }}
                    buf.set(hSections, 0x52);
                    buf.set(hCert, 0x72);
                    const out = new Uint8Array(0x92);
                    out[0] = buf[0];
                    for (let i = 1; i < 0x92; i++) out[i] = buf[i] ^ xorKey[(i - 1) & 31];
                    let bin = "";
                    for (let i = 0; i < out.length; i++) bin += String.fromCharCode(out[i]);
                    fakeGame.executableFingerprint = btoa(bin);
                }}
            }} else {{
                fingerprintError = "webcrypto_subtle_unavailable";
                dqh._lastFingerprintError = fingerprintError;
            }}
        }} catch(fpErr) {{
            fingerprintError = String(fpErr);
            dqh._lastFingerprintError = fingerprintError;
        }}

        dqh._spoofActive = true;
        dqh._fakeGame = fakeGame;
        dqh._fakeApplicationId = applicationId;

        function subscribeHeartbeats() {{
            dqh._lastProgress = 0;
            dqh._completed = false;
            dqh._heartbeatCount = 0;
            dqh._lastHeartbeatRaw = null;
            if (dqh._heartbeatFn && dqh.FluxDispatcher) {{
                try {{ dqh.FluxDispatcher.unsubscribe("QUESTS_SEND_HEARTBEAT_SUCCESS", dqh._heartbeatFn); }} catch(e) {{}}
            }}
            let heartbeatFn = data => {{
                try {{
                    dqh._heartbeatCount++;
                    try {{ dqh._lastHeartbeatRaw = JSON.stringify(data).substring(0, 500); }} catch(e2) {{}}
                    let progress = 0;
                    if (data && data.userStatus) {{
                        if (data.userStatus.progress) {{
                            const vals = Object.values(data.userStatus.progress);
                            if (vals.length > 0 && vals[0].value !== undefined) {{
                                progress = Math.floor(vals[0].value);
                            }}
                        }} else if (data.userStatus.streamProgressSeconds !== undefined) {{
                            progress = data.userStatus.streamProgressSeconds;
                        }}
                        dqh._completed = !!data.userStatus.completedAt;
                    }}
                    dqh._lastProgress = progress;
                }} catch(e) {{}}
            }};
            dqh._heartbeatFn = heartbeatFn;
            dqh.FluxDispatcher.subscribe("QUESTS_SEND_HEARTBEAT_SUCCESS", heartbeatFn);

            dqh._lastHeartbeatFailure = null;
            if (dqh._heartbeatFailFn && dqh.FluxDispatcher) {{
                try {{ dqh.FluxDispatcher.unsubscribe("QUESTS_SEND_HEARTBEAT_FAILURE", dqh._heartbeatFailFn); }} catch(e) {{}}
            }}
            let heartbeatFailFn = data => {{
                try {{
                    dqh._lastHeartbeatFailure = JSON.stringify(data).substring(0, 500);
                }} catch(e) {{
                    dqh._lastHeartbeatFailure = "failed to serialize";
                }}
            }};
            dqh._heartbeatFailFn = heartbeatFailFn;
            dqh.FluxDispatcher.subscribe("QUESTS_SEND_HEARTBEAT_FAILURE", heartbeatFailFn);
        }}

        function patchedGetRunningGames() {{
            let games = [];
            try {{ games = dqh._origGetRunningGames.call(dqh.RunningGameStore); }} catch(e) {{
                try {{ games = dqh._origGetRunningGames(); }} catch(e2) {{ games = []; }}
            }}
            return mergeFake(games, dqh._fakeGame);
        }}
        function patchedGetGameForPID(p) {{
            return patchedGetRunningGames().find(x => x.pid === p);
        }}
        function patchedGetGameForName(name) {{
            const needle = String(name || "").toLowerCase();
            return patchedGetRunningGames().find(x => x && String(x.name || "").toLowerCase() === needle) || null;
        }}
        function patchedGetVisibleGame() {{
            if (dqh._spoofActive && dqh._fakeGame && !dqh._fakeGame.hidden) return dqh._fakeGame;
            let visible = null;
            try {{ visible = dqh._origGetVisibleGame && dqh._origGetVisibleGame.call(dqh.RunningGameStore); }} catch(e) {{}}
            if (visible) return visible;
            return patchedGetRunningGames().find(g => g && !g.hidden) || dqh._fakeGame || null;
        }}
        function patchedGetCurrentGameForAnalytics() {{
            if (dqh._spoofActive && dqh._fakeGame) return dqh._fakeGame;
            let current = null;
            try {{ current = dqh._origGetCurrentGameForAnalytics && dqh._origGetCurrentGameForAnalytics.call(dqh.RunningGameStore); }} catch(e) {{}}
            if (current) return current;
            return patchedGetRunningGames()[0] || dqh._fakeGame || null;
        }}
        function patchVisibleAccessor(store, origVisible) {{
            if (typeof origVisible !== "function") return;
            store.getVisibleRunningGames = function () {{
                let games = [];
                try {{ games = origVisible.call(store); }} catch(e) {{
                    try {{ games = origVisible(); }} catch(e2) {{ games = []; }}
                }}
                return mergeFake(games, dqh._fakeGame);
            }};
        }}
        dqh.RunningGameStore.getRunningGames = patchedGetRunningGames;
        dqh.RunningGameStore.getGameForPID = patchedGetGameForPID;
        if (typeof dqh._origGetGameForName === "function") dqh.RunningGameStore.getGameForName = patchedGetGameForName;
        if (typeof dqh._origGetVisibleGame === "function") dqh.RunningGameStore.getVisibleGame = patchedGetVisibleGame;
        if (typeof dqh._origGetCurrentGameForAnalytics === "function") dqh.RunningGameStore.getCurrentGameForAnalytics = patchedGetCurrentGameForAnalytics;
        patchVisibleAccessor(dqh.RunningGameStore, dqh._origGetVisibleRunningGames);

        let patchCount = 1;
        const broadPatched = [];
        try {{
            const wpReq = webpackChunkdiscord_app.push([[Symbol()], {{}}, r => r]);
            webpackChunkdiscord_app.pop();
            for (const m of Object.values(wpReq.c)) {{
                try {{
                    const exp = m?.exports;
                    if (!exp) continue;
                    for (const key of Object.keys(exp)) {{
                        try {{
                            const val = exp[key];
                            if (val && val !== dqh.RunningGameStore && typeof val.getRunningGames === 'function') {{
                                let sample = null;
                                try {{ sample = val.getRunningGames(); }} catch(e) {{ continue; }}
                                if (!Array.isArray(sample)) continue;
                                const origFn = val.getRunningGames;
                                const origPidFn = typeof val.getGameForPID === 'function' ? val.getGameForPID : null;
                                const origVisibleFn = typeof val.getVisibleRunningGames === 'function' ? val.getVisibleRunningGames : null;
                                val.getRunningGames = patchedGetRunningGames;
                                if (origPidFn) val.getGameForPID = patchedGetGameForPID;
                                patchVisibleAccessor(val, origVisibleFn);
                                broadPatched.push({{ val, origFn, origPidFn, origVisibleFn }});
                                patchCount++;
                            }}
                        }} catch(e) {{}}
                    }}
                }} catch(e) {{}}
            }}
        }} catch(e) {{}}
        dqh._broadPatched = broadPatched;

        let wrappedObserver = false;
        if (dqh.NativeUtils && typeof dqh.NativeUtils.setObservedGamesCallback === "function" && !dqh._origSetObservedGamesCallback) {{
            const origObserved = dqh.NativeUtils.setObservedGamesCallback.bind(dqh.NativeUtils);
            dqh._origSetObservedGamesCallback = origObserved;
            dqh.NativeUtils.setObservedGamesCallback = function(config, flag, cb, userId) {{
                const wrappedCb = function(games) {{
                    if (!dqh._spoofActive || !dqh._fakeGame) return cb(games);
                    return cb(mergeFake(games, dqh._fakeGame));
                }};
                return origObserved(config, flag, wrappedCb, userId);
            }};
            wrappedObserver = true;
            reregisterObserver();
        }}

        dqh._dispatchInterceptCount = 0;
        if (!dqh._origDispatch) {{
            const origDispatch = dqh.FluxDispatcher.dispatch.bind(dqh.FluxDispatcher);
            dqh._origDispatch = origDispatch;
            dqh.FluxDispatcher.dispatch = function(event) {{
                if (event && event.type === "RUNNING_GAMES_CHANGE" && dqh._fakeGame && dqh._spoofActive) {{
                    const before = Array.isArray(event.games) ? event.games.length : 0;
                    const already = Array.isArray(event.games) && event.games.some(g => sameGame(g, dqh._fakeGame));
                    event.games = mergeFake(event.games, dqh._fakeGame);
                    if (!already) {{
                        if (!event.added) event.added = [];
                        if (!event.added.some(g => sameGame(g, dqh._fakeGame))) {{
                            event.added.push(dqh._fakeGame);
                        }}
                    }}
                    if (event.removed) {{
                        event.removed = event.removed.filter(g => !sameGame(g, dqh._fakeGame));
                    }}
                    if (event.games.length !== before) dqh._dispatchInterceptCount++;
                }}
                return origDispatch(event);
            }};
        }}

        const mergedGames = mergeFake(realGames, fakeGame);
        subscribeHeartbeats();
        dqh.FluxDispatcher.dispatch({{ type: "RUNNING_GAMES_CHANGE", removed: [], added: [fakeGame], games: mergedGames }});

        return JSON.stringify({{ success: true, wrappedObserver, pid: fakeGame.pid || null, patchCount: patchCount, exeName: exeName, allExeNames: allExeNames, appDataName: appDataDebug, realGamesCount: realGames.length, mergedCount: mergedGames.length, hostOs: hostOs, selectedOs: selectedOs, usedHint: !!hint, hasFingerprint: typeof fakeGame.executableFingerprint === "string", fingerprintError: fingerprintError }});
    }} catch (e) {{
        return JSON.stringify({{ success: false, error: String(e) }});
    }}
}})()
"#
    )
}

/// Generate JS to spoof streaming metadata in ApplicationStreamingStore.
///
/// Overrides `getStreamerActiveStreamMetadata()` to return metadata indicating
/// the user is streaming the specified application.
fn js_spoof_stream(app_id: &str) -> String {
    let safe_app_id = serde_json::to_string(app_id).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        r#"
(() => {{
    try {{
        const dqh = window.__dqh_cdp;
        if (!dqh || !dqh.initialized) return JSON.stringify({{ success: false, error: "Modules not initialized" }});

        const pid = Math.floor(Math.random() * 30000) + 1000;

        dqh.ApplicationStreamingStore.getStreamerActiveStreamMetadata = () => ({{
            id: {safe_app_id},
            pid: pid,
            sourceName: null
        }});

        // Subscribe to heartbeat success events for progress tracking
        dqh._lastProgress = 0;
        dqh._completed = false;
        let heartbeatFn = data => {{
            try {{
                let progress = 0;
                if (data && data.userStatus) {{
                    if (data.userStatus.progress) {{
                        const vals = Object.values(data.userStatus.progress);
                        if (vals.length > 0 && vals[0].value !== undefined) {{
                            progress = Math.floor(vals[0].value);
                        }}
                    }} else if (data.userStatus.streamProgressSeconds !== undefined) {{
                        progress = data.userStatus.streamProgressSeconds;
                    }}
                    dqh._completed = !!data.userStatus.completedAt;
                }}
                dqh._lastProgress = progress;
            }} catch(e) {{}}
        }};
        dqh._heartbeatFn = heartbeatFn;
        dqh.FluxDispatcher.subscribe("QUESTS_SEND_HEARTBEAT_SUCCESS", heartbeatFn);

        return JSON.stringify({{ success: true }});
    }} catch (e) {{
        return JSON.stringify({{ success: false, error: String(e) }});
    }}
}})()
"#
    )
}

/// Generate JS for video quest completion (fire-and-forget pattern).
///
/// Uses Discord's internal `api.post()` to send video-progress updates,
/// bypassing external API signature requirements.
///
/// The async loop is launched and stored as a global Promise (to prevent GC).
/// Progress/completion/errors are written to `window.__dqh_cdp._video*` fields
/// and polled from Rust. CDP awaits only the bounded enrollment preflight,
/// never the long-running progress Promise ("Promise was collected" error).
///
/// Mirrors the gist's time-bound approach: Discord validates that the
/// submitted timestamp doesn't exceed `(now - enrolledAt) + maxFuture`.
fn js_start_video_quest(quest_id: &str, seconds_needed: u32, initial_seconds: f64) -> String {
    let timing = cdp_video_timing();
    format!(
        r#"
(async () => {{
    try {{
        const dqh = window.__dqh_cdp;
        if (!dqh || !dqh.initialized) return JSON.stringify({{ success: false, error: "Modules not initialized" }});

        const questId = "{quest_id}";
        const secondsNeeded = {seconds_needed};

        // Enrollment through Helper's HTTP API may not yet be in Discord's store.
        // Read the missing data directly instead of navigating or reloading Discord.
        function enrollmentTime(value) {{
            if (!value) return NaN;
            return new Date(value).getTime();
        }}
        let quest = null;
        try {{ quest = dqh.QuestsStore.getQuest(questId); }} catch (_) {{}}
        let enrolledAt = enrollmentTime(quest?.userStatus?.enrolledAt);
        if (!Number.isFinite(enrolledAt)) {{
            let timer;
            let response;
            try {{
                response = await Promise.race([
                    dqh.api.get({{ url: "/quests/@me" }}),
                    new Promise((_, reject) => {{
                        timer = setTimeout(() => reject(new Error("Video quest enrollment request timed out after 10000ms")), 10000);
                    }})
                ]);
            }} catch (error) {{
                return JSON.stringify({{ success: false, error: "Failed to fetch video quest enrollment: " + String(error) }});
            }} finally {{
                clearTimeout(timer);
            }}
            const body = response?.body;
            const quests = Array.isArray(body) ? body : body?.quests;
            if (!Array.isArray(quests)) {{
                return JSON.stringify({{ success: false, error: "Video quest enrollment response has no quests array" }});
            }}
            quest = quests.find(item => item?.id === questId);
            if (!quest) {{
                return JSON.stringify({{ success: false, error: "Quest not found in /quests/@me" }});
            }}
            const status = quest.user_status ?? quest.userStatus;
            const value = status?.enrolled_at ?? status?.enrolledAt;
            if (!value) {{
                return JSON.stringify({{ success: false, error: "Quest not enrolled" }});
            }}
            enrolledAt = enrollmentTime(value);
            if (!Number.isFinite(enrolledAt)) {{
                return JSON.stringify({{ success: false, error: "Quest enrollment timestamp is invalid" }});
            }}
        }}
        // Cleanup may have run while the read was pending. Never restart that run.
        if (window.__dqh_cdp !== dqh || !dqh.initialized) {{
            return JSON.stringify({{ success: false, error: "Video quest startup cancelled during enrollment lookup" }});
        }}

        // Initialize video state fields (polled by Rust)
        dqh._videoQuestId = questId;
        dqh._videoProgress = {initial_seconds};
        dqh._videoCompleted = false;
        dqh._videoError = null;
        dqh._videoResult = null;
        dqh._videoRunning = true;

        // Launch the async loop and store the Promise globally to prevent V8 GC
        dqh._videoPromise = (async () => {{
            try {{
                let secondsDone = {initial_seconds};
                const speed = {video_speed};
                const interval = {video_interval};
                const maxFuture = {video_max_future};
                let completed = false;
                let consecutiveErrors = 0;
                const maxErrors = 10;
                let debugFirstResponse = null;
                let apiCallCount = 0;
                const API_TIMEOUT = 15000; // 15s timeout per API call
                const isRunning = () => window.__dqh_cdp === dqh && dqh.initialized && dqh._videoRunning;

                // Helper: call api.post with a timeout to prevent hanging on wrong module
                async function apiPost(opts) {{
                    let timer;
                    try {{
                        return await Promise.race([
                            dqh.api.post(opts),
                            new Promise((_, reject) => {{ timer = setTimeout(() => reject(new Error("API call timed out after " + API_TIMEOUT + "ms — possible wrong API module")), API_TIMEOUT); }})
                        ]);
                    }} finally {{ clearTimeout(timer); }}
                }}

                while (isRunning()) {{
                    const maxAllowed = Math.floor((Date.now() - enrolledAt) / 1000) + maxFuture;
                    const diff = maxAllowed - secondsDone;
                    const timestamp = secondsDone + speed;

                    if (diff >= speed) {{
                        try {{
                            const res = await apiPost({{
                                url: "/quests/" + questId + "/video-progress",
                                body: {{ timestamp: Math.min(secondsNeeded, timestamp + Math.random()) }}
                            }});
                            if (!isRunning()) return;
                            apiCallCount++;
                            if (!debugFirstResponse) {{
                                try {{ debugFirstResponse = JSON.stringify(res).substring(0, 500); }} catch(e2) {{ debugFirstResponse = String(res); }}
                                // Validate: real API returns object with body, wrong module returns locale/ast
                                if (res && !res.body && (res.locale || res.ast !== undefined)) {{
                                    const err = "API module mismatch: got i18n/locale response instead of HTTP API. Response: " + debugFirstResponse;
                                    dqh._videoError = err;
                                    dqh._videoResult = JSON.stringify({{ success: false, error: err, apiModuleWrong: true }});
                                    dqh._videoRunning = false;
                                    return;
                                }}
                            }}
                            completed = res?.body?.completed_at != null;
                            secondsDone = Math.min(secondsNeeded, timestamp);
                            consecutiveErrors = 0;
                            dqh._videoProgress = secondsDone;
                            dqh._videoCompleted = completed;
                        }} catch (e) {{
                            if (!isRunning()) return;
                            consecutiveErrors++;
                            dqh._videoError = String(e);
                            if (consecutiveErrors >= maxErrors) {{
                                dqh._videoResult = JSON.stringify({{ success: false, error: "Too many consecutive errors (" + maxErrors + "): " + String(e), secondsDone, apiCallCount, debugFirstResponse }});
                                dqh._videoRunning = false;
                                return;
                            }}
                            await new Promise(r => setTimeout(r, 5000));
                            continue;
                        }}
                    }}

                    if (completed || secondsDone >= secondsNeeded) {{
                        break;
                    }}
                    await new Promise(r => setTimeout(r, interval * 1000));
                }}

                if (!isRunning()) return;

                // Final submission to ensure completion
                if (!completed) {{
                    try {{
                        const res = await apiPost({{
                            url: "/quests/" + questId + "/video-progress",
                            body: {{ timestamp: secondsNeeded }}
                        }});
                        if (!isRunning()) return;
                        apiCallCount++;
                        if (!debugFirstResponse) {{
                            try {{ debugFirstResponse = JSON.stringify(res).substring(0, 500); }} catch(e2) {{ debugFirstResponse = String(res); }}
                        }}
                        completed = res?.body?.completed_at != null;
                        dqh._videoCompleted = completed;
                    }} catch(e) {{
                        if (!isRunning()) return;
                        dqh._videoError = "Final post failed: " + String(e);
                    }}
                }}

                // Read actual quest status from QuestsStore for verification
                let storeProgress = null;
                let storeCompleted = false;
                try {{
                    const q = dqh.QuestsStore.getQuest(questId);
                    if (q && q.userStatus) {{
                        storeCompleted = !!q.userStatus.completedAt;
                        if (q.userStatus.progress) {{
                            const vals = Object.values(q.userStatus.progress);
                            if (vals.length > 0 && vals[0].value !== undefined) {{
                                storeProgress = vals[0].value;
                            }}
                        }}
                    }}
                }} catch(e) {{}}

                dqh._videoProgress = secondsDone;
                dqh._videoResult = JSON.stringify({{ success: true, finalSeconds: secondsDone, completed, apiCallCount, debugFirstResponse, storeProgress, storeCompleted }});
            }} catch (e) {{
                dqh._videoError = String(e);
                dqh._videoResult = JSON.stringify({{ success: false, error: String(e) }});
            }} finally {{
                dqh._videoRunning = false;
            }}
        }})();

        return JSON.stringify({{ success: true, started: true }});
    }} catch (e) {{
        return JSON.stringify({{ success: false, error: String(e) }});
    }}
}})()
"#,
        quest_id = quest_id,
        seconds_needed = seconds_needed,
        initial_seconds = initial_seconds,
        video_speed = timing.speed,
        video_interval = timing.interval,
        video_max_future = timing.max_future
    )
}

/// Generate JS to query quest progress.
///
/// Priority order:
/// 1. Video quest state (set by JS video loop, polled from `_videoProgress`)
/// 2. Direct API call via `dqh.api.get("/quests/@me")` — most reliable for play/stream quests
///    because QuestsStore cache is stale and QUESTS_SEND_HEARTBEAT_SUCCESS may not fire reliably
/// 3. Heartbeat subscription data (`_lastProgress`)
/// 4. QuestsStore fallback (may be stale)
fn js_query_progress(quest_id: &str) -> String {
    format!(
        r#"
(async () => {{
    try {{
        const dqh = window.__dqh_cdp;
        if (!dqh || !dqh.initialized) return JSON.stringify({{ success: false, error: "Modules not initialized" }});

        // Check video quest progress (set by video JS loop) — only if this quest owns the video state
        const isVideoQuest = dqh._videoQuestId === "{quest_id}";
        if (isVideoQuest && dqh._videoProgress !== undefined && dqh._videoProgress > 0) {{
            return JSON.stringify({{ success: true, progress: dqh._videoProgress, completed: !!dqh._videoCompleted, source: "video", error: dqh._videoError || null, videoResult: dqh._videoResult || null, videoRunning: !!dqh._videoRunning }});
        }}
        if (isVideoQuest && dqh._videoResult) {{
            return JSON.stringify({{ success: true, progress: dqh._videoProgress || 0, completed: !!dqh._videoCompleted, source: "video_result", videoResult: dqh._videoResult, videoRunning: false }});
        }}
        if (isVideoQuest && dqh._videoError) {{
            return JSON.stringify({{ success: true, progress: 0, completed: false, source: "video_error", error: dqh._videoError, videoRunning: !!dqh._videoRunning }});
        }}

        // Diagnostics: running games count + heartbeat failure info + dispatch intercept count
        let diagRunning = -1;
        try {{ diagRunning = dqh.RunningGameStore.getRunningGames().length; }} catch(e) {{}}
        const diagHbFail = dqh._lastHeartbeatFailure || null;
        const diagHbProgress = dqh._lastProgress || 0;
        const diagHbCount = dqh._heartbeatCount || 0;
        const diagInterceptCount = dqh._dispatchInterceptCount || 0;

        // For play/stream quests: fetch fresh progress directly from Discord API.
        // QuestsStore cache is stale and QUESTS_SEND_HEARTBEAT_SUCCESS may not fire.
        if (dqh.api) {{
            try {{
                const res = await dqh.api.get({{ url: "/quests/@me" }});
                if (res && res.body && Array.isArray(res.body)) {{
                    const quest = res.body.find(q => q.id === "{quest_id}");
                    if (quest && quest.user_status) {{
                        const completed = !!quest.user_status.completed_at;
                        let progressSeconds = 0;
                        if (quest.user_status.progress) {{
                            const vals = Object.values(quest.user_status.progress);
                            if (vals.length > 0 && vals[0].value !== undefined) {{
                                progressSeconds = vals[0].value;
                            }}
                        }} else if (quest.user_status.stream_progress_seconds !== undefined) {{
                            progressSeconds = quest.user_status.stream_progress_seconds;
                        }}
                        return JSON.stringify({{ success: true, progress: progressSeconds, completed, source: "api",
                            diagRunningGames: diagRunning, diagHeartbeatFailure: diagHbFail,
                            diagHeartbeatProgress: diagHbProgress, diagHeartbeatCount: diagHbCount, diagInterceptCount: diagInterceptCount }});
                    }}
                }}
            }} catch(e) {{
                // API call failed, fall through to other sources
            }}
        }}

        // Heartbeat subscription data
        if (dqh._lastProgress !== undefined && dqh._lastProgress > 0) {{
            return JSON.stringify({{ success: true, progress: dqh._lastProgress, completed: !!dqh._completed, source: "heartbeat",
                diagRunningGames: diagRunning, diagHeartbeatFailure: diagHbFail, diagInterceptCount: diagInterceptCount }});
        }}

        // Fallback: QuestsStore (may be stale)
        const quest = dqh.QuestsStore.getQuest("{quest_id}");
        if (!quest) return JSON.stringify({{ success: false, error: "Quest not found in QuestsStore" }});

        const userStatus = quest.userStatus;
        if (!userStatus) return JSON.stringify({{ success: true, progress: 0, completed: false, source: "store_no_status",
            diagRunningGames: diagRunning, diagHeartbeatFailure: diagHbFail, diagInterceptCount: diagInterceptCount }});

        const completed = !!userStatus.completedAt;

        let progressSeconds = 0;
        if (userStatus.progress) {{
            const vals = Object.values(userStatus.progress);
            if (vals.length > 0 && vals[0].value !== undefined) {{
                progressSeconds = vals[0].value;
            }}
        }} else if (userStatus.streamProgressSeconds !== undefined) {{
            progressSeconds = userStatus.streamProgressSeconds;
        }}

        return JSON.stringify({{ success: true, progress: progressSeconds, completed, source: "store",
            diagRunningGames: diagRunning, diagHeartbeatFailure: diagHbFail, diagInterceptCount: diagInterceptCount }});
    }} catch (e) {{
        return JSON.stringify({{ success: false, error: String(e) }});
    }}
}})()
"#,
        quest_id = quest_id
    )
}

/// JavaScript: Cleanup spoofed store functions, restoring originals.
///
/// Discovers leftover bridges from earlier app processes (`__n` + 10 hex) and
/// the historical `__dqh_cdp` name. The historical name is split so
/// `with_bridge` cannot rewrite the lookup.
const JS_CLEANUP_SPOOF: &str = r#"
(async () => {
    try {
        const historical = "__" + "dqh_cdp";
        const names = Object.getOwnPropertyNames(window).filter(k =>
            k === historical || /^__n[0-9a-f]{10}$/.test(k)
        );
        function isDqhBridge(obj) {
            return !!(obj && typeof obj === "object" && (
                typeof obj._origGetRunningGames === "function"
                || obj._spoofActive === true
                || obj._fakeGame
                || obj._origDispatch
                || obj._origSetObservedGamesCallback
                || (obj.initialized === true && obj.RunningGameStore)
            ));
        }
        function detectableGamesPayload(dqh) {
            const store = dqh.DetectableGameStore;
            const raw = store ? store.games : dqh._detectableGamesPayload;
            if (!Array.isArray(raw) || !raw.every(game => game &&
                typeof game.id === "string" && typeof game.name === "string" &&
                Array.isArray(game.executables) && game.executables.every(exe =>
                    exe && typeof exe.name === "string" && typeof exe.os === "string") &&
                Array.isArray(game.aliases) && game.aliases.every(alias => typeof alias === "string") &&
                Array.isArray(game.thirdPartySkus))) return [];
            return raw.map(game => ({ ...game, third_party_skus: game.thirdPartySkus }));
        }
        let needsObserverSettle = false;
        async function cleanupOne(dqh, name) {
            dqh._spoofActive = false;
            dqh._videoRunning = false;
            dqh.initialized = false;

            if (dqh._origDispatch && dqh.FluxDispatcher) {
                dqh.FluxDispatcher.dispatch = dqh._origDispatch;
                delete dqh._origDispatch;
            }

            if (dqh.RunningGameStore) {
                if (dqh._origGetRunningGames) {
                    dqh.RunningGameStore.getRunningGames = dqh._origGetRunningGames;
                }
                if (typeof dqh._origGetGameForPID === "function") {
                    dqh.RunningGameStore.getGameForPID = dqh._origGetGameForPID;
                } else {
                    try {
                        delete dqh.RunningGameStore.getGameForPID;
                    } catch(e) {
                        dqh.RunningGameStore.getGameForPID = undefined;
                    }
                }
                if (typeof dqh._origGetVisibleRunningGames === "function") {
                    dqh.RunningGameStore.getVisibleRunningGames = dqh._origGetVisibleRunningGames;
                }
                if (typeof dqh._origGetVisibleGame === "function") {
                    dqh.RunningGameStore.getVisibleGame = dqh._origGetVisibleGame;
                }
                if (typeof dqh._origGetCurrentGameForAnalytics === "function") {
                    dqh.RunningGameStore.getCurrentGameForAnalytics = dqh._origGetCurrentGameForAnalytics;
                }
                if (typeof dqh._origGetGameForName === "function") {
                    dqh.RunningGameStore.getGameForName = dqh._origGetGameForName;
                }
            }
            if (dqh._origGetStreamerActiveStreamMetadata && dqh.ApplicationStreamingStore) {
                dqh.ApplicationStreamingStore.getStreamerActiveStreamMetadata = dqh._origGetStreamerActiveStreamMetadata;
            }

            if (Array.isArray(dqh._broadPatched)) {
                for (const patch of dqh._broadPatched) {
                    try {
                        patch.val.getRunningGames = patch.origFn;
                        if (patch.origPidFn) patch.val.getGameForPID = patch.origPidFn;
                        if (patch.origVisibleFn) patch.val.getVisibleRunningGames = patch.origVisibleFn;
                    } catch(e) {}
                }
            }

            if (dqh._origSetObservedGamesCallback && dqh.NativeUtils) {
                dqh.NativeUtils.setObservedGamesCallback = dqh._origSetObservedGamesCallback;
                delete dqh._origSetObservedGamesCallback;
                try {
                    const games = detectableGamesPayload(dqh);
                    if (games.length > 0 && dqh.FluxDispatcher) {
                        const pending = dqh.FluxDispatcher.dispatch({ type: "GAMES_DATABASE_UPDATE", games });
                        if (pending && typeof pending.then === "function") await pending.catch(() => {});
                    }
                } catch(e) {}
                needsObserverSettle = true;
            }

            try {
                if (dqh.FluxDispatcher && dqh._heartbeatFn) {
                    dqh.FluxDispatcher.unsubscribe("QUESTS_SEND_HEARTBEAT_SUCCESS", dqh._heartbeatFn);
                }
            } catch(e) {}
            try {
                if (dqh.FluxDispatcher && dqh._heartbeatFailFn) {
                    dqh.FluxDispatcher.unsubscribe("QUESTS_SEND_HEARTBEAT_FAILURE", dqh._heartbeatFailFn);
                }
            } catch(e) {}

            let remaining = [];
            try {
                remaining = dqh._origGetRunningGames && dqh.RunningGameStore
                    ? dqh._origGetRunningGames.call(dqh.RunningGameStore)
                    : [];
            } catch (e) {
                remaining = [];
            }
            if (!Array.isArray(remaining)) remaining = [];
            if (dqh._fakeGame) {
                remaining = remaining.filter(game => {
                    if (!game) return true;
                    if (game === dqh._fakeGame) return false;
                    const sameId = String(game.id) === String(dqh._fakeGame.id);
                    const samePid = dqh._fakeGame.pid != null && game.pid === dqh._fakeGame.pid;
                    if (samePid) return false;
                    // Same application with no pid is the injected row. A genuine
                    // native detection of that application keeps a real pid.
                    if (sameId && (game.pid == null || game.pid === undefined)) return false;
                    return true;
                });
            }
            if (dqh._fakeGame) {
                if (!dqh.FluxDispatcher) throw new Error("Cannot remove the simulated running game");
                await dqh.FluxDispatcher.dispatch({ type: "RUNNING_GAMES_CHANGE", removed: [dqh._fakeGame], added: [], games: remaining });
                if (dqh.RunningGameStore) {
                    const games = dqh.RunningGameStore.getRunningGames();
                    if (!Array.isArray(games) || games.some(game => game && (
                        game === dqh._fakeGame ||
                        (dqh._fakeGame.pid != null && game.pid === dqh._fakeGame.pid) ||
                        (game.pid == null && String(game.id) === String(dqh._fakeGame.id))
                    ))) throw new Error("The simulated running game is still present");
                }
            }

            try {
                delete window[name];
            } catch (e) {
                try { window[name] = undefined; } catch (e2) {}
            }
        }

        let cleaned = 0;
        const failures = [];
        for (const name of names) {
            const dqh = window[name];
            if (!isDqhBridge(dqh)) continue;
            try {
                await cleanupOne(dqh, name);
                cleaned++;
            } catch (error) {
                failures.push(String(error));
            }
        }
        if (needsObserverSettle) {
            await new Promise(resolve => setTimeout(resolve, 3000));
        }
        return JSON.stringify({ success: failures.length === 0, cleaned, error: failures.join("; ") });
    } catch (e) {
        return JSON.stringify({ success: false, error: String(e) });
    }
})()
"#;

/// JavaScript: verify whether spoof state is still present in this page target.
const JS_VERIFY_CLEANUP_STATE: &str = r#"
(() => {
    try {
        const historical = "__" + "dqh_cdp";
        const names = Object.getOwnPropertyNames(window).filter(k =>
            k === historical || /^__n[0-9a-f]{10}$/.test(k)
        );
        function isDqhBridge(obj) {
            return !!(obj && typeof obj === "object" && (
                typeof obj._origGetRunningGames === "function"
                || obj._spoofActive === true
                || obj._fakeGame
                || obj._origDispatch
                || obj._origSetObservedGamesCallback
                || (obj.initialized === true && obj.RunningGameStore)
            ));
        }
        let dqhPresent = false;
        let spoofActive = false;
        let fakeGamePresent = false;
        let hasDispatchHook = false;
        let broadPatchCount = 0;
        let observerHook = false;
        let fakeApplicationId = null;
        for (const name of names) {
            const dqh = window[name];
            if (!isDqhBridge(dqh)) continue;
            dqhPresent = true;
            spoofActive = spoofActive || !!dqh._spoofActive;
            fakeGamePresent = fakeGamePresent || !!dqh._fakeGame;
            hasDispatchHook = hasDispatchHook || !!dqh._origDispatch;
            observerHook = observerHook || !!dqh._origSetObservedGamesCallback;
            broadPatchCount += Array.isArray(dqh._broadPatched) ? dqh._broadPatched.length : 0;
            if (!fakeApplicationId) fakeApplicationId = dqh._fakeApplicationId || (dqh._fakeGame && dqh._fakeGame.id) || null;
        }
        let fakeInRunningGames = false;
        let debugGamePresent = false;
        try {
            const webpackRequire = webpackChunkdiscord_app.push([[Symbol()], {}, r => r]);
            webpackChunkdiscord_app.pop();
            let store = null;
            let nativeUtils = null;
            for (const mod of Object.values(webpackRequire.c || {})) {
                try {
                    const exp = mod && mod.exports;
                    if (!exp) continue;
                    for (const key of Object.keys(exp)) {
                        try {
                            const val = exp[key];
                            if (!val) continue;
                            if (!store && typeof val.getRunningGames === "function") {
                                try {
                                    const games = val.getRunningGames();
                                    if (Array.isArray(games)) store = val;
                                } catch(e) {}
                            }
                            if (!nativeUtils && typeof val.getDiscordUtils === "function" && typeof val.setObservedGamesCallback === "function" && typeof val.setGameCandidateOverrides === "function") {
                                nativeUtils = val;
                            }
                        } catch(e) {}
                    }
                } catch(e) {}
                if (store && nativeUtils) break;
            }
            if (store) {
                try {
                    const debugGame = store.getDebugRunningGame?.();
                    debugGamePresent = !!(
                        fakeApplicationId
                        && debugGame
                        && String(debugGame.id) === String(fakeApplicationId)
                    );
                    const games = store.getRunningGames() || [];
                    if (fakeApplicationId) {
                        fakeInRunningGames = games.some(g => g && String(g.id) === String(fakeApplicationId));
                    }
                } catch(e) {}
            }
            if (nativeUtils && nativeUtils.setObservedGamesCallback && nativeUtils.setObservedGamesCallback.toString && nativeUtils.setObservedGamesCallback.toString().includes("wrappedCb")) {
                observerHook = true;
            }
        } catch(e) {}
        return JSON.stringify({
            success: true,
            dqhPresent,
            spoofActive,
            fakeGamePresent,
            hasDispatchHook,
            broadPatchCount,
            observerHook,
            fakeInRunningGames,
            debugGamePresent
        });
    } catch (e) {
        return JSON.stringify({ success: false, error: String(e) });
    }
})()
"#;

struct CdpJsonExecutionSummary {
    total_targets: usize,
    successful_results: Vec<serde_json::Value>,
    target_failures: Vec<String>,
}

fn cdp_result_succeeded(parsed: &serde_json::Value) -> bool {
    parsed
        .get("success")
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

fn summarize_target_failures(failures: &[String]) -> String {
    if failures.is_empty() {
        return "no target details".to_string();
    }

    let sample = failures
        .iter()
        .take(3)
        .cloned()
        .collect::<Vec<_>>()
        .join(" | ");
    if failures.len() > 3 {
        format!("{} | ... +{} more", sample, failures.len() - 3)
    } else {
        sample
    }
}

fn log_partial_target_failures(operation: &str, failures: &[String]) {
    use crate::logger::{log, LogCategory, LogLevel};

    if failures.is_empty() {
        return;
    }

    log(
        LogLevel::Warn,
        LogCategory::TokenExtraction,
        &format!(
            "CDP {} had {} target failure(s): {}",
            operation,
            failures.len(),
            summarize_target_failures(failures)
        ),
        None,
    );
}

async fn cdp_execute_json_on_task_target(
    port: u16,
    js_code: &str,
    await_promise: bool,
    timeout_secs: u64,
    operation: &str,
) -> Result<CdpJsonExecutionSummary> {
    let rewritten = with_bridge(js_code);
    let verified = cdp_client::verify_primary_discord_target(port).await?;
    let raw = cdp_client::execute_js_on_verified_discord_target(
        &verified,
        &rewritten,
        await_promise,
        timeout_secs,
    )
    .await?;
    let target = verified.target;
    let results = vec![cdp_client::CdpTargetExecutionResult {
        target_title: target.title,
        target_url: target.url,
        result: Some(raw),
        error: None,
    }];

    let total_targets = results.len();
    let mut successful_results = Vec::new();
    let mut target_failures = Vec::new();

    for item in results {
        let target_prefix = format!("target='{}' url='{}'", item.target_title, item.target_url);

        if let Some(err) = item.error {
            target_failures.push(format!("{} err={}", target_prefix, err));
            continue;
        }

        let raw = item.result.unwrap_or_default();
        if raw.is_empty() {
            target_failures.push(format!("{} err=empty result", target_prefix));
            continue;
        }

        let parsed: serde_json::Value = match serde_json::from_str(&raw) {
            Ok(parsed) => parsed,
            Err(err) => {
                target_failures.push(format!(
                    "{} parse_err={} raw={}",
                    target_prefix,
                    err,
                    raw.chars().take(200).collect::<String>()
                ));
                continue;
            }
        };

        if cdp_result_succeeded(&parsed) {
            successful_results.push(parsed);
            continue;
        }

        let error = parsed
            .get("error")
            .and_then(|value| value.as_str())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| raw.chars().take(200).collect::<String>());
        target_failures.push(format!("{} err={}", target_prefix, error));
    }

    if successful_results.is_empty() {
        anyhow::bail!(
            "CDP {} failed on all {} target(s): {}",
            operation,
            total_targets,
            summarize_target_failures(&target_failures)
        );
    }

    Ok(CdpJsonExecutionSummary {
        total_targets,
        successful_results,
        target_failures,
    })
}

async fn cdp_wait_for_endpoint(port: u16) -> Result<()> {
    cdp_client::wait_for_cdp_targets(port).await.map(|_| ())
}

fn map_quest_module_init_error(quest_kind: &str, error: anyhow::Error) -> anyhow::Error {
    if cdp_client::error_is_cdp_endpoint_failure(&error) {
        error
    } else {
        error.context(format!("Failed to initialize CDP modules for {quest_kind}"))
    }
}

fn module_requirements(operation: &str) -> Vec<(&'static str, &'static str)> {
    match operation {
        "video quest" | "PLAY_ACTIVITY" => {
            vec![("api", "get"), ("api", "post"), ("QuestsStore", "getQuest")]
        }
        "stream quest" => vec![
            (
                "ApplicationStreamingStore",
                "getStreamerActiveStreamMetadata",
            ),
            ("QuestsStore", "getQuest"),
            ("FluxDispatcher", "dispatch"),
            ("FluxDispatcher", "subscribe"),
            ("FluxDispatcher", "unsubscribe"),
            ("RunningGameStore", "getRunningGames"),
            ("RunningGameStore", "getGameForPID"),
        ],
        _ => {
            let mut requirements = vec![
                ("RunningGameStore", "getRunningGames"),
                ("RunningGameStore", "getGameForPID"),
                ("FluxDispatcher", "dispatch"),
                ("FluxDispatcher", "subscribe"),
                ("FluxDispatcher", "unsubscribe"),
            ];
            if operation != "manual game simulation" {
                requirements.push(("QuestsStore", "getQuest"));
            }
            requirements
        }
    }
}

fn module_script(operation: &str, discover_only: bool) -> String {
    JS_INIT_QUEST_MODULES
        .replace(
            "__DQH_REQUIRED__",
            &serde_json::to_string(&module_requirements(operation)).unwrap(),
        )
        .replace(
            "__DQH_DISCOVER_ONLY__",
            if discover_only { "true" } else { "false" },
        )
}

async fn initialize_modules(port: u16, operation: &str) -> Result<()> {
    initialize_modules_with(
        cdp_client::verify_primary_automation_target(port),
        operation,
        async |verified, script| {
            cdp_client::execute_js_on_verified_discord_target(verified, &script, true, 2).await
        },
    )
    .await
}

// Keep the budget policy separate from socket I/O so tests can use virtual time.
async fn initialize_modules_with<T>(
    verification: impl std::future::Future<Output = Result<T>>,
    operation: &str,
    mut execute: impl AsyncFnMut(&T, String) -> Result<String>,
) -> Result<()> {
    let verified = verification.await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    // Discover first; no cache or client state is installed until all required methods exist.
    for attempt in 0..3 {
        let result =
            tokio::time::timeout_at(deadline, execute(&verified, module_script(operation, true)))
                .await
                .map_err(|_| {
                    anyhow::Error::from(capability_error(
                        operation,
                        &serde_json::json!({"missing":["module_discovery_timeout"]}),
                    ))
                })??;
        let parsed: serde_json::Value = serde_json::from_str(&result)?;
        if parsed["success"] == true {
            let raw = tokio::time::timeout_at(
                deadline,
                execute(&verified, with_bridge(&module_script(operation, false))),
            )
            .await
            .map_err(|_| {
                anyhow::Error::from(capability_error(
                    operation,
                    &serde_json::json!({"missing":["module_initialization_timeout"]}),
                ))
            })??;
            let initialized: serde_json::Value = serde_json::from_str(&raw)?;
            if initialized["success"] == true {
                return Ok(());
            }
            return Err(capability_error(operation, &initialized).into());
        }
        if attempt == 2 || tokio::time::Instant::now() + Duration::from_millis(400) >= deadline {
            return Err(capability_error(operation, &parsed).into());
        }
        sleep(Duration::from_millis(400)).await;
    }
    unreachable!()
}

#[derive(Debug, serde::Serialize)]
struct CdpCapabilityError {
    code: &'static str,
    params: serde_json::Value,
    message: String,
}

impl std::fmt::Display for CdpCapabilityError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}
impl std::error::Error for CdpCapabilityError {}

fn capability_error(operation: &str, result: &serde_json::Value) -> CdpCapabilityError {
    let missing: Vec<_> = result
        .get("missing")
        .and_then(serde_json::Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(serde_json::Value::as_str)
                .collect()
        })
        .unwrap_or_else(|| vec!["module_discovery"]);
    CdpCapabilityError {
        code: "cdp_capability_missing",
        params: serde_json::json!({"operation":operation,"missingCapabilities":missing}),
        message: if missing
            .iter()
            .any(|name| name.starts_with("NativeUtils.discord_utils"))
        {
            format!("This client does not provide Discord's native game-monitoring module required for {operation}. Use official Discord for game or stream automation.")
        } else {
            format!(
                "CDP capability missing for {operation}: {}",
                missing.join(", ")
            )
        },
    }
}

pub(crate) fn quest_error_payload(error: &anyhow::Error, prefix: &str) -> serde_json::Value {
    if let Some(capability) = error.downcast_ref::<CdpCapabilityError>() {
        serde_json::to_value(capability).expect("capability error is serializable")
    } else if cdp_client::error_is_target_invalidated(error) {
        serde_json::json!(format!("{prefix}: The desktop client closed, reloaded, or disconnected. Reopen the desktop client and reconnect before retrying."))
    } else {
        serde_json::json!(format!("{prefix}: {error:#}"))
    }
}

async fn cdp_prepare_quest_modules(port: u16, quest_kind: &str) -> Result<()> {
    cdp_wait_for_endpoint(port).await?;
    cdp_client::pin_discord_target(port).await?;
    initialize_modules(port, quest_kind)
        .await
        .map_err(|error| map_quest_module_init_error(quest_kind, error))
}

async fn cdp_prepare_quest_modules_on_primary(port: u16, quest_kind: &str) -> Result<()> {
    cdp_prepare_quest_modules(port, quest_kind).await
}

#[cfg(test)]
async fn cdp_init_modules(port: u16) -> Result<()> {
    initialize_modules(port, "manual game simulation").await
}

fn parse_play_activity_cdp_status(raw: &str) -> Result<PlayActivityHeartbeatStatus> {
    let parsed: serde_json::Value =
        serde_json::from_str(raw).context("PLAY_ACTIVITY CDP result was not valid JSON")?;
    if parsed.get("success").and_then(|value| value.as_bool()) != Some(true) {
        let error = parsed
            .get("error")
            .and_then(|value| value.as_str())
            .unwrap_or("Unknown PLAY_ACTIVITY CDP error");
        anyhow::bail!(error.to_string());
    }

    let progress_seconds = parsed
        .get("progress")
        .and_then(|value| value.as_f64())
        .ok_or_else(|| anyhow::anyhow!("PLAY_ACTIVITY CDP result missing progress"))?;
    let completed = parsed
        .get("completed")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);

    Ok(PlayActivityHeartbeatStatus {
        progress_seconds,
        completed,
    })
}

async fn cdp_send_play_activity_heartbeat(
    port: u16,
    quest_id: &str,
    application_id: Option<&str>,
    terminal: bool,
) -> Result<PlayActivityHeartbeatStatus> {
    let js = js_play_activity_heartbeat(quest_id, application_id, terminal);
    let raw = cdp_client::execute_js_via_primary_discord_target(port, &with_bridge(&js), true, 20)
        .await
        .context("Failed to execute PLAY_ACTIVITY heartbeat on the primary CDP target")?;
    parse_play_activity_cdp_status(&raw)
}

async fn cdp_get_play_activity_status(
    port: u16,
    quest_id: &str,
) -> Result<PlayActivityHeartbeatStatus> {
    let js = js_play_activity_status(quest_id);
    let raw = cdp_client::execute_js_via_primary_discord_target(port, &with_bridge(&js), true, 20)
        .await
        .context("Failed to query PLAY_ACTIVITY status on the primary CDP target")?;
    parse_play_activity_cdp_status(&raw)
}

fn log_cdp_cleanup_failure(context: &str, err: &anyhow::Error) {
    use crate::logger::{log, LogCategory, LogLevel};
    log(
        LogLevel::Error,
        LogCategory::TokenExtraction,
        &format!(
            "CDP cleanup failed ({context}): {err}. Restart Discord if a spoofed game remains visible."
        ),
        None,
    );
}

async fn cdp_cleanup_before_init(port: u16) -> Result<()> {
    cdp_cleanup_with_attempts(port, CDP_CLEANUP_ATTEMPTS)
        .await
        .context("Failed to clear existing CDP spoof state before initialization")
}

pub(crate) async fn cdp_cleanup_after_stop(port: u16, context: &str, cancelled: bool) {
    let attempts = if cancelled {
        CDP_CLEANUP_CANCEL_ATTEMPTS
    } else {
        CDP_CLEANUP_ATTEMPTS
    };
    if let Err(err) = cdp_cleanup_with_attempts(port, attempts).await {
        log_cdp_cleanup_failure(context, &err);
    }
}

pub(crate) async fn verify_quest_cleanup_before_update(
    session: &cdp_client::QuestCleanupSession,
) -> Result<()> {
    if !session.needs_cleanup().await? {
        return Ok(());
    }
    let cleanup = cdp_cleanup(session.port, CDP_CLEANUP_CANCEL_ATTEMPTS, Some(session)).await;
    if cleanup.is_err() && matches!(session.needs_cleanup().await, Ok(false)) {
        return Ok(());
    }
    cleanup
}

/// Cleanup spoofed stores via CDP and verify every Discord page target is clean.
async fn cdp_cleanup_with_attempts(port: u16, max_attempts: u32) -> Result<()> {
    cdp_cleanup(port, max_attempts, None).await
}

async fn cdp_cleanup(
    port: u16,
    max_attempts: u32,
    session: Option<&cdp_client::QuestCleanupSession>,
) -> Result<()> {
    use crate::logger::{log, LogCategory, LogLevel};
    let captured = cdp_client::task_cleanup_session();
    let session = session.or(captured.as_ref());

    let max_attempts = max_attempts.max(1);
    let cleanup_js = with_bridge(JS_CLEANUP_SPOOF);
    let verify_js = with_bridge(JS_VERIFY_CLEANUP_STATE);

    for attempt in 1..=max_attempts {
        let mut cleanup_success_count = 0usize;

        match cdp_client::execute_js_via_discord_targets(port, &cleanup_js, true, 15, session).await
        {
            Ok(results) => {
                let mut error_count = 0usize;

                for item in results {
                    if let Some(err) = item.error {
                        error_count += 1;
                        log(LogLevel::Warn, LogCategory::TokenExtraction,
                            &format!(
                                "CDP cleanup target error (attempt {}): target='{}' url='{}' err={}",
                                attempt, item.target_title, item.target_url, err
                            ),
                            None,
                        );
                        continue;
                    }

                    let raw = item.result.unwrap_or_default();
                    let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap_or_default();
                    let target_success = parsed.get("success") == Some(&serde_json::json!(true));

                    if target_success {
                        cleanup_success_count += 1;
                        log(LogLevel::Info, LogCategory::TokenExtraction,
                            &format!(
                                "CDP cleanup target ok (attempt {}): target='{}' url='{}' result={}",
                                attempt, item.target_title, item.target_url, raw
                            ),
                            None,
                        );
                    } else {
                        error_count += 1;
                        log(LogLevel::Warn, LogCategory::TokenExtraction,
                            &format!(
                                "CDP cleanup target returned failure (attempt {}): target='{}' url='{}' result={}",
                                attempt, item.target_title, item.target_url, raw
                            ),
                            None,
                        );
                    }
                }

                if cleanup_success_count == 0 {
                    log(
                        LogLevel::Warn,
                        LogCategory::TokenExtraction,
                        &format!(
                            "CDP cleanup had no successful target (attempt {}, failed_targets={})",
                            attempt, error_count
                        ),
                        None,
                    );
                }
            }
            Err(e) => {
                log(
                    LogLevel::Warn,
                    LogCategory::TokenExtraction,
                    &format!("CDP cleanup request failed (attempt {}): {}", attempt, e),
                    None,
                );
            }
        }

        match cdp_client::execute_js_via_discord_targets(
            port,
            &verify_js,
            false,
            CDP_CLEANUP_VERIFY_TIMEOUT_SECS,
            session,
        )
        .await
        {
            Ok(results) => {
                let mut verify_checked = 0usize;
                let mut verify_dirty = 0usize;
                let mut verify_errors = 0usize;

                for item in results {
                    if is_discord_auxiliary_page(&item.target_title, &item.target_url) {
                        log(
                            LogLevel::Debug,
                            LogCategory::TokenExtraction,
                            &format!(
                                "CDP cleanup skipping overlay/popout verify (attempt {}): target='{}' url='{}'",
                                attempt, item.target_title, item.target_url
                            ),
                            None,
                        );
                        continue;
                    }

                    if let Some(err) = item.error {
                        verify_errors += 1;
                        log(LogLevel::Warn, LogCategory::TokenExtraction,
                            &format!(
                                "CDP cleanup verify target error (attempt {}): target='{}' url='{}' err={}",
                                attempt, item.target_title, item.target_url, err
                            ),
                            None,
                        );
                        continue;
                    }

                    let raw = item.result.unwrap_or_default();
                    let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap_or_default();
                    let Some(verify) = cleanup_verify_from_json(&parsed) else {
                        verify_dirty += 1;
                        log(LogLevel::Warn, LogCategory::TokenExtraction,
                            &format!(
                                "CDP cleanup verify parse failure (attempt {}): target='{}' url='{}' result={}",
                                attempt, item.target_title, item.target_url, raw
                            ),
                            None,
                        );
                        continue;
                    };

                    verify_checked += 1;
                    if !cleanup_verify_is_clean(&verify) {
                        verify_dirty += 1;
                        log(LogLevel::Warn, LogCategory::TokenExtraction,
                            &format!(
                                "CDP cleanup verify found residual state (attempt {}): target='{}' url='{}' dqhPresent={} spoofActive={} fakeGamePresent={} hasDispatchHook={} broadPatchCount={} observerHook={} fakeInRunningGames={} debugGamePresent={}",
                                attempt,
                                item.target_title,
                                item.target_url,
                                verify.dqh_present,
                                verify.spoof_active,
                                verify.fake_game_present,
                                verify.has_dispatch_hook,
                                verify.broad_patch_count,
                                verify.observer_hook,
                                verify.fake_in_running_games,
                                verify.debug_game_present
                            ),
                            None,
                        );
                    }
                }

                if verify_dirty == 0 && verify_checked > 0 && verify_errors == 0 {
                    log(LogLevel::Info, LogCategory::TokenExtraction,
                        &format!(
                            "CDP cleanup verified (attempt {}): checked_targets={}, cleanup_success_targets={}, verify_errors={}",
                            attempt, verify_checked, cleanup_success_count, verify_errors
                        ),
                        None,
                    );
                    return Ok(());
                }

                log(LogLevel::Warn, LogCategory::TokenExtraction,
                    &format!(
                        "CDP cleanup verification incomplete (attempt {}): checked_targets={}, dirty_targets={}, verify_errors={}, cleanup_success_targets={}",
                        attempt, verify_checked, verify_dirty, verify_errors, cleanup_success_count
                    ),
                    None,
                );
            }
            Err(e) => {
                log(
                    LogLevel::Warn,
                    LogCategory::TokenExtraction,
                    &format!(
                        "CDP cleanup verify request failed (attempt {}): {}",
                        attempt, e
                    ),
                    None,
                );
            }
        }

        if attempt < max_attempts {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    anyhow::bail!("CDP cleanup failed after all retries — spoof may still be active in Discord")
}

/// Start a persistent, user-controlled running-game spoof without binding it
/// to a quest. The caller owns the lifecycle and must invoke
/// `stop_manual_game_spoof` when the user stops the simulation.
pub async fn start_manual_game_spoof(port: u16, app_id: &str, app_name: &str) -> Result<()> {
    use crate::logger::{log, LogCategory, LogLevel};

    cdp_client::ensure_supported_automation_client(port)
        .await
        .map_err(anyhow::Error::msg)?;

    // Always begin from a verified clean state. This also recovers a spoof
    // left behind by an earlier app process that exited unexpectedly.
    cdp_cleanup_with_attempts(port, CDP_CLEANUP_ATTEMPTS)
        .await
        .context("Failed to clear an existing CDP game simulation")?;
    cdp_prepare_quest_modules(port, "manual game simulation").await?;

    let js = js_spoof_play_game(app_id, app_name);
    let summary = match cdp_execute_json_on_task_target(
        port,
        &js,
        true,
        15,
        "manual game simulation",
    )
    .await
    {
        Ok(summary) => summary,
        Err(err) => {
            // Evaluation can fail after a target has already mutated RunningGameStore.
            // Roll back immediately so the caller can refuse to record a session
            // without leaving Discord displaying an untracked simulated game.
            if let Err(cleanup_err) = cdp_cleanup_with_attempts(port, CDP_CLEANUP_ATTEMPTS).await {
                log_cdp_cleanup_failure("manual game simulation start failed", &cleanup_err);
                return Err(err.context(format!(
                    "start failed and the injected game could not be rolled back ({cleanup_err}). Restart Discord if the simulated game remains visible"
                )));
            }
            return Err(err);
        }
    };
    log_partial_target_failures("manual game simulation", &summary.target_failures);
    if let Some(first) = summary.successful_results.first() {
        let has_fp = first
            .get("hasFingerprint")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let fp_err = first.get("fingerprintError").and_then(|v| v.as_str());
        if !has_fp || fp_err.is_some() {
            log(
                LogLevel::Warn,
                LogCategory::TokenExtraction,
                &format!(
                    "CDP manual game simulation: executableFingerprint missing or errored (hasFingerprint={}, error={:?})",
                    has_fp, fp_err
                ),
                None,
            );
        }
    }

    log(
        LogLevel::Info,
        LogCategory::TokenExtraction,
        &format!(
            "CDP manual game simulation started for app_id={} on {}/{} target(s)",
            app_id,
            summary.successful_results.len(),
            summary.total_targets
        ),
        None,
    );
    Ok(())
}

/// Stop a persistent manual game spoof and verify that every main Discord page
/// target is clean before reporting success.
pub async fn stop_manual_game_spoof(port: u16) -> Result<()> {
    cdp_cleanup_with_attempts(port, CDP_CLEANUP_ATTEMPTS)
        .await
        .context("Failed to clean up the manual CDP game simulation")
}

/// Poll quest progress via CDP. Uses direct API call for fresh data.
///
/// Returns `(progress_seconds, completed)`.
async fn cdp_poll_progress(port: u16, quest_id: &str) -> Result<(f64, bool)> {
    use crate::logger::{log, LogCategory, LogLevel};

    let js = js_query_progress(quest_id);
    let summary = cdp_execute_json_on_task_target(port, &js, true, 15, "progress query").await?;
    let mut parsed = summary
        .successful_results
        .first()
        .context("CDP progress query returned no successful target results")?;
    let mut best_progress = parsed
        .get("progress")
        .and_then(|value| value.as_f64())
        .unwrap_or(0.0);
    let mut best_completed = parsed
        .get("completed")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);

    for candidate in summary.successful_results.iter().skip(1) {
        let candidate_progress = candidate
            .get("progress")
            .and_then(|value| value.as_f64())
            .unwrap_or(0.0);
        let candidate_completed = candidate
            .get("completed")
            .and_then(|value| value.as_bool())
            .unwrap_or(false);

        let is_better = (!best_completed && candidate_completed)
            || (best_completed == candidate_completed && candidate_progress > best_progress);

        if is_better {
            parsed = candidate;
            best_progress = candidate_progress;
            best_completed = candidate_completed;
        }
    }

    let source = parsed
        .get("source")
        .and_then(|s| s.as_str())
        .unwrap_or("unknown");

    // Log video JS errors if present
    if let Some(err) = parsed.get("error").and_then(|e| e.as_str()) {
        log(
            LogLevel::Warn,
            LogCategory::TokenExtraction,
            &format!("CDP progress source: {} (JS error: {})", source, err),
            None,
        );
    } else {
        log(
            LogLevel::Debug,
            LogCategory::TokenExtraction,
            &format!("CDP progress source: {}", source),
            None,
        );
    }

    // Log game-detection diagnostics (present for "store" source in play quests)
    if let Some(n) = parsed.get("diagRunningGames").and_then(|v| v.as_i64()) {
        if n == 0 {
            log(LogLevel::Warn, LogCategory::TokenExtraction,
                "CDP game diag: RunningGameStore.getRunningGames() returns 0 games — spoof patch may not be active", None);
        } else {
            log(
                LogLevel::Debug,
                LogCategory::TokenExtraction,
                &format!("CDP game diag: RunningGameStore returns {} game(s)", n),
                None,
            );
        }
    }
    if let Some(fail_info) = parsed.get("diagHeartbeatFailure").and_then(|v| v.as_str()) {
        log(
            LogLevel::Warn,
            LogCategory::TokenExtraction,
            &format!(
                "CDP game diag: QUESTS_SEND_HEARTBEAT_FAILURE event received: {}",
                fail_info
            ),
            None,
        );
    }
    let hb_count = parsed
        .get("diagHeartbeatCount")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let hb_progress = parsed
        .get("diagHeartbeatProgress")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    if hb_count > 0 || hb_progress > 0.0 {
        log(
            LogLevel::Debug,
            LogCategory::TokenExtraction,
            &format!(
                "CDP game diag: heartbeat subscription fired {} times, lastProgress={:.0}",
                hb_count, hb_progress
            ),
            None,
        );
    }
    let intercept_count = parsed
        .get("diagInterceptCount")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    if intercept_count > 0 {
        log(LogLevel::Info, LogCategory::TokenExtraction,
            &format!("CDP game diag: dispatch interceptor caught {} native scanner events (fake game re-injected)", intercept_count), None);
    }

    let progress = parsed
        .get("progress")
        .and_then(|p| p.as_f64())
        .unwrap_or(0.0);
    let completed = parsed
        .get("completed")
        .and_then(|c| c.as_bool())
        .unwrap_or(false);

    Ok((progress, completed))
}

/// Complete a PLAY_ON_DESKTOP quest via CDP.
///
/// 1. Initialize webpack modules
/// 2. Spoof RunningGameStore with the target game
/// 3. Discord's internal heartbeat takes over (sends signed heartbeats)
/// 4. Poll QuestsStore for progress until completion
/// 5. Cleanup spoofed stores
#[allow(clippy::too_many_arguments)]
pub async fn complete_play_quest_via_cdp(
    port: u16,
    quest_id: String,
    app_id: String,
    app_name: String,
    seconds_needed: u32,
    initial_progress: f64,
    client: Option<crate::discord_api::DiscordApiClient>,
    app_handle: tauri::AppHandle,
    mut cancel_rx: tokio::sync::mpsc::Receiver<()>,
) -> Result<()> {
    use crate::logger::{log, LogCategory, LogLevel};

    log(
        LogLevel::Info,
        LogCategory::TokenExtraction,
        &format!(
            "CDP play quest: quest_id={}, app_id={}, app_name={}",
            quest_id, app_id, app_name
        ),
        None,
    );

    // Defensive pre-cleanup: prevent stale spoof state from a previous run from leaking
    // into the new quest session.
    cdp_cleanup_before_init(port).await?;
    cdp_prepare_quest_modules(port, "play quest").await?;

    // 2. Spoof running game
    let js = js_spoof_play_game(&app_id, &app_name);
    let spoof_summary =
        match cdp_execute_json_on_task_target(port, &js, true, 15, "play quest spoof").await {
            Ok(summary) => summary,
            Err(err) => {
                cdp_cleanup_after_stop(port, "play quest spoof failed", false).await;
                return Err(err);
            }
        };

    log_partial_target_failures("play quest spoof", &spoof_summary.target_failures);

    let parsed = spoof_summary
        .successful_results
        .iter()
        .max_by_key(|value| {
            value
                .get("patchCount")
                .and_then(|patches| patches.as_u64())
                .unwrap_or(0)
        })
        .context("CDP play quest spoof returned no successful target result")?;

    let patch_count = parsed
        .get("patchCount")
        .and_then(|p| p.as_u64())
        .unwrap_or(1);
    let exe_name = parsed
        .get("exeName")
        .and_then(|e| e.as_str())
        .unwrap_or("?");
    let all_exes = parsed
        .get("allExeNames")
        .and_then(|a| a.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    let has_fingerprint = parsed
        .get("hasFingerprint")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let fingerprint_error = parsed.get("fingerprintError").and_then(|v| v.as_str());
    if !has_fingerprint || fingerprint_error.is_some() {
        log(
            LogLevel::Warn,
            LogCategory::TokenExtraction,
            &format!(
                "CDP: Spoofed game missing executableFingerprint (hasFingerprint={}, fingerprintError={:?})",
                has_fingerprint, fingerprint_error
            ),
            None,
        );
    }
    log(LogLevel::Info, LogCategory::TokenExtraction,
        &format!(
            "CDP: Game spoofed successfully on {}/{} target(s) (max {} RunningGameStore patches, exe={}, allExes=[{}], hasFingerprint={}, dispatch interceptor active). Polling progress...",
            spoof_summary.successful_results.len(),
            spoof_summary.total_targets,
            patch_count,
            exe_name,
            all_exes,
            has_fingerprint
        ),
        None,
    );

    // 3. Poll progress using Rust API client (reliable) with CDP fallback
    let poll_interval = Duration::from_secs(15);
    let initial_pct = if seconds_needed > 0 {
        (initial_progress / seconds_needed as f64) * 100.0
    } else {
        0.0
    };
    let _ = app_handle.emit("quest-progress", initial_pct);

    loop {
        tokio::select! {
            _ = sleep(poll_interval) => {},
            _ = cancel_rx.recv() => {
                log(LogLevel::Info, LogCategory::TokenExtraction, "CDP play quest cancelled", None);
                cdp_cleanup_after_stop(port, "play quest cancelled", true).await;
                let _ = app_handle.emit("quest-stopped", ());
                return Ok(());
            }
        }

        cdp_client::get_primary_discord_target(port).await?;

        // Primary: poll via Rust API client (same as quest list refresh)
        let poll_result = if let Some(ref api_client) = client {
            match api_client.get_quest_progress(&quest_id).await {
                Ok((progress_secs, completed)) => {
                    log(
                        LogLevel::Debug,
                        LogCategory::TokenExtraction,
                        &format!(
                            "CDP play quest poll (API): {:.0}/{}s completed={}",
                            progress_secs, seconds_needed, completed
                        ),
                        None,
                    );
                    Some((progress_secs, completed))
                }
                Err(e) => {
                    log(
                        LogLevel::Warn,
                        LogCategory::TokenExtraction,
                        &format!("API progress poll failed, falling back to CDP: {}", e),
                        None,
                    );
                    None
                }
            }
        } else {
            None
        };

        // Fallback: poll via CDP JS
        let (progress_secs, completed) = match poll_result {
            Some(r) => r,
            None => match cdp_poll_progress(port, &quest_id).await {
                Ok(r) => r,
                Err(e) => {
                    log(
                        LogLevel::Warn,
                        LogCategory::TokenExtraction,
                        &format!("CDP progress poll also failed (will retry): {}", e),
                        None,
                    );
                    continue;
                }
            },
        };

        let pct = if seconds_needed > 0 {
            (progress_secs / seconds_needed as f64 * 100.0).min(100.0)
        } else {
            0.0
        };

        let _ = app_handle.emit("quest-progress", pct);
        log(
            LogLevel::Debug,
            LogCategory::TokenExtraction,
            &format!(
                "CDP play quest progress: {:.1}% ({:.0}/{}s)",
                pct, progress_secs, seconds_needed
            ),
            None,
        );

        if completed || pct >= 100.0 {
            log(
                LogLevel::Info,
                LogCategory::TokenExtraction,
                "CDP play quest completed!",
                None,
            );
            cdp_cleanup_after_stop(port, "play quest completed", false).await;
            let _ = app_handle.emit("quest-complete", ());
            return Ok(());
        }
    }
}

/// Initialize CDP quest modules and start both stream metadata spoofing and companion running-game spoofing.
async fn cdp_start_stream_spoof(port: u16, app_id: &str) -> Result<CdpJsonExecutionSummary> {
    let result = async {
        cdp_prepare_quest_modules(port, "stream quest").await?;
        let stream = cdp_execute_json_on_task_target(
            port,
            &js_spoof_stream(app_id),
            false,
            10,
            "stream quest spoof",
        )
        .await?;
        log_partial_target_failures("stream quest spoof", &stream.target_failures);
        let game = cdp_execute_json_on_task_target(
            port,
            &js_spoof_play_game(app_id, "StreamedApp"),
            true,
            15,
            "stream companion game spoof",
        )
        .await?;
        log_partial_target_failures("stream companion game spoof", &game.target_failures);
        if let Some(first) = game.successful_results.first() {
            let has_fp = first
                .get("hasFingerprint")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let fp_err = first.get("fingerprintError").and_then(|v| v.as_str());
            if !has_fp || fp_err.is_some() {
                crate::logger::log(
                    crate::logger::LogLevel::Warn,
                    crate::logger::LogCategory::TokenExtraction,
                    &format!(
                        "CDP stream companion game spoof: executableFingerprint missing or errored (hasFingerprint={}, error={:?})",
                        has_fp, fp_err
                    ),
                    None,
                );
            }
        }
        Ok(stream)
    }
    .await;
    if result.is_err() {
        cdp_cleanup_after_stop(port, "stream quest startup failed", false).await;
    }
    result
}

/// Complete a STREAM_ON_DESKTOP quest with streaming metadata and a companion game.
#[allow(clippy::too_many_arguments)]
pub async fn complete_stream_quest_via_cdp(
    port: u16,
    quest_id: String,
    app_id: String,
    seconds_needed: u32,
    initial_progress: f64,
    client: Option<crate::discord_api::DiscordApiClient>,
    app_handle: tauri::AppHandle,
    mut cancel_rx: tokio::sync::mpsc::Receiver<()>,
) -> Result<()> {
    use crate::logger::{log, LogCategory, LogLevel};

    log(
        LogLevel::Info,
        LogCategory::TokenExtraction,
        &format!("CDP stream quest: quest_id={}, app_id={}", quest_id, app_id),
        None,
    );

    // Defensive pre-cleanup: ensure previous spoof state is removed before applying new patches.
    cdp_cleanup_before_init(port).await?;
    // Both patches are required; startup errors clean up and never reach polling.
    let stream_summary = cdp_start_stream_spoof(port, &app_id).await?;
    log(
        LogLevel::Info,
        LogCategory::TokenExtraction,
        &format!(
            "CDP: Stream spoofed successfully on {}/{} target(s). Polling progress...",
            stream_summary.successful_results.len(),
            stream_summary.total_targets
        ),
        None,
    );

    // 3. Poll progress using Rust API client (reliable) with CDP fallback
    let poll_interval = Duration::from_secs(20);
    let initial_pct = if seconds_needed > 0 {
        (initial_progress / seconds_needed as f64) * 100.0
    } else {
        0.0
    };
    let _ = app_handle.emit("quest-progress", initial_pct);

    loop {
        tokio::select! {
            _ = sleep(poll_interval) => {},
            _ = cancel_rx.recv() => {
                log(LogLevel::Info, LogCategory::TokenExtraction, "CDP stream quest cancelled", None);
                cdp_cleanup_after_stop(port, "stream quest cancelled", true).await;
                let _ = app_handle.emit("quest-stopped", ());
                return Ok(());
            }
        }

        // Primary: poll via Rust API client
        cdp_client::get_primary_discord_target(port).await?;
        let poll_result = if let Some(ref api_client) = client {
            match api_client.get_quest_progress(&quest_id).await {
                Ok((progress_secs, completed)) => {
                    log(
                        LogLevel::Debug,
                        LogCategory::TokenExtraction,
                        &format!(
                            "CDP stream quest poll (API): {:.0}/{}s completed={}",
                            progress_secs, seconds_needed, completed
                        ),
                        None,
                    );
                    Some((progress_secs, completed))
                }
                Err(e) => {
                    log(
                        LogLevel::Warn,
                        LogCategory::TokenExtraction,
                        &format!("API progress poll failed, falling back to CDP: {}", e),
                        None,
                    );
                    None
                }
            }
        } else {
            None
        };

        // Fallback: poll via CDP JS
        let (progress_secs, completed) = match poll_result {
            Some(r) => r,
            None => match cdp_poll_progress(port, &quest_id).await {
                Ok(r) => r,
                Err(e) => {
                    log(
                        LogLevel::Warn,
                        LogCategory::TokenExtraction,
                        &format!("CDP stream progress poll also failed (will retry): {}", e),
                        None,
                    );
                    continue;
                }
            },
        };

        let pct = if seconds_needed > 0 {
            (progress_secs / seconds_needed as f64 * 100.0).min(100.0)
        } else {
            0.0
        };

        let _ = app_handle.emit("quest-progress", pct);
        log(
            LogLevel::Debug,
            LogCategory::TokenExtraction,
            &format!(
                "CDP stream quest progress: {:.1}% ({:.0}/{}s)",
                pct, progress_secs, seconds_needed
            ),
            None,
        );

        if completed || pct >= 100.0 {
            log(
                LogLevel::Info,
                LogCategory::TokenExtraction,
                "CDP stream quest completed!",
                None,
            );
            cdp_cleanup_after_stop(port, "stream quest completed", false).await;
            let _ = app_handle.emit("quest-complete", ());
            return Ok(());
        }
    }
}

const JS_STOP_VIDEO_QUEST: &str = r#"
(() => {
    const dqh = window.__dqh_cdp;
    if (dqh) {
        dqh._videoRunning = false;
        dqh.initialized = false;
    }
    return JSON.stringify({ success: true, stopped: true });
})()
"#;

async fn cdp_stop_video_quest(port: u16) {
    let _ = cdp_execute_json_on_task_target(
        port,
        JS_STOP_VIDEO_QUEST,
        false,
        5,
        "video quest stop signal",
    )
    .await;
    cdp_cleanup_after_stop(port, "video quest cancelled", true).await;
}

async fn cdp_start_video_quest(
    port: u16,
    js: &str,
    cancel_rx: &mut tokio::sync::mpsc::Receiver<()>,
) -> Result<Option<CdpJsonExecutionSummary>> {
    tokio::select! {
        biased;
        _ = cancel_rx.recv() => {
            cdp_stop_video_quest(port).await;
            Ok(None)
        }
        result = cdp_execute_json_on_task_target(port, js, true, 15, "video quest start") => {
            match result {
                Ok(summary) => Ok(Some(summary)),
                Err(error) => {
                    cdp_cleanup_after_stop(port, "video quest startup failed", false).await;
                    Err(error.context("Failed to launch video quest JS"))
                }
            }
        }
    }
}

/// Complete a WATCH_VIDEO quest via CDP.
///
/// Uses Discord's internal `api.post()` to submit video progress,
/// bypassing the need for external API headers/signatures.
/// The JS runs as an async loop inside Discord's context.
pub async fn complete_video_quest_via_cdp(
    port: u16,
    quest_id: String,
    seconds_needed: u32,
    initial_progress: f64,
    app_handle: tauri::AppHandle,
    mut cancel_rx: tokio::sync::mpsc::Receiver<()>,
) -> Result<()> {
    use crate::logger::{log, LogCategory, LogLevel};

    log(
        LogLevel::Info,
        LogCategory::TokenExtraction,
        &format!(
            "CDP video quest: quest_id={}, target={}s, initial={:.0}s",
            quest_id, seconds_needed, initial_progress
        ),
        None,
    );

    // Defensive pre-cleanup for cross-quest consistency.
    cdp_cleanup_before_init(port).await?;
    cdp_prepare_quest_modules(port, "video quest").await?;

    let initial_pct = if seconds_needed > 0 {
        (initial_progress / seconds_needed as f64) * 100.0
    } else {
        0.0
    };
    let _ = app_handle.emit("quest-progress", initial_pct);

    // 2. Fire-and-forget: launch the async video JS loop inside Discord.
    //    The JS stores its Promise globally (prevents V8 GC) and writes progress
    //    to window.__dqh_cdp._video* fields. We poll those from Rust.
    //    Await only enrollment preflight; the progress loop remains fire-and-forget.
    let js = js_start_video_quest(&quest_id, seconds_needed, initial_progress);

    let Some(start_summary) = cdp_start_video_quest(port, &js, &mut cancel_rx).await? else {
        let _ = app_handle.emit("quest-stopped", ());
        return Ok(());
    };

    log_partial_target_failures("video quest start", &start_summary.target_failures);

    log(
        LogLevel::Info,
        LogCategory::TokenExtraction,
        &format!(
            "CDP video quest JS launched on {}/{} target(s) (fire-and-forget). Polling progress...",
            start_summary.successful_results.len(),
            start_summary.total_targets
        ),
        None,
    );

    // 3. Poll progress until the JS loop finishes (videoRunning=false) or quest completes
    let poll_interval = Duration::from_secs(5);
    let max_duration =
        Duration::from_secs(cdp_video_timeout_secs(seconds_needed, initial_progress));
    let start_time = std::time::Instant::now();

    loop {
        tokio::select! {
            _ = sleep(poll_interval) => {},
            _ = cancel_rx.recv() => {
                log(LogLevel::Info, LogCategory::TokenExtraction, "CDP video quest cancelled", None);
                cdp_stop_video_quest(port).await;
                let _ = app_handle.emit("quest-stopped", ());
                return Ok(());
            }
        }

        cdp_client::get_primary_discord_target(port).await?;

        // Timeout safety
        if start_time.elapsed() > max_duration {
            log(
                LogLevel::Error,
                LogCategory::TokenExtraction,
                &format!("CDP video quest timed out after {:?}", start_time.elapsed()),
                None,
            );
            let _ = app_handle.emit("quest-error", "Video quest timed out".to_string());
            return Ok(());
        }

        // Poll progress
        match cdp_poll_progress(port, &quest_id).await {
            Ok((progress_secs, completed)) => {
                let pct = if seconds_needed > 0 {
                    (progress_secs / seconds_needed as f64 * 100.0).min(100.0)
                } else {
                    0.0
                };

                let _ = app_handle.emit("quest-progress", pct);
                log(
                    LogLevel::Debug,
                    LogCategory::TokenExtraction,
                    &format!(
                        "CDP video quest progress: {:.1}% ({:.0}/{}s)",
                        pct, progress_secs, seconds_needed
                    ),
                    None,
                );

                if completed || pct >= 100.0 {
                    log(
                        LogLevel::Info,
                        LogCategory::TokenExtraction,
                        "CDP video quest completed!",
                        None,
                    );
                    let _ = app_handle.emit("quest-progress", 100.0f64);
                    let _ = app_handle.emit("quest-complete", ());
                    cdp_cleanup_after_stop(port, "video quest completed", false).await;
                    return Ok(());
                }
            }
            Err(e) => {
                log(
                    LogLevel::Warn,
                    LogCategory::TokenExtraction,
                    &format!("CDP video progress poll failed (will retry): {}", e),
                    None,
                );
            }
        }

        // Check if the JS loop has finished by reading _videoResult
        match cdp_execute_json_on_task_target(
            port,
            "(() => { const d = window.__dqh_cdp; return JSON.stringify({ success: true, running: !!d?._videoRunning, result: d?._videoResult || null }); })()",
            false,
            10,
            "video quest status"
        ).await {
            Ok(status_summary) => {
                let status = status_summary
                    .successful_results
                    .iter()
                    .find(|parsed| parsed.get("result").and_then(|value| value.as_str()).is_some())
                    .or_else(|| {
                        status_summary.successful_results.iter().find(|parsed| {
                            parsed.get("running").and_then(|value| value.as_bool()) == Some(false)
                        })
                    })
                    .or_else(|| status_summary.successful_results.first());

                if let Some(status) = status {
                    let running = status.get("running").and_then(|v| v.as_bool()).unwrap_or(true);
                    if !running {
                        if let Some(result_str) = status.get("result").and_then(|v| v.as_str()) {
                            let parsed: serde_json::Value = serde_json::from_str(result_str).unwrap_or_default();
                            if cdp_result_succeeded(&parsed) {
                                let final_secs = parsed.get("finalSeconds").and_then(|v| v.as_f64()).unwrap_or(0.0);
                                let js_completed = parsed.get("completed").and_then(|v| v.as_bool()).unwrap_or(false);
                                let api_calls = parsed.get("apiCallCount").and_then(|v| v.as_u64()).unwrap_or(0);
                                let debug_resp = parsed.get("debugFirstResponse")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("null");
                                let store_progress = parsed.get("storeProgress").and_then(|v| v.as_f64());
                                let store_completed = parsed.get("storeCompleted").and_then(|v| v.as_bool()).unwrap_or(false);
                                log(LogLevel::Info, LogCategory::TokenExtraction,
                                    &format!("CDP video quest finished: finalSeconds={}, serverCompleted={}, apiCalls={}, storeProgress={:?}, storeCompleted={}",
                                        final_secs, js_completed, api_calls, store_progress, store_completed), None);
                                log(LogLevel::Debug, LogCategory::TokenExtraction,
                                    &format!("CDP video quest first API response: {}", debug_resp), None);

                                // Only emit quest-complete if server confirmed completion
                                if js_completed || store_completed {
                                    let _ = app_handle.emit("quest-progress", 100.0f64);
                                    let _ = app_handle.emit("quest-complete", ());
                                } else {
                                    log(LogLevel::Warn, LogCategory::TokenExtraction,
                                        &format!("CDP video quest JS succeeded but server has not confirmed completion (completed={}, storeCompleted={}). Not emitting quest-complete.", js_completed, store_completed), None);
                                    let progress_pct = store_progress.unwrap_or(0.0).min(99.0);
                                    let _ = app_handle.emit("quest-progress", progress_pct);
                                    let _ = app_handle.emit("quest-error", "Video quest finished but server has not confirmed completion. Please check quest status in Discord.".to_string());
                                }
                                cdp_cleanup_after_stop(port, "video quest finished", false).await;
                                return Ok(());
                            } else {
                                let error = parsed.get("error")
                                    .and_then(|e| e.as_str())
                                    .unwrap_or("Unknown video error");
                                log(LogLevel::Error, LogCategory::TokenExtraction,
                                    &format!("CDP video quest JS error: {}", error), None);

                                if parsed.get("apiModuleWrong") == Some(&serde_json::json!(true)) {
                                    log(LogLevel::Warn, LogCategory::TokenExtraction,
                                        "API module mismatch detected — invalidating CDP module cache", None);
                                    let _ = cdp_execute_json_on_task_target(
                                        port,
                                        "(() => { delete window.__dqh_cdp; return JSON.stringify({ success: true, cleared: true }); })()",
                                        false,
                                        5,
                                        "video quest cache clear"
                                    ).await;
                                }

                                let _ = app_handle.emit("quest-error", format!("Video quest failed: {}", error));
                                return Ok(());
                            }
                        } else {
                            // JS loop stopped but no result — check error
                            log(LogLevel::Warn, LogCategory::TokenExtraction,
                                "CDP video quest JS stopped without result", None);
                            let _ = app_handle.emit("quest-error", "Video quest JS stopped unexpectedly".to_string());
                            return Ok(());
                        }
                    }
                }
            }
            Err(e) => {
                log(LogLevel::Warn, LogCategory::TokenExtraction,
                    &format!("Failed to check video JS status: {}", e), None);
            }
        }
    }
}

/// Generate JS to dispatch an event on the Activity iframe's bridge.
fn js_dispatch_message_event(event_type: &str, payload_json: &str) -> String {
    let safe_type = serde_json::to_string(event_type).unwrap_or_else(|_| "\"\"".to_string());
    let safe_payload = if payload_json.is_empty() {
        "null".to_string()
    } else {
        payload_json.to_string()
    };

    format!(
        r#"JSON.stringify((function() {{ try {{ var payload = {payload}; var evt = new MessageEvent("message", {{ data: {{ type: {type}, payload: payload }}, origin: window.location.origin }}); window.dispatchEvent(evt); return {{ success: true, dispatched: {type}, payload: payload }}; }} catch(e) {{ return {{ success: false, error: String(e) }}; }} }})())"#,
        type = safe_type,
        payload = safe_payload
    )
}

const JS_ACTIVITY_HELPERS: &str = r#"
    const DQH_SDK_WAIT_TIMEOUT_MS = 2000;
    const DQH_SDK_READY_TIMEOUT_MS = 5000;
    const DQH_COMMAND_TIMEOUT_MS = 5000;
    const DQH_QUEST_START_TIMER_TIMEOUT_MS = 10000;

    function withTimeout(promise, timeoutMs, label) {
        return new Promise((resolve, reject) => {
            const timer = setTimeout(() => {
                reject(new Error(label + " timed out after " + timeoutMs + "ms"));
            }, timeoutMs);
            Promise.resolve(promise).then(
                value => {
                    clearTimeout(timer);
                    resolve(value);
                },
                error => {
                    clearTimeout(timer);
                    reject(error);
                }
            );
        });
    }

    function sanitizeScalar(value) {
        return String(value).replace(/\b\d{17,19}\b/g, "[ID]");
    }

    function describeError(error) {
        if (error && typeof error === "object") {
            const details = {};
            for (const key of ["name", "message", "code", "type", "status", "statusCode", "reason"]) {
                if (error[key] !== undefined) {
                    details[key] = typeof error[key] === "string" ? sanitizeScalar(error[key]) : error[key];
                }
            }
            const keys = Object.keys(details);
            if (keys.length > 0) {
                return JSON.stringify(details);
            }
        }
        return sanitizeScalar(error);
    }

    function commandNames(sdk) {
        try {
            return Object.keys(sdk?.commands || {})
                .filter(key => typeof sdk.commands[key] === "function")
                .sort();
        } catch (_) {
            return [];
        }
    }

    function isKnownBenignQuestStartTimerError(value) {
        return !!value
            && typeof value === "object"
            && value.code === 4002
            && String(value.message || "").includes("Quest not found");
    }
"#;

/// Generate JS to call Discord SDK commands inside the activity iframe.
fn js_init_activity_quest(quest_id: &str) -> String {
    let safe_quest_id = serde_json::to_string(quest_id).unwrap_or_else(|_| "\"\"".to_string());
    r#"
(async () => {
    const questId = __DQH_QUEST_ID__;
    const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
__DQH_ACTIVITY_HELPERS__

    async function waitForSdk() {
        const startedAt = Date.now();
        let lastState = "window.discordSDK missing";

        for (let attempt = 0; attempt < 3 && Date.now() - startedAt < DQH_SDK_WAIT_TIMEOUT_MS; attempt++) {
            const sdk = window.discordSDK;
            if (sdk && sdk.commands) {
                const commands = commandNames(sdk);
                if (typeof sdk.commands.questStartTimer === "function") {
                    return { sdk, commands, waitedMs: Date.now() - startedAt };
                }
                lastState = "questStartTimer missing; commands=[" + commands.join(", ") + "]";
            } else if (sdk) {
                lastState = "window.discordSDK present but commands missing";
            }
            if (attempt < 2) {
                const remainingMs = DQH_SDK_WAIT_TIMEOUT_MS - (Date.now() - startedAt);
                if (remainingMs <= 0) break;
                await sleep(Math.min(900, remainingMs));
            }
        }

        throw new Error("cdp_capability_missing: operation=activity, missing=discordSDK.commands.questStartTimer; " + lastState);
    }

    try {
        let sdkState;
        try {
            sdkState = await waitForSdk();
        } catch (e) {
            return JSON.stringify({ success: false, error: describeError(e) });
        }

        const sdk = sdkState.sdk;
        const commands = sdkState.commands;
        const waitedMs = sdkState.waitedMs;

        if (typeof sdk.ready === "function") {
            try {
                await withTimeout(sdk.ready(), DQH_SDK_READY_TIMEOUT_MS, "discordSDK.ready");
            } catch (e) {
                return JSON.stringify({
                    success: false,
                    error: "discordSDK.ready failed: " + describeError(e),
                    commands,
                    waitedMs
                });
            }
        }

        let setActivityError = null;
        try {
            if (typeof sdk.commands.setActivity === "function") {
                await withTimeout(sdk.commands.setActivity({
                    activity: {
                        state: "Playing",
                        details: "Completing Quest"
                    }
                }), DQH_COMMAND_TIMEOUT_MS, "setActivity");
            }
        } catch(e) {
            setActivityError = describeError(e);
            console.warn("[DQH] setActivity failed:", e);
        }

        let questInfoBefore = null;
        let getQuestBeforeError = null;
        if (typeof sdk.commands.getQuest === "function") {
            try {
                questInfoBefore = await withTimeout(sdk.commands.getQuest(), DQH_COMMAND_TIMEOUT_MS, "getQuest before start");
            } catch (e) {
                getQuestBeforeError = describeError(e);
            }
        }
        const questInfoBeforeQuestId = String(questInfoBefore?.quest_id || "");
        const questInfoBeforeMatches = questInfoBeforeQuestId !== "" && questInfoBeforeQuestId === String(questId);
        const questInfoBeforeMismatched = questInfoBeforeQuestId !== "" && !questInfoBeforeMatches;
        const questInfoBeforeCompleted = !!questInfoBefore?.completed_at;

        let enrollmentStatusBefore = null;
        let enrollmentStatusBeforeError = null;
        if (typeof sdk.commands.getQuestEnrollmentStatus === "function") {
            try {
                enrollmentStatusBefore = await withTimeout(
                    sdk.commands.getQuestEnrollmentStatus({ quest_id: questId }),
                    DQH_COMMAND_TIMEOUT_MS,
                    "getQuestEnrollmentStatus before start"
                );
            } catch (e) {
                enrollmentStatusBeforeError = describeError(e);
            }
        }
        const enrollmentStatusBeforeMatches = String(enrollmentStatusBefore?.quest_id || "") === String(questId);
        const enrollmentStatusBeforeEnrolled =
            enrollmentStatusBeforeMatches && enrollmentStatusBefore?.is_enrolled === true;

        const hasCurrentQuestContext =
            questInfoBeforeMatches || enrollmentStatusBeforeEnrolled;

        let startTimerResult = null;
        let startTimerError = null;
        let startTimerIgnored = false;
        try {
            startTimerResult = await withTimeout(
                sdk.commands.questStartTimer({ quest_id: questId }),
                DQH_QUEST_START_TIMER_TIMEOUT_MS,
                "questStartTimer"
            );
        } catch(e) {
            startTimerError = describeError(e);
            if (isKnownBenignQuestStartTimerError(e) && hasCurrentQuestContext) {
                startTimerIgnored = true;
                console.warn("[DQH] questStartTimer returned Quest not found for the current iframe quest; continuing:", e);
            } else {
                return JSON.stringify({
                    success: false,
                    error: "questStartTimer failed: " + startTimerError,
                    commands,
                    waitedMs,
                    setActivityError,
                    getQuestBeforeError,
                    questInfoBeforeMatches,
                    questInfoBeforeMismatched,
                    questInfoBeforeCompleted,
                    enrollmentStatusBeforeMatches,
                    enrollmentStatusBeforeEnrolled,
                    enrollmentStatusBeforeError
                });
            }
        }

        if (startTimerResult && typeof startTimerResult === "object" && startTimerResult.success === false) {
            startTimerError = describeError(startTimerResult);
            if (isKnownBenignQuestStartTimerError(startTimerResult) && hasCurrentQuestContext) {
                startTimerIgnored = true;
                console.warn("[DQH] questStartTimer returned success=false for the current iframe quest; continuing:", startTimerResult);
            } else {
                return JSON.stringify({
                    success: false,
                    error: "questStartTimer returned failure: " + startTimerError,
                    commands,
                    waitedMs,
                    setActivityError,
                    getQuestBeforeError,
                    questInfoBeforeMatches,
                    questInfoBeforeMismatched,
                    questInfoBeforeCompleted,
                    enrollmentStatusBeforeMatches,
                    enrollmentStatusBeforeEnrolled,
                    enrollmentStatusBeforeError
                });
            }
        }

        let questInfo = null;
        let getQuestAfterError = null;
        let enrollmentStatus = null;
        let enrollmentStatusError = null;

        if (typeof sdk.commands.getQuest === "function") {
            try {
                questInfo = await withTimeout(sdk.commands.getQuest(), DQH_COMMAND_TIMEOUT_MS, "getQuest after start");
            } catch(e) {
                getQuestAfterError = describeError(e);
            }
        }
        const questInfoAfterQuestId = String(questInfo?.quest_id || "");
        const questInfoAfterMatches = questInfoAfterQuestId !== "" && questInfoAfterQuestId === String(questId);
        const questInfoAfterMismatched = questInfoAfterQuestId !== "" && !questInfoAfterMatches;
        const questInfoAfterCompleted = !!questInfo?.completed_at;

        if (typeof sdk.commands.getQuestEnrollmentStatus === "function") {
            try {
                enrollmentStatus = await withTimeout(
                    sdk.commands.getQuestEnrollmentStatus({ quest_id: questId }),
                    DQH_COMMAND_TIMEOUT_MS,
                    "getQuestEnrollmentStatus"
                );
            } catch(e) {
                enrollmentStatusError = describeError(e);
            }
        }
        const enrollmentStatusMatches = String(enrollmentStatus?.quest_id || "") === String(questId);
        const enrollmentStatusEnrolled =
            enrollmentStatusMatches && enrollmentStatus?.is_enrolled === true;

        return JSON.stringify({
            success: true,
            startTimerResultReturned: startTimerResult != null,
            questInfoBeforeMatches,
            questInfoBeforeMismatched,
            questInfoBeforeCompleted,
            questInfoAfterMatches,
            questInfoAfterMismatched,
            questInfoAfterCompleted,
            getQuestAfterError,
            enrollmentStatusMatches,
            enrollmentStatusEnrolled,
            enrollmentStatusError,
            enrollmentStatusBeforeMatches,
            enrollmentStatusBeforeEnrolled,
            enrollmentStatusBeforeError,
            commands,
            waitedMs,
            setActivityError,
            startTimerError,
            startTimerIgnored
        });
    } catch (e) {
        return JSON.stringify({ success: false, error: describeError(e) });
    }
})()
"#
    .replace("__DQH_QUEST_ID__", &safe_quest_id)
    .replace("__DQH_ACTIVITY_HELPERS__", JS_ACTIVITY_HELPERS)
}

/// Generate JS to check quest completion status inside the activity iframe.
fn js_check_activity_quest_status(quest_id: &str) -> String {
    let safe_quest_id = serde_json::to_string(quest_id).unwrap_or_else(|_| "\"\"".to_string());
    r#"
(async () => {
    const questId = __DQH_QUEST_ID__;
__DQH_ACTIVITY_HELPERS__

    try {
        const sdk = window.discordSDK;
        if (!sdk || !sdk.commands) {
            return JSON.stringify({ success: false, error: "Discord SDK not found" });
        }

        let quest = null;
        let questIdMatches = false;
        let getQuestError = null;
        if (typeof sdk.commands.getQuest === "function") {
            try {
                quest = await sdk.commands.getQuest();
                questIdMatches = String(quest?.quest_id || "") === String(questId);
                if (questIdMatches) {
                    return JSON.stringify({
                        success: true,
                        completedAt: quest.completed_at,
                        completed: !!quest.completed_at,
                        questIdMatches
                    });
                }
            } catch (e) {
                getQuestError = describeError(e);
            }
        }

        if (typeof sdk.commands.getQuestEnrollmentStatus === "function") {
            const enrollmentStatus = await sdk.commands.getQuestEnrollmentStatus({ quest_id: questId });
            const enrollmentQuestIdMatches = String(enrollmentStatus?.quest_id || "") === String(questId);
            if (!enrollmentQuestIdMatches) {
                return JSON.stringify({
                    success: false,
                    error: "Activity quest enrollment verification mismatch",
                    completed: false,
                    completedAt: null,
                    questInfoMismatched: quest !== null && !questIdMatches,
                    questIdMatches,
                    enrollmentQuestIdMatches,
                    getQuestError
                });
            }

            return JSON.stringify({
                success: true,
                completed: false,
                completedAt: null,
                cannotVerifyCompletion: true,
                questInfoMismatched: quest !== null && !questIdMatches,
                questIdMatches,
                enrollmentQuestIdMatches,
                enrolled: enrollmentStatus?.is_enrolled === true,
                getQuestError
            });
        }

        if (quest) {
            return JSON.stringify({
                success: true,
                completed: false,
                completedAt: null,
                cannotVerifyCompletion: true,
                questIdMatches,
                questInfoMismatched: !questIdMatches,
                getQuestError
            });
        }

        return JSON.stringify({
            success: false,
            error: "No SDK command available to verify activity quest completion",
            commands: Object.keys(sdk.commands || {})
        });
    } catch (e) {
        return JSON.stringify({ success: false, error: describeError(e) });
    }
})()
"#
    .replace("__DQH_QUEST_ID__", &safe_quest_id)
    .replace("__DQH_ACTIVITY_HELPERS__", JS_ACTIVITY_HELPERS)
}

/// Generate JS to navigate Discord's SPA to a specific path.
fn js_navigate_spa(target_path: &str) -> String {
    let safe_path = serde_json::to_string(target_path).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        r#"
(async () => {{
    try {{
        const targetPath = {safe_path};
        const currentFull = () => window.location.pathname + window.location.search + window.location.hash;
        const currentBase = () => window.location.pathname + window.location.search;
        const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));

        if (currentFull() === targetPath) {{
            return JSON.stringify({{ success: true, method: "already-there" }});
        }}

        // If already on the same page (same pathname+search) but different hash,
        // force a re-navigation by going away first then coming back.
        const targetBase = targetPath.split('#')[0];
        const needsReroute = currentBase() === targetBase && targetPath.includes('#');

        let wpRequire = null;
        try {{
            if (typeof webpackChunkdiscord_app !== "undefined") {{
                wpRequire = webpackChunkdiscord_app.push([[Symbol()], {{}}, r => r]);
                webpackChunkdiscord_app.pop();
            }}
        }} catch (_) {{}}

        function findRouter() {{
            if (!wpRequire || !wpRequire.c) return null;
            const seen = new Set();
            const inspect = value => {{
                if (!value || (typeof value !== "object" && typeof value !== "function") || seen.has(value)) return null;
                seen.add(value);
                if (typeof value.transitionTo === "function" && (
                    typeof value.replaceWith === "function"
                    || typeof value.navigate === "function"
                    || typeof value.back === "function"
                )) return value;
                if (value.router && typeof value.router.transitionTo === "function") return value.router;
                return null;
            }};
            for (const m of Object.values(wpRequire.c)) {{
                try {{
                    const exp = m?.exports;
                    if (!exp) continue;
                    const direct = inspect(exp);
                    if (direct) return direct;
                    for (const key of Object.keys(exp)) {{
                        try {{
                            const result = inspect(exp[key]);
                            if (result) return result;
                        }} catch(e) {{}}
                    }}
                }} catch(e) {{}}
            }}
            return null;
        }}

        async function navigateWithRouter(router, path) {{
            const methods = ["transitionTo", "replaceWith", "navigate"];
            for (const method of methods) {{
                if (typeof router[method] === "function") {{
                    try {{
                        await Promise.resolve(router[method](path));
                        await sleep(500);
                        if (currentFull() === path) return true;
                    }} catch (e) {{}}
                }}
            }}
            return false;
        }}

        const router = findRouter();

        if (needsReroute && router) {{
            // Navigate away to force a clean re-render, then navigate to target
            await navigateWithRouter(router, "/channels/@me");
            await sleep(300);
            const ok = await navigateWithRouter(router, targetPath);
            if (ok) return JSON.stringify({{ success: true, method: "router.reroute" }});
        }}

        if (router) {{
            if (await navigateWithRouter(router, targetPath)) {{
                return JSON.stringify({{ success: true, method: "router.direct" }});
            }}
        }}

        try {{
            history.pushState(history.state, "", targetPath);
            window.dispatchEvent(new PopStateEvent("popstate", {{ state: history.state }}));
            window.dispatchEvent(new Event("locationchange"));
            document.dispatchEvent(new Event("locationchange"));
            await sleep(500);
            return JSON.stringify({{ success: true, method: "history.pushState" }});
        }} catch (e) {{
            return JSON.stringify({{ success: false, error: "All navigation methods failed", details: String(e) }});
        }}
    }} catch (e) {{
        return JSON.stringify({{ success: false, error: String(e) }});
    }}
}})()
"#
    )
}

/// Navigate Discord's SPA to a specific path and bring Discord to the front.
pub async fn navigate_discord_spa(port: u16, target_path: &str) -> Result<()> {
    use crate::logger::{log, LogCategory, LogLevel};

    let js = js_navigate_spa(target_path);
    let summary = cdp_execute_json_on_task_target(port, &js, true, 15, "SPA navigation").await?;

    log_partial_target_failures("SPA navigation", &summary.target_failures);

    let parsed = summary
        .successful_results
        .first()
        .context("SPA navigation returned no successful target results")?;

    let success = parsed
        .get("success")
        .and_then(|s| s.as_bool())
        .unwrap_or(false);
    let method = parsed
        .get("method")
        .and_then(|m| m.as_str())
        .unwrap_or("unknown");

    if success {
        log(
            LogLevel::Info,
            LogCategory::TokenExtraction,
            &format!("Discord SPA navigation successful (method={})", method),
            None,
        );
        cdp_client::bring_primary_discord_target_to_front(port)
            .await
            .context("Failed to bring Discord window to front after SPA navigation")?;
        Ok(())
    } else {
        let error = parsed
            .get("error")
            .and_then(|e| e.as_str())
            .unwrap_or("Unknown error");
        anyhow::bail!(
            "Discord SPA navigation failed: {} (method={})",
            error,
            method
        )
    }
}

async fn confirm_play_activity_via_cdp(
    port: u16,
    quest_id: &str,
    seconds_needed: u32,
    status: PlayActivityHeartbeatStatus,
    app_handle: &tauri::AppHandle,
    cancel_rx: &mut tokio::sync::mpsc::Receiver<()>,
) -> Result<()> {
    let terminal_status = cdp_send_play_activity_heartbeat(port, quest_id, None, true)
        .await
        .ok();
    let mut confirmed = status.completed
        || terminal_status
            .map(|terminal| terminal.completed)
            .unwrap_or(false);

    for attempt in 1..=6 {
        if confirmed {
            break;
        }

        if let Ok(server_status) = cdp_get_play_activity_status(port, quest_id).await {
            let _ = app_handle.emit(
                "quest-progress",
                server_status.progress_percentage(seconds_needed),
            );
            confirmed = server_status.completed;
        }

        if !confirmed && attempt < 6 {
            tokio::select! {
                _ = sleep(Duration::from_secs(2)) => {},
                _ = cancel_rx.recv() => {
                    cdp_cleanup_after_stop(port, "PLAY_ACTIVITY confirm cancelled", true).await;
                    let _ = app_handle.emit("quest-stopped", ());
                    return Ok(());
                }
            }
        }
    }

    cdp_cleanup_after_stop(port, "PLAY_ACTIVITY confirm finished", false).await;
    if confirmed {
        let _ = app_handle.emit("quest-progress", 100.0f64);
        let _ = app_handle.emit("quest-complete", ());
        return Ok(());
    }

    anyhow::bail!("PLAY_ACTIVITY reached its target, but Discord did not confirm completion")
}

/// Complete a PLAY_ACTIVITY cloud-game quest through Discord's internal HTTP
/// module on exactly one primary CDP target.
#[allow(clippy::too_many_arguments)]
pub async fn complete_play_activity_via_cdp(
    port: u16,
    quest_id: String,
    application_id: String,
    seconds_needed: u32,
    initial_progress: f64,
    heartbeat_interval_secs: u64,
    progress_polling_interval_secs: u64,
    app_handle: tauri::AppHandle,
    mut cancel_rx: tokio::sync::mpsc::Receiver<()>,
) -> Result<()> {
    use crate::logger::{log, LogCategory, LogLevel};

    const RETRY_DELAY_SECS: u64 = 5;
    const MAX_CONSECUTIVE_ERRORS: u32 = 3;
    const TIMEOUT_GRACE_SECS: u64 = 300;

    if seconds_needed == 0 {
        anyhow::bail!("PLAY_ACTIVITY target must be greater than zero");
    }
    if heartbeat_interval_secs == 0 || progress_polling_interval_secs == 0 {
        anyhow::bail!("PLAY_ACTIVITY intervals must be greater than zero");
    }

    cdp_cleanup_before_init(port).await?;
    if let Err(error) = cdp_prepare_quest_modules_on_primary(port, "PLAY_ACTIVITY").await {
        cdp_cleanup_after_stop(port, "PLAY_ACTIVITY init failed", false).await;
        return Err(error);
    }

    let remaining_seconds = (seconds_needed as f64 - initial_progress.max(0.0))
        .max(0.0)
        .ceil() as u64;
    let max_duration = Duration::from_secs(remaining_seconds.saturating_add(TIMEOUT_GRACE_SECS));
    let timeout_at = Instant::now() + max_duration;
    let heartbeat_interval_secs = align_play_activity_heartbeat_secs(heartbeat_interval_secs);
    let heartbeat_interval = Duration::from_secs(heartbeat_interval_secs);
    let progress_polling_interval = Duration::from_secs(progress_polling_interval_secs);
    let mut next_progress_poll = Instant::now() + progress_polling_interval;
    let mut session_started = false;
    let mut consecutive_errors = 0u32;

    let _ = app_handle.emit(
        "quest-progress",
        PlayActivityHeartbeatStatus {
            progress_seconds: initial_progress,
            completed: false,
        }
        .progress_percentage(seconds_needed),
    );

    loop {
        if cancel_rx.try_recv().is_ok() {
            if session_started {
                let _ = cdp_send_play_activity_heartbeat(port, &quest_id, None, true).await;
            }
            cdp_cleanup_after_stop(port, "PLAY_ACTIVITY cancelled", true).await;
            let _ = app_handle.emit("quest-stopped", ());
            return Ok(());
        }

        if Instant::now() >= timeout_at {
            if session_started {
                let _ = cdp_send_play_activity_heartbeat(port, &quest_id, None, true).await;
            }
            cdp_cleanup_after_stop(port, "PLAY_ACTIVITY timed out", false).await;
            anyhow::bail!("PLAY_ACTIVITY timed out before Discord confirmed completion");
        }

        let status = match cdp_send_play_activity_heartbeat(
            port,
            &quest_id,
            Some(&application_id),
            false,
        )
        .await
        {
            Ok(status) => {
                session_started = true;
                consecutive_errors = 0;
                status
            }
            Err(error) => {
                if cdp_client::error_is_target_invalidated(&error) {
                    return Err(error);
                }
                consecutive_errors += 1;
                log(
                    LogLevel::Warn,
                    LogCategory::Quest,
                    &format!(
                        "CDP PLAY_ACTIVITY heartbeat failed ({}/{}): {}",
                        consecutive_errors, MAX_CONSECUTIVE_ERRORS, error
                    ),
                    None,
                );

                if consecutive_errors >= MAX_CONSECUTIVE_ERRORS {
                    if session_started {
                        let _ = cdp_send_play_activity_heartbeat(port, &quest_id, None, true).await;
                    }
                    cdp_cleanup_after_stop(port, "PLAY_ACTIVITY heartbeat failed", false).await;
                    return Err(error.context("CDP PLAY_ACTIVITY heartbeat failed three times"));
                }

                let _ = initialize_modules(port, "PLAY_ACTIVITY").await;
                tokio::select! {
                    _ = sleep(Duration::from_secs(RETRY_DELAY_SECS)) => {},
                    _ = cancel_rx.recv() => {
                        if session_started {
                            let _ = cdp_send_play_activity_heartbeat(port, &quest_id, None, true).await;
                        }
                        cdp_cleanup_after_stop(port, "PLAY_ACTIVITY cancelled during retry", true).await;
                        let _ = app_handle.emit("quest-stopped", ());
                        return Ok(());
                    }
                }
                continue;
            }
        };

        if status.reached_target(seconds_needed) {
            return confirm_play_activity_via_cdp(
                port,
                &quest_id,
                seconds_needed,
                status,
                &app_handle,
                &mut cancel_rx,
            )
            .await;
        }

        let next_heartbeat = Instant::now() + heartbeat_interval;
        loop {
            cdp_client::get_primary_discord_target(port).await?;
            let wake_at = next_heartbeat.min(next_progress_poll).min(timeout_at);
            tokio::select! {
                _ = sleep_until(wake_at) => {},
                _ = cancel_rx.recv() => {
                    let _ = cdp_send_play_activity_heartbeat(port, &quest_id, None, true).await;
                    cdp_cleanup_after_stop(port, "PLAY_ACTIVITY cancelled while waiting", true).await;
                    let _ = app_handle.emit("quest-stopped", ());
                    return Ok(());
                }
            }

            let now = Instant::now();
            if now >= timeout_at {
                let _ = cdp_send_play_activity_heartbeat(port, &quest_id, None, true).await;
                cdp_cleanup_after_stop(port, "PLAY_ACTIVITY timed out while waiting", false).await;
                anyhow::bail!("PLAY_ACTIVITY timed out before Discord confirmed completion");
            }

            if now >= next_progress_poll {
                if let Ok(polled_status) = cdp_get_play_activity_status(port, &quest_id).await {
                    consecutive_errors = 0;
                    let _ = app_handle.emit(
                        "quest-progress",
                        polled_status.progress_percentage(seconds_needed),
                    );
                    if polled_status.reached_target(seconds_needed) {
                        return confirm_play_activity_via_cdp(
                            port,
                            &quest_id,
                            seconds_needed,
                            polled_status,
                            &app_handle,
                            &mut cancel_rx,
                        )
                        .await;
                    }
                }
                next_progress_poll = Instant::now() + progress_polling_interval;
            }

            if Instant::now() >= next_heartbeat {
                break;
            }
        }
    }
}

/// Complete an ACHIEVEMENT_IN_ACTIVITY quest via CDP.
#[allow(clippy::too_many_arguments)]
pub async fn complete_activity_quest_via_cdp(
    port: u16,
    quest_id: String,
    application_id: String,
    initial_progress: f64,
    checkpoint_times: Vec<u32>,
    client: Option<crate::discord_api::DiscordApiClient>,
    app_handle: tauri::AppHandle,
    mut cancel_rx: tokio::sync::mpsc::Receiver<()>,
) -> Result<()> {
    use crate::logger::{log, sanitize_user_id, LogCategory, LogLevel};

    let remaining_checkpoints = checkpoint_times.len();
    let completed_checkpoints = initial_progress.max(0.0).floor() as usize;
    let total_checkpoints = completed_checkpoints + remaining_checkpoints;
    let total_seconds: u32 = checkpoint_times.iter().sum();
    let quest_id_hint = sanitize_user_id(&quest_id);
    let application_id_hint = if application_id.trim().is_empty() {
        "none".to_string()
    } else {
        sanitize_user_id(application_id.trim())
    };

    if remaining_checkpoints == 0 || total_checkpoints == 0 || total_seconds == 0 {
        anyhow::bail!("Activity quest requires at least one checkpoint interval");
    }

    log(
        LogLevel::Info,
        LogCategory::TokenExtraction,
        &format!(
            "CDP activity quest: quest_id_hint={}, application_id_hint={}, completed_checkpoints={}, remaining_checkpoints={}, total_checkpoints={}, remaining_total={}s, times={:?}",
            quest_id_hint,
            application_id_hint,
            completed_checkpoints,
            remaining_checkpoints,
            total_checkpoints,
            total_seconds,
            checkpoint_times
        ),
        None,
    );

    let application_id_filter = if application_id.trim().is_empty() {
        None
    } else {
        Some(application_id.trim())
    };

    cdp_client::pin_discord_target(port).await?;
    let iframe_target =
        cdp_client::find_activity_iframe_target_for_application(port, application_id_filter)
            .await
            .context("Failed to find activity iframe target")?;

    let ws_url = iframe_target
        .web_socket_debugger_url
        .context("Activity iframe target has no WebSocket URL")?;
    if !discord_cdp_launch_core::is_loopback_cdp_websocket(port, &ws_url) {
        anyhow::bail!("Activity target has a non-loopback debugger URL");
    }

    log(
        LogLevel::Info,
        LogCategory::TokenExtraction,
        &format!(
            "CDP activity quest: found iframe target '{}' url='{}'",
            iframe_target.title, iframe_target.url
        ),
        None,
    );

    let init_js = js_init_activity_quest(&quest_id);
    let init_result = cdp_client::execute_js_on_target(&ws_url, &init_js, true, 15)
        .await
        .context("Failed to initialize activity quest via CDP")?;

    log(
        LogLevel::Info,
        LogCategory::TokenExtraction,
        &format!("CDP activity quest init result: {}", init_result),
        None,
    );

    let init_parsed: serde_json::Value = serde_json::from_str(&init_result).unwrap_or_default();
    if init_parsed.get("success") != Some(&serde_json::json!(true)) {
        let error = init_parsed
            .get("error")
            .and_then(|e| e.as_str())
            .unwrap_or("Unknown init error");
        anyhow::bail!("Activity quest init failed: {}", error);
    }

    if init_parsed
        .get("startTimerIgnored")
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
    {
        let start_timer_error = init_parsed
            .get("startTimerError")
            .and_then(|value| value.as_str())
            .unwrap_or("unknown");
        log(
            LogLevel::Warn,
            LogCategory::TokenExtraction,
            &format!(
                "CDP activity quest: questStartTimer was rejected but getQuest confirmed the current iframe quest; continuing with checkpoints (error={})",
                start_timer_error
            ),
            None,
        );
    }

    let initial_pct =
        ((completed_checkpoints as f64) / (total_checkpoints as f64) * 100.0).clamp(0.0, 99.0);
    let _ = app_handle.emit("quest-progress", initial_pct);

    for (i, checkpoint_secs) in checkpoint_times.iter().enumerate() {
        let checkpoint_num = completed_checkpoints + i + 1;
        let is_last = checkpoint_num >= total_checkpoints;

        log(
            LogLevel::Info,
            LogCategory::TokenExtraction,
            &format!(
                "CDP activity quest: waiting for checkpoint {}/{} ({}s)",
                checkpoint_num, total_checkpoints, checkpoint_secs
            ),
            None,
        );

        tokio::select! {
            _ = sleep(Duration::from_secs(*checkpoint_secs as u64)) => {},
            _ = cancel_rx.recv() => {
                log(LogLevel::Info, LogCategory::TokenExtraction, "CDP activity quest cancelled", None);
                let _ = app_handle.emit("quest-stopped", ());
                return Ok(());
            }
        }

        let progress_pct =
            ((checkpoint_num as f64) / (total_checkpoints as f64) * 100.0).clamp(initial_pct, 99.0);
        let _ = app_handle.emit("quest-progress", progress_pct);

        if is_last {
            log(
                LogLevel::Info,
                LogCategory::TokenExtraction,
                "CDP activity quest: dispatching quest-completed event",
                None,
            );

            let completed_payload = serde_json::json!({
                "quest_id": quest_id.as_str(),
                "completed": true
            })
            .to_string();
            let completed_js = js_dispatch_message_event("quest-completed", &completed_payload);
            let dispatched =
                cdp_client::execute_js_on_target(&ws_url, &completed_js, false, 10).await;
            if let Err(ref error) = dispatched {
                if cdp_client::error_is_target_invalidated(error) {
                    anyhow::bail!("cdp_target_invalidated");
                }
            }
            match dispatched {
                Ok(result) => log(
                    LogLevel::Info,
                    LogCategory::TokenExtraction,
                    &format!(
                        "CDP activity quest: quest-completed dispatch result: {}",
                        result
                    ),
                    None,
                ),
                Err(e) => log(
                    LogLevel::Warn,
                    LogCategory::TokenExtraction,
                    &format!("CDP activity quest: quest-completed dispatch failed: {}", e),
                    None,
                ),
            }
        } else {
            log(LogLevel::Info, LogCategory::TokenExtraction,
                &format!("CDP activity quest: checkpoint {}/{} reached, dispatching progress step {} (ui={:.1}%)",
                    checkpoint_num, total_checkpoints, checkpoint_num, progress_pct), None);

            let progress_payload = checkpoint_num.to_string();
            let progress_js = js_dispatch_message_event("quest-progress", &progress_payload);
            let dispatched =
                cdp_client::execute_js_on_target(&ws_url, &progress_js, false, 10).await;
            if let Err(ref error) = dispatched {
                if cdp_client::error_is_target_invalidated(error) {
                    anyhow::bail!("cdp_target_invalidated");
                }
            }
            match dispatched {
                Ok(result) => log(
                    LogLevel::Info,
                    LogCategory::TokenExtraction,
                    &format!(
                        "CDP activity quest: quest-progress dispatch result: {}",
                        result
                    ),
                    None,
                ),
                Err(e) => log(
                    LogLevel::Warn,
                    LogCategory::TokenExtraction,
                    &format!("CDP activity quest: quest-progress dispatch failed: {}", e),
                    None,
                ),
            }
        }
    }

    log(
        LogLevel::Info,
        LogCategory::TokenExtraction,
        "CDP activity quest: verifying completion...",
        None,
    );

    let verify_js = js_check_activity_quest_status(&quest_id);
    let mut verified_completed = false;
    match cdp_client::execute_js_on_target(&ws_url, &verify_js, true, 15).await {
        Ok(result) => {
            let parsed: serde_json::Value = serde_json::from_str(&result).unwrap_or_default();
            let completed = parsed
                .get("completed")
                .and_then(|c| c.as_bool())
                .unwrap_or(false);
            let completed_at = parsed
                .get("completedAt")
                .and_then(|c| c.as_str())
                .unwrap_or("null");

            log(
                LogLevel::Info,
                LogCategory::TokenExtraction,
                &format!(
                    "CDP activity quest verification: completed={}, completedAt={}",
                    completed, completed_at
                ),
                None,
            );

            if completed {
                verified_completed = true;
            } else {
                log(
                    LogLevel::Warn,
                    LogCategory::TokenExtraction,
                    "CDP activity quest iframe verification did not confirm completion; checking server status",
                    None,
                );
            }
        }
        Err(e) => {
            log(
                LogLevel::Warn,
                LogCategory::TokenExtraction,
                &format!("CDP activity quest verification failed: {}", e),
                None,
            );
        }
    }

    if !verified_completed {
        if let Some(api_client) = client.as_ref() {
            log(
                LogLevel::Info,
                LogCategory::TokenExtraction,
                "CDP activity quest: verifying completion via Discord API...",
                None,
            );

            for attempt in 1..=6 {
                match api_client.get_quest_progress(&quest_id).await {
                    Ok((progress, completed)) => {
                        log(
                            LogLevel::Info,
                            LogCategory::TokenExtraction,
                            &format!(
                                "CDP activity quest API verification attempt {}/6: progress={}, completed={}",
                                attempt, progress, completed
                            ),
                            None,
                        );

                        if completed {
                            verified_completed = true;
                            break;
                        }
                    }
                    Err(e) => {
                        log(
                            LogLevel::Warn,
                            LogCategory::TokenExtraction,
                            &format!(
                                "CDP activity quest API verification attempt {}/6 failed: {}",
                                attempt, e
                            ),
                            None,
                        );
                    }
                }

                if attempt < 6 {
                    tokio::select! {
                        _ = sleep(Duration::from_secs(2)) => {},
                        _ = cancel_rx.recv() => {
                            log(LogLevel::Info, LogCategory::TokenExtraction, "CDP activity quest cancelled during final verification", None);
                            let _ = app_handle.emit("quest-stopped", ());
                            return Ok(());
                        }
                    }
                }
            }
        } else {
            log(
                LogLevel::Warn,
                LogCategory::TokenExtraction,
                "CDP activity quest: no Discord API client available for server-side completion verification",
                None,
            );
        }
    }

    if verified_completed {
        let _ = app_handle.emit("quest-progress", 100.0f64);
        let _ = app_handle.emit("quest-complete", ());
    } else {
        let _ = app_handle.emit(
            "quest-error",
            "Activity quest finished locally, but Discord has not confirmed completion yet. Refresh quests or check Discord.".to_string(),
        );
    }

    log(
        LogLevel::Info,
        LogCategory::TokenExtraction,
        "CDP activity quest finished",
        None,
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn closed_client_errors_explain_recovery_in_quest_events() {
        let error = anyhow::anyhow!("cdp_target_invalidated: target closed during evaluation")
            .context("game spoof failed");
        let payload = quest_error_payload(&error, "CDP quest failed");
        let message = payload.as_str().unwrap();
        assert!(message.contains("closed, reloaded, or disconnected"));
        assert!(message.contains("reconnect before retrying"));
    }

    #[test]
    fn capability_errors_keep_their_details_through_context_and_events() {
        let error = anyhow::Error::from(capability_error(
            "stream quest",
            &serde_json::json!({
                "missing":["ApplicationStreamingStore.getStreamerActiveStreamMetadata"]
            }),
        ))
        .context("module initialization failed");
        let payload = quest_error_payload(&error, "CDP quest failed");
        assert_eq!(payload["code"], "cdp_capability_missing");
        assert_eq!(payload["params"]["operation"], "stream quest");
        assert_eq!(
            payload["params"]["missingCapabilities"][0],
            "ApplicationStreamingStore.getStreamerActiveStreamMetadata"
        );
        assert!(payload["message"]
            .as_str()
            .unwrap()
            .contains("getStreamerActiveStreamMetadata"));
        assert!(
            quest_error_payload(&anyhow::anyhow!("capture failed"), "CDP quest failed").is_string()
        );
    }

    use super::*;

    struct FakeQuestCdp {
        port: u16,
        stopped: std::sync::Arc<std::sync::atomic::AtomicBool>,
        server: Option<std::thread::JoinHandle<()>>,
    }

    impl FakeQuestCdp {
        fn start(evaluate: impl FnMut(&str) -> serde_json::Value + Send + 'static) -> Self {
            Self::with_browser_ids(evaluate, vec!["fixture"])
        }

        fn with_browser_ids(
            mut evaluate: impl FnMut(&str) -> serde_json::Value + Send + 'static,
            mut browser_ids: Vec<&'static str>,
        ) -> Self {
            use std::io::Write;
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            listener.set_nonblocking(true).unwrap();
            let port = listener.local_addr().unwrap().port();
            let stopped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let stop = stopped.clone();
            let server = std::thread::spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let Ok((mut stream, _)) = listener.accept() else {
                        std::thread::sleep(Duration::from_millis(2));
                        continue;
                    };
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(3)))
                        .unwrap();
                    let mut request = [0u8; 1024];
                    let size = stream.peek(&mut request).unwrap();
                    if String::from_utf8_lossy(&request[..size]).starts_with("GET /json") {
                        let version_request = String::from_utf8_lossy(&request[..size])
                            .starts_with("GET /json/version");
                        cdp_client::read_fixture_http_request(&mut stream);
                        let body = if version_request {
                            let id = if browser_ids.len() > 1 {
                                browser_ids.remove(0)
                            } else {
                                browser_ids[0]
                            };
                            serde_json::json!({"User-Agent":"discord/0.0.100",
                                "webSocketDebuggerUrl":format!("ws://127.0.0.1:{port}/devtools/browser/{id}")}).to_string()
                        } else {
                            serde_json::json!([{"id":"quest", "type":"page", "title":"Discord",
                            "url":"https://discord.com/channels/@me",
                            "webSocketDebuggerUrl":format!("ws://127.0.0.1:{port}/devtools/page/quest")}]).to_string()
                        };
                        stream
                            .write_all(
                                format!(
                                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{}",
                                    body.len(),
                                    body
                                )
                                .as_bytes(),
                            )
                            .unwrap();
                        std::thread::spawn(move || {
                            std::thread::sleep(Duration::from_millis(400));
                            drop(stream);
                        });
                    } else {
                        let mut socket = tokio_tungstenite::tungstenite::accept(stream).unwrap();
                        let request: serde_json::Value =
                            serde_json::from_str(&socket.read().unwrap().into_text().unwrap())
                                .unwrap();
                        let reply = evaluate(request["params"]["expression"].as_str().unwrap());
                        socket
                            .send(tokio_tungstenite::tungstenite::Message::Text(
                                reply.to_string().into(),
                            ))
                            .unwrap();
                        let _ = socket.read();
                    }
                }
            });
            Self {
                port,
                stopped,
                server: Some(server),
            }
        }
    }

    impl Drop for FakeQuestCdp {
        fn drop(&mut self) {
            self.stopped
                .store(true, std::sync::atomic::Ordering::Relaxed);
            let result = self.server.take().unwrap().join();
            if !std::thread::panicking() {
                result.unwrap();
            }
        }
    }

    fn fake_runtime_reply() -> serde_json::Value {
        serde_json::json!({"id":1,"result":{"result":{"value":{
            "appRootPresent":true,"moduleLoaderPresent":true,"loading":false,
            "nativeBridgePresent":false,"focused":false,"documentGeneration":"100"}}}})
    }

    #[tokio::test]
    async fn browser_replacement_during_preflight_never_receives_module_code() {
        let server = FakeQuestCdp::with_browser_ids(
            |expression| {
                assert!(
                    expression.contains("moduleLoaderPresent:"),
                    "module code reached a replacement browser"
                );
                fake_runtime_reply()
            },
            vec!["original", "replacement"],
        );
        let error = initialize_modules(server.port, "video quest")
            .await
            .unwrap_err();
        assert!(cdp_client::error_is_target_invalidated(&error));
        assert!(error.to_string().contains("browser endpoint changed"));
    }

    fn fake_script_reply(value: serde_json::Value) -> serde_json::Value {
        serde_json::json!({"id":1,"result":{"result":{"value":value.to_string()}}})
    }

    #[tokio::test]
    async fn video_startup_cancellation_stops_and_cleans_up_before_returning() {
        for success in [true, false] {
            let (cancel_tx, mut cancel_rx) = tokio::sync::mpsc::channel(1);
            let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let requests = seen.clone();
            let server = FakeQuestCdp::start(move |expression| {
                if expression.contains("moduleLoaderPresent:") {
                    return fake_runtime_reply();
                }
                let step = if expression.contains("const secondsNeeded =") {
                    cancel_tx.try_send(()).unwrap();
                    requests.lock().unwrap().push("start");
                    return fake_script_reply(serde_json::json!({"success":success,
                        "error":"enrollment lookup failed"}));
                } else if expression.contains("stopped: true") {
                    "stop"
                } else if expression.contains("async function cleanupOne") {
                    "cleanup"
                } else if expression.contains("let dqhPresent = false") {
                    "verify-cleanup"
                } else {
                    panic!("unexpected video expression: {expression}");
                };
                requests.lock().unwrap().push(step);
                fake_script_reply(serde_json::json!({"success":true,"dqhPresent":false,
                    "spoofActive":false,"fakeGamePresent":false,"hasDispatchHook":false,
                    "broadPatchCount":0,"observerHook":false,"fakeInRunningGames":false,
                    "debugGamePresent":false}))
            });
            let result = cdp_start_video_quest(
                server.port,
                &js_start_video_quest("qid", 100, 0.0),
                &mut cancel_rx,
            )
            .await
            .unwrap();
            assert!(result.is_none());
            assert_eq!(
                *seen.lock().unwrap(),
                ["start", "stop", "cleanup", "verify-cleanup"]
            );
        }
    }

    #[tokio::test]
    async fn startup_preparation_uses_current_page_without_navigation() {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let requests = seen.clone();
        // The fixture only accepts Runtime.evaluate; navigation commands fail.
        let server = FakeQuestCdp::start(move |expression| {
            if expression.contains("moduleLoaderPresent:") {
                return fake_runtime_reply();
            }
            let step = if expression.contains("async function cleanupOne") {
                "cleanup"
            } else if expression.contains("let dqhPresent = false") {
                "verify-cleanup"
            } else if expression.contains("const discoverOnly = true") {
                "discover"
            } else if expression.contains("const discoverOnly = false") {
                "initialize"
            } else {
                panic!("unexpected startup expression: {expression}");
            };
            requests.lock().unwrap().push(step);
            fake_script_reply(serde_json::json!({"success":true,"dqhPresent":false,
                "spoofActive":false,"fakeGamePresent":false,"hasDispatchHook":false,
                "broadPatchCount":0,"observerHook":false,"fakeInRunningGames":false,
                "debugGamePresent":false}))
        });
        cdp_cleanup_before_init(server.port).await.unwrap();
        cdp_prepare_quest_modules(server.port, "video quest")
            .await
            .unwrap();
        assert_eq!(
            *seen.lock().unwrap(),
            ["cleanup", "verify-cleanup", "discover", "initialize"]
        );
    }

    #[tokio::test]
    async fn pre_init_cleanup_retries_and_refuses_residual_spoof_state() {
        for clean_on_attempt in [Some(2), None] {
            let counts = std::sync::Arc::new(std::sync::Mutex::new((0u32, 0u32)));
            let requests = counts.clone();
            let server = FakeQuestCdp::start(move |expression| {
                let mut counts = requests.lock().unwrap();
                if expression.contains("async function cleanupOne") {
                    counts.0 += 1;
                    fake_script_reply(serde_json::json!({"success":true}))
                } else if expression.contains("let dqhPresent = false") {
                    counts.1 += 1;
                    let dirty = clean_on_attempt.is_none_or(|attempt| counts.0 < attempt);
                    fake_script_reply(serde_json::json!({"success":true,"dqhPresent":dirty,
                        "spoofActive":dirty,"fakeGamePresent":dirty,"hasDispatchHook":dirty,
                        "broadPatchCount":0,"observerHook":false,
                        "fakeInRunningGames":dirty,"debugGamePresent":false}))
                } else {
                    panic!("initialization must not run during pre-cleanup");
                }
            });
            let result = cdp_cleanup_before_init(server.port).await;
            let expected_attempts = clean_on_attempt.unwrap_or(CDP_CLEANUP_ATTEMPTS);
            assert_eq!(
                *counts.lock().unwrap(),
                (expected_attempts, expected_attempts)
            );
            if clean_on_attempt.is_some() {
                result.unwrap();
            } else {
                let error = format!("{:#}", result.unwrap_err());
                assert!(error.contains("before initialization"));
                assert!(error.contains("spoof may still be active"));
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn module_budget_excludes_verification_and_is_shared_by_both_scripts() {
        for script_delay_ms in [700, 1200] {
            let start = tokio::time::Instant::now();
            let mut scripts = Vec::new();
            let result = initialize_modules_with(
                async {
                    sleep(Duration::from_secs(3)).await;
                    Ok(())
                },
                "video quest",
                async |_: &(), script: String| {
                    scripts.push(script);
                    sleep(Duration::from_millis(script_delay_ms)).await;
                    Ok(serde_json::json!({"success":true}).to_string())
                },
            )
            .await;
            assert_eq!(scripts.len(), 2);
            assert!(scripts[0].contains("const discoverOnly = true"));
            assert!(scripts[1].contains("const discoverOnly = false"));
            if script_delay_ms == 700 {
                result.unwrap();
                assert_eq!(start.elapsed(), Duration::from_millis(4400));
            } else {
                let error = result.unwrap_err();
                assert!(error.to_string().contains("module_initialization_timeout"));
                assert_eq!(start.elapsed(), Duration::from_secs(5));
            }
        }
    }

    #[tokio::test]
    async fn json_execution_verifies_once_and_guards_the_same_document() {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let requests = seen.clone();
        let server = FakeQuestCdp::start(move |expression| {
            if expression.contains("moduleLoaderPresent:") {
                requests.lock().unwrap().push("verify");
                fake_runtime_reply()
            } else {
                assert!(expression.contains("String(performance.timeOrigin) !== \"100\""));
                requests.lock().unwrap().push("script");
                fake_script_reply(serde_json::json!({"success":true}))
            }
        });
        let result = cdp_execute_json_on_task_target(
            server.port,
            "JSON.stringify({success:true})",
            false,
            2,
            "test",
        )
        .await
        .unwrap();
        assert_eq!(result.successful_results.len(), 1);
        assert_eq!(*seen.lock().unwrap(), ["verify", "script"]);
    }

    #[tokio::test]
    async fn document_reload_between_discovery_and_installation_is_terminal() {
        let mut discovered = false;
        let server = FakeQuestCdp::start(move |expression| {
            if expression.contains("moduleLoaderPresent:") {
                return fake_runtime_reply();
            }
            assert!(expression.contains("String(performance.timeOrigin) !== \"100\""));
            if !discovered {
                discovered = true;
                fake_script_reply(serde_json::json!({"success":true}))
            } else {
                serde_json::json!({"id":1,"result":{"exceptionDetails":{
                    "exception":{"description":"Error: cdp_target_invalidated"}}}})
            }
        });
        let error = initialize_modules(server.port, "video quest")
            .await
            .unwrap_err();
        assert!(cdp_client::error_is_target_invalidated(&error));
    }

    #[tokio::test]
    async fn stream_startup_failure_cleans_up_and_does_not_poll() {
        for missing_game in [false, true] {
            let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let requests = seen.clone();
            let server = FakeQuestCdp::start(move |expression| {
                if expression.contains("moduleLoaderPresent:") {
                    return fake_runtime_reply();
                }
                if expression.contains("const DQH_INIT_VERSION") {
                    requests.lock().unwrap().push("modules");
                    assert!(expression.contains("[\"RunningGameStore\",\"getRunningGames\"]"));
                    if missing_game {
                        return fake_script_reply(serde_json::json!({"success":false,
                            "missing":["RunningGameStore.getRunningGames"]}));
                    }
                } else if expression.contains("getStreamerActiveStreamMetadata = () =>") {
                    requests.lock().unwrap().push("stream");
                } else if expression.contains("StreamedApp") {
                    requests.lock().unwrap().push("game");
                    return fake_script_reply(
                        serde_json::json!({"success":false,"error":"companion spoof failed"}),
                    );
                } else if expression.contains("let dqhPresent = false") {
                    requests.lock().unwrap().push("verify-cleanup");
                } else if expression.contains("async function cleanupOne") {
                    requests.lock().unwrap().push("cleanup");
                } else {
                    panic!("unexpected startup or polling expression");
                }
                fake_script_reply(serde_json::json!({"success":true,"dqhPresent":false,
                    "spoofActive":false,"fakeGamePresent":false,"hasDispatchHook":false,
                    "broadPatchCount":0,"observerHook":false,"fakeInRunningGames":false,"debugGamePresent":false}))
            });
            let result = cdp_start_stream_spoof(server.port, "123").await;
            assert!(result.is_err());
            let requests = seen.lock().unwrap();
            assert!(requests.contains(&"cleanup"));
            assert!(requests.contains(&"verify-cleanup"));
            assert_eq!(requests.contains(&"stream"), !missing_game);
            assert_eq!(requests.contains(&"game"), !missing_game);
        }
    }

    #[test]
    fn module_init_errors_do_not_hide_cdp_endpoint_resets() {
        let endpoint = map_quest_module_init_error(
            "play quest",
            anyhow::anyhow!("CDP endpoint reset / unreachable at 127.0.0.1:9223"),
        );
        assert!(
            !endpoint
                .to_string()
                .contains("Failed to initialize CDP modules"),
            "{endpoint:#}"
        );
        assert!(endpoint
            .to_string()
            .contains("CDP endpoint reset / unreachable"));

        let module = map_quest_module_init_error(
            "play quest",
            anyhow::anyhow!("webpackChunkdiscord_app not found"),
        );
        assert!(module
            .to_string()
            .contains("Failed to initialize CDP modules for play quest"));
    }

    #[test]
    fn play_activity_cdp_js_matches_har_payload_shapes() {
        let running =
            js_play_activity_heartbeat("1523842681770475550", Some("1369749990758678741"), false);
        let terminal = js_play_activity_heartbeat("1523842681770475550", None, true);

        assert!(running.contains("PLAY_ACTIVITY"));
        assert!(running.contains("1369749990758678741"));
        assert!(running.contains(r#""terminal":false"#));
        assert!(running.contains(r#""application_id":"1369749990758678741""#));
        assert!(terminal.contains(r#""terminal":true"#));
        assert!(!terminal.contains("application_id"));
    }

    #[test]
    fn play_activity_cdp_status_accepts_both_quest_list_shapes() {
        let js = js_play_activity_status("1523842681770475550");

        assert!(js.contains("Array.isArray(body) ? body : body?.quests"));
        assert!(js.contains("progress?.PLAY_ACTIVITY"));
    }

    #[test]
    fn play_activity_cdp_result_requires_explicit_success_and_progress() {
        let parsed =
            parse_play_activity_cdp_status(r#"{"success":true,"progress":48,"completed":false}"#)
                .unwrap();
        assert_eq!(parsed.progress_seconds, 48.0);
        assert!(!parsed.completed);

        assert!(
            parse_play_activity_cdp_status(r#"{"success":false,"error":"missing progress"}"#)
                .is_err()
        );
        assert!(parse_play_activity_cdp_status(r#"{"success":true}"#).is_err());
    }

    #[test]
    fn play_activity_cdp_progress_waits_for_server_completion() {
        assert_eq!(
            PlayActivityHeartbeatStatus {
                progress_seconds: 900.0,
                completed: false,
            }
            .progress_percentage(900),
            99.0
        );
        assert_eq!(
            PlayActivityHeartbeatStatus {
                progress_seconds: 900.0,
                completed: true,
            }
            .progress_percentage(900),
            100.0
        );
    }

    #[test]
    fn init_js_requires_getrunninggames_to_return_array() {
        assert!(JS_INIT_QUEST_MODULES.contains("Array.isArray(games)"));
        assert!(JS_INIT_QUEST_MODULES.contains("const games = val.getRunningGames();"));
        assert!(!JS_INIT_QUEST_MODULES
            .contains("if (!modules.RunningGameStore && val?.getRunningGames)"));
    }

    #[test]
    fn play_spoof_js_includes_live_scanner_fields() {
        let js = js_spoof_play_game_for("123", "Cool Game", DetectableOs::Win32, Vec::new());
        for field in [
            "nativeProcessObserverId",
            "origGameName",
            "elevated",
            "sandboxed",
            "lastFocused",
            "windowHandle",
            "fullscreenType",
            "getVisibleRunningGames",
            "distributor",
            "sku",
            "gameMetadata",
            "executableFingerprint",
            "start",
            "setObservedGamesCallback",
            "GAMES_DATABASE_UPDATE",
        ] {
            assert!(js.contains(field), "missing live scanner field {field}");
        }
        assert!(js.contains("lastFocused: 0") || js.contains("lastFocused:0"));
        assert!(js.contains("start: Date.now()"));
        assert!(js.contains("seenMatch.nativeProcessObserverId"));
        assert!(js.contains("wrappedCb"));
        assert!(!js.contains("nativeProcessObserverId: pid"));
        assert!(!js.contains("Math.floor(Math.random() * 30000)"));
        assert!(js.contains("if (!Array.isArray(sample)) continue"));
        assert!(js.contains("patchVisibleAccessor"));
        assert!(js.contains("patchedGetVisibleGame"));
        assert!(js.contains("patchedGetCurrentGameForAnalytics"));
        assert!(js.contains(r#"split("{app}")"#));
        assert!(!js.contains(r#"split("{{app}}")"#));
    }

    #[test]
    fn play_spoof_js_appends_synthetic_game_instead_of_replacing() {
        let js = js_spoof_play_game_for("123", "Cool Game", DetectableOs::Win32, Vec::new());
        assert!(js.contains("if (list.some(g => sameGame(g, fake))) return list"));
        assert!(!js.contains("reuseNativeAndReturn"));
        assert!(!js.contains("notifyGameLaunched"));
        assert!(!js.contains("nativeAlreadyPresent"));
        assert!(!js.contains("RUNNING_GAME_SET_DEBUG_GAME"));
        assert!(js.contains(
            "if (dqh._spoofActive && dqh._fakeGame && !dqh._fakeGame.hidden) return dqh._fakeGame"
        ));
        assert!(js.contains("if (dqh._spoofActive && dqh._fakeGame) return dqh._fakeGame"));
        assert!(js.contains("if (visible) return visible"));
        assert!(js.contains("const already = Array.isArray(event.games)"));
        assert!(js.contains("function allocateSyntheticPid(games)"));
        assert!(js.contains("const syntheticPidMin = 1000000000"));
        assert!(js.contains("fakeGame.pid = allocateSyntheticPid(realGames)"));
        assert!(js.contains("wrappedCb"));
        let subscribe_call = js
            .rfind("subscribeHeartbeats();")
            .expect("heartbeat subscription should be invoked");
        let running_games_dispatch = js
            .find(r#"type: "RUNNING_GAMES_CHANGE", removed: [], added: [fakeGame]"#)
            .expect("spoof should dispatch RUNNING_GAMES_CHANGE");
        assert!(
            subscribe_call < running_games_dispatch,
            "heartbeat listeners must be attached before RUNNING_GAMES_CHANGE"
        );
    }

    #[test]
    fn play_spoof_js_embeds_real_process_hints() {
        let js = js_spoof_play_game_for(
            "123",
            "Cool Game",
            DetectableOs::Win32,
            vec![SimulatedProcessHint {
                pid: 4242,
                exe_name: "Cool Game.exe".into(),
                exe_path: r"C:\Games\Cool Game.exe".into(),
                cmd_line: r#""C:\Games\Cool Game.exe""#.into(),
            }],
        );
        assert!(js.contains("4242"));
        assert!(js.contains(r"C:\\Games\\Cool Game.exe") || js.contains(r"C:\Games\Cool Game.exe"));
        assert!(js.contains("fakeGame.pid = hint.pid"));
        assert!(js.contains("getWindowHandleFromPid"));
        assert!(!js.contains("nativeProcessObserverId: pid"));
    }

    #[test]
    fn cleanup_auxiliary_hint_does_not_classify_routes() {
        assert!(is_discord_auxiliary_page(
            "Discord Overlay",
            "https://discord.com/popout"
        ));
        assert!(!is_discord_auxiliary_page(
            "Friends",
            "https://discord.com/popout"
        ));
        assert!(!is_discord_auxiliary_page(
            "Friends",
            "https://discord.com/channels/@me"
        ));
        assert!(JS_VERIFY_CLEANUP_STATE.contains("debugGamePresent"));
        assert!(JS_VERIFY_CLEANUP_STATE.contains("getDebugRunningGame"));
        assert!(
            JS_VERIFY_CLEANUP_STATE.contains("String(debugGame.id) === String(fakeApplicationId)")
        );
    }

    #[test]
    fn test_activity_init_allows_getquest_mismatch_before_start() {
        let js = js_init_activity_quest("151912345678908740");

        assert!(!js.contains("Activity iframe quest mismatch"));
        assert!(js.contains("questInfoBeforeMismatched"));
        assert!(js.contains("sdk.commands.questStartTimer({ quest_id: questId })"));
    }

    #[test]
    fn test_activity_status_falls_back_to_enrollment_on_getquest_mismatch() {
        let js = js_check_activity_quest_status("151912345678908740");

        assert!(!js.contains("Activity quest verification mismatch"));
        assert!(js.contains(
            "const enrollmentStatus = await sdk.commands.getQuestEnrollmentStatus({ quest_id: questId });"
        ));
        assert_eq!(
            js.matches("questInfoMismatched: quest !== null && !questIdMatches")
                .count(),
            2
        );
    }

    #[test]
    fn play_spoof_js_on_linux_and_macos_uses_unix_paths() {
        for os in [DetectableOs::Linux, DetectableOs::Darwin] {
            let js = js_spoof_play_game_for("123", "Cool Game", os, Vec::new());
            assert!(!js.contains("Program Files"), "{os:?} leaked Windows paths");
            assert!(
                js.contains("mergeFake"),
                "{os:?} must merge real running games"
            );
            assert!(
                js.contains("removed: []"),
                "{os:?} must not drop real games"
            );
            assert!(!js.contains("const fakeGames = [fakeGame]"));
        }

        let linux = js_spoof_play_game_for("123", "Cool Game", DetectableOs::Linux, Vec::new());
        assert!(linux.contains(path_templates(DetectableOs::Linux).exe_path));
        assert!(linux.contains("\"linux\""));

        let darwin = js_spoof_play_game_for("123", "Cool Game", DetectableOs::Darwin, Vec::new());
        assert!(darwin.contains("/Applications/"));
        assert!(darwin.contains("\"darwin\""));
        assert!(darwin.contains(".app/Contents/MacOS/"));
    }

    #[test]
    fn play_spoof_js_on_windows_keeps_program_files() {
        let js = js_spoof_play_game_for("123", "Cool Game", DetectableOs::Win32, Vec::new());
        assert!(js.contains("Program Files"));
        assert!(js.contains("mergeFake"));
    }

    #[test]
    fn video_cdp_js_uses_realtime_speed() {
        let js = js_start_video_quest("qid", 100, 0.0);
        let timing = cdp_video_timing();
        assert_eq!(timing.speed, timing.interval);
        assert!(js.contains(&format!("const speed = {};", timing.speed)));
        assert!(js.contains(&format!("const interval = {};", timing.interval)));
        assert!(!js.contains("const speed = 7;"));
    }

    #[test]
    fn cleanup_js_restores_real_games_instead_of_empty_list() {
        assert!(JS_CLEANUP_SPOOF.contains("games: remaining"));
        assert!(!JS_CLEANUP_SPOOF.contains("games: []"));
        assert!(JS_CLEANUP_SPOOF.contains("remaining = remaining.filter"));
        assert!(!JS_CLEANUP_SPOOF.contains("remaining.splice"));
        assert!(JS_CLEANUP_SPOOF.contains("sameId && (game.pid == null || game.pid === undefined)"));
        assert!(JS_CLEANUP_SPOOF.contains("needsObserverSettle"));
        assert!(JS_CLEANUP_SPOOF.contains(r#"__" + "dqh_cdp""#));
        assert!(JS_CLEANUP_SPOOF.contains("^__n[0-9a-f]{10}$"));
        assert!(JS_CLEANUP_SPOOF.contains("_origSetObservedGamesCallback"));
        assert!(JS_CLEANUP_SPOOF.contains("GAMES_DATABASE_UPDATE"));
        assert!(JS_VERIFY_CLEANUP_STATE.contains("^__n[0-9a-f]{10}$"));
        assert!(JS_VERIFY_CLEANUP_STATE.contains("observerHook"));
        assert!(JS_VERIFY_CLEANUP_STATE.contains("fakeInRunningGames"));
        assert!(JS_VERIFY_CLEANUP_STATE.contains("debugGamePresent"));
        assert!(JS_VERIFY_CLEANUP_STATE.contains("const val = exp[key];"));
        assert!(JS_INIT_QUEST_MODULES.contains("NativeUtils"));
        assert!(JS_INIT_QUEST_MODULES.contains("DetectableGameStore"));
        assert!(JS_INIT_QUEST_MODULES.contains("const DQH_INIT_VERSION = 9"));
    }

    fn snapshot_game_by_id<'a>(
        snapshot: &'a crate::cdp_client::CdpRunningGamesSnapshot,
        app_id: &str,
    ) -> Option<&'a serde_json::Value> {
        snapshot.games.iter().find(|game| game_id_is(game, app_id))
    }

    fn game_id_is(game: &serde_json::Value, app_id: &str) -> bool {
        match game.get("id") {
            Some(serde_json::Value::String(value)) => value == app_id,
            Some(serde_json::Value::Number(value)) => value.to_string() == app_id,
            _ => false,
        }
    }

    fn json_id(value: Option<&serde_json::Value>) -> Option<String> {
        value.and_then(|game| match game.get("id") {
            Some(serde_json::Value::String(id)) => Some(id.clone()),
            Some(serde_json::Value::Number(id)) => Some(id.to_string()),
            _ => None,
        })
    }

    #[cfg(target_os = "windows")]
    async fn assert_discovery_clean(verified: &cdp_client::VerifiedDiscordTarget, stage: &str) {
        // Video-only initialization may not have a RunningGameStore. Check both
        // bridge names explicitly in addition to the usual patch checks.
        let script = with_bridge(&format!(
            r#"JSON.stringify({{
                bridge: Object.hasOwn(window, "__" + "dqh_cdp") || Object.hasOwn(window, "__dqh_cdp"),
                state: JSON.parse({JS_VERIFY_CLEANUP_STATE})
            }})"#
        ));
        let raw = cdp_client::execute_js_on_verified_discord_target(verified, &script, true, 2)
            .await
            .expect("the same renderer must be available for verification");
        let result: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(result["bridge"], false, "{stage}: {result}");
        let state = cleanup_verify_from_json(&result["state"]).expect("expected renderer state");
        assert!(cleanup_verify_is_clean(&state), "{stage}: {result}");
    }

    #[cfg(target_os = "windows")]
    #[tokio::test]
    #[ignore = "requires a signed-in Windows Equibop CDP session on the default debugging port"]
    async fn live_equibop_accepts_client_and_checks_operation_capabilities() {
        let port = cdp_client::DEFAULT_CDP_PORT;
        assert_eq!(
            discord_cdp_launch_core::inspect_cdp_port_owner(port),
            discord_cdp_launch_core::CdpPortOwner::Equibop,
        );
        let verified = cdp_client::verify_primary_automation_target(port)
            .await
            .expect("Equibop should pass the client preflight");
        assert_discovery_clean(&verified, "before discovery").await;
        for operation in ["video quest", "manual game simulation", "stream quest"] {
            let raw = cdp_client::execute_js_on_verified_discord_target(
                &verified,
                &module_script(operation, true),
                true,
                2,
            )
            .await
            .expect("operation discovery should complete");
            assert_discovery_clean(&verified, operation).await;
            let result: serde_json::Value = serde_json::from_str(&raw).unwrap();
            if operation == "video quest" {
                assert_eq!(result["success"], true, "{operation}: {result}");
            } else if result["success"] != true {
                assert_eq!(result["code"], "cdp_capability_missing");
                assert!(result["missing"]
                    .as_array()
                    .is_some_and(|items| !items.is_empty()));
            }
        }
    }

    #[tokio::test]
    #[ignore = "requires a live Discord CDP session on the default debugging port"]
    async fn live_cdp_running_game_spoof_ab() {
        let port = crate::cdp_client::DEFAULT_CDP_PORT;
        let before = crate::cdp_client::fetch_running_games_via_cdp(port)
            .await
            .expect("Discord CDP snapshot should be reachable");
        assert!(before.store_found, "RunningGameStore should be loaded");

        let app_id = std::env::var("DQH_LIVE_CDP_APP_ID")
            .unwrap_or_else(|_| "1158877933042143272".to_string());
        let app_name = std::env::var("DQH_LIVE_CDP_APP_NAME")
            .unwrap_or_else(|_| "Counter-Strike 2".to_string());
        let hold_secs = std::env::var("DQH_LIVE_CDP_HOLD_SECS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0)
            .min(120);

        let init = cdp_init_modules(port).await;
        if init.is_err() {
            let _ = cdp_cleanup_with_attempts(port, CDP_CLEANUP_ATTEMPTS).await;
        }
        init.expect("quest module init should succeed on the main renderer");

        let spoof_js = with_bridge(&js_spoof_play_game_for(
            &app_id,
            &app_name,
            DetectableOs::from_host(),
            Vec::new(),
        ));
        let spoof_raw =
            crate::cdp_client::execute_js_via_primary_discord_target(port, &spoof_js, true, 30)
                .await;
        // Opt-in dwell lets native scanner and heartbeat subscribers run before
        // cleanup. It also exposes asynchronous failures missed by an immediate snapshot.
        if spoof_raw.is_ok() && hold_secs > 0 {
            println!("Observing live CDP game state for {hold_secs}s before cleanup");
            sleep(Duration::from_secs(hold_secs)).await;
        }
        let during = crate::cdp_client::fetch_running_games_via_cdp(port).await;
        let cleanup = cdp_cleanup_with_attempts(port, CDP_CLEANUP_ATTEMPTS).await;
        let after = crate::cdp_client::fetch_running_games_via_cdp(port).await;

        let spoof_raw = spoof_raw.expect("spoof JS should execute");
        let spoof_parsed: serde_json::Value =
            serde_json::from_str(&spoof_raw).expect("spoof JS should return JSON");
        assert_eq!(
            spoof_parsed.get("success"),
            Some(&serde_json::json!(true)),
            "spoof failed: {spoof_raw}"
        );
        assert_eq!(
            spoof_parsed.get("wrappedObserver"),
            Some(&serde_json::json!(true)),
            "spoof should wrap setObservedGamesCallback: {spoof_raw}"
        );
        cleanup.expect("cleanup should succeed even if Overlay/popout targets exist");

        let during = during.expect("snapshot during spoof");
        let after = after.expect("snapshot after cleanup");
        assert_eq!(json_id(during.games.first()), Some(app_id.clone()));
        assert_eq!(json_id(during.visible_game.as_ref()), Some(app_id.clone()));
        assert_eq!(
            json_id(during.analytics_game.as_ref()),
            Some(app_id.clone())
        );
        let spoofed = snapshot_game_by_id(&during, &app_id).expect("spoofed game");
        assert_eq!(spoofed.get("lastFocused"), Some(&serde_json::json!(0)));
        assert!(spoofed
            .get("start")
            .and_then(|value| value.as_u64())
            .is_some());
        let pid = spoofed
            .get("pid")
            .and_then(serde_json::Value::as_u64)
            .expect("synthetic game should provide a numeric PID");
        assert!(
            (1_000_000_000..2_000_000_000).contains(&pid),
            "synthetic PID should be positive and in the reserved high range: {pid}"
        );
        assert!(
            snapshot_game_by_id(&after, &app_id).is_none(),
            "cleanup must remove the synthetic running game"
        );

        let verify_raw = crate::cdp_client::execute_js_via_primary_discord_target(
            port,
            &with_bridge(JS_VERIFY_CLEANUP_STATE),
            false,
            CDP_CLEANUP_VERIFY_TIMEOUT_SECS,
        )
        .await;
        let verify_raw = verify_raw.expect("cleanup verify should execute");
        let verify_parsed: serde_json::Value =
            serde_json::from_str(&verify_raw).expect("cleanup verify should return JSON");
        let verify =
            cleanup_verify_from_json(&verify_parsed).expect("cleanup verify should report success");
        assert!(
            cleanup_verify_is_clean(&verify),
            "main renderer still dirty after cleanup: {verify_raw}"
        );
        assert!(
            after.debug_game.is_none()
                || after.debug_game == Some(serde_json::Value::Null)
                || after.debug_game == Some(serde_json::json!("<undefined>")),
            "getDebugRunningGame must stay unset"
        );
    }
}
