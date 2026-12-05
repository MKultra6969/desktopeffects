// Event-driven KWin 5/6 bridge script for desktopeffects.
// Emits window stacking order, geometry, workspace/maximized states, and cursor coordinates over D-Bus
// to org.desktopeffects.KWinBridge (/Bridge), applies screenshot capture exclusion to own overlays,
// and backs off if the daemon disappears (circuit breaker).

(function () {
    const DBUS_SERVICE = "org.desktopeffects.KWinBridge";
    const DBUS_PATH = "/Bridge";
    const DBUS_IFACE = "org.desktopeffects.KWinBridge";
    const THROTTLE_MS = 16;
    const BACKOFF_MS = 30000;
    const MAX_UNANSWERED = 5;

    const trackedWindows = new Set();
    let lastSendMs = 0;
    let pendingTimer = null;
    let dirty = false;
    let unanswered = 0;
    let showInScreenshots = false;
    let excludeFromCaptureSupported = false;

    function getAllWindows() {
        if (typeof workspace.stackingOrder !== "undefined" && workspace.stackingOrder) {
            return workspace.stackingOrder;
        }
        if (typeof workspace.windowList === "function") {
            return workspace.windowList();
        }
        if (typeof workspace.clientList === "function") {
            return workspace.clientList();
        }
        return [];
    }

    function isOwnOverlay(w, appClass, resourceName, caption) {
        const ac = String(appClass || "");
        const rn = String(resourceName || "");
        const cap = String(caption || "");
        if (
            ac === "desktopeffects" ||
            ac === "org.desktopeffects.overlay" ||
            ac === "desktopeffects-overlay" ||
            rn === "desktopeffects" ||
            rn === "desktopeffects-overlay" ||
            cap.indexOf("desktopeffects-overlay") === 0
        ) {
            return true;
        }
        return false;
    }

    function applyCapturePrivacy(w) {
        try {
            if (typeof w.excludeFromCapture !== "undefined") {
                w.excludeFromCapture = !showInScreenshots;
                excludeFromCaptureSupported = true;
            }
        } catch (_e) {
            // Older KWin versions may not expose excludeFromCapture.
        }
    }

    function isWindowOnOtherDesktop(w) {
        if (w.onAllDesktops) {
            return false;
        }
        if (Array.isArray(w.desktops) && workspace.currentDesktop) {
            return w.desktops.indexOf(workspace.currentDesktop) === -1;
        }
        if (typeof w.desktop === "number" && typeof workspace.currentDesktop === "number") {
            return w.desktop !== -1 && w.desktop !== workspace.currentDesktop;
        }
        return false;
    }

    function isWindowMaximized(w) {
        if (w.fullScreen) {
            return true;
        }
        if (typeof w.maximizeMode === "number") {
            return w.maximizeMode >= 3;
        }
        return false;
    }

    function sendSnapshotNow() {
        dirty = false;
        lastSendMs = Date.now();

        const list = getAllWindows();
        const windows = [];

        for (let i = 0; i < list.length; i++) {
            const w = list[i];
            if (!w || w.deleted) {
                continue;
            }

            const resourceName = String(w.resourceName || "");
            const appClass = String(w.resourceClass || resourceName || "");
            const caption = String(w.caption || "");
            if (isOwnOverlay(w, appClass, resourceName, caption)) {
                applyCapturePrivacy(w);
                continue;
            }

            // Filter invisible utility/screencast bridge windows so snow never rests in mid-air.
            if (
                (typeof w.opacity === "number" && w.opacity < 0.05) ||
                appClass === "xwaylandvideobridge"
            ) {
                continue;
            }

            const geom = w.frameGeometry || w.geometry;
            if (!geom) {
                continue;
            }

            const isDesktopOrPanel = Boolean(
                w.desktopWindow || w.dock || w.specialWindow
            );

            windows.push({
                id: String(w.internalId || w.windowId || i),
                x: Math.round(geom.x),
                y: Math.round(geom.y),
                width: Math.max(0, Math.round(geom.width)),
                height: Math.max(0, Math.round(geom.height)),
                z_order: i,
                is_minimized: Boolean(w.minimized),
                is_fullscreen: Boolean(w.fullScreen),
                is_desktop_or_panel: isDesktopOrPanel,
                is_maximized: isWindowMaximized(w),
                is_on_other_desktop: isWindowOnOtherDesktop(w),
                app_class: appClass
            });
        }

        const cpos = workspace.cursorPos || { x: 0, y: 0 };
        const payload = JSON.stringify({
            windows: windows,
            cursor_x: Number(cpos.x || 0),
            cursor_y: Number(cpos.y || 0),
            exclude_from_capture_supported: excludeFromCaptureSupported
        });

        unanswered = Math.min(unanswered + 1, MAX_UNANSWERED + 1);
        try {
            callDBus(DBUS_SERVICE, DBUS_PATH, DBUS_IFACE, "UpdateState", payload, function (allowCapture) {
                unanswered = 0;
                if (typeof allowCapture === "boolean" && allowCapture !== showInScreenshots) {
                    showInScreenshots = allowCapture;
                    const all = getAllWindows();
                    for (let j = 0; j < all.length; j++) {
                        const win = all[j];
                        if (!win || win.deleted) continue;
                        const rn = String(win.resourceName || "");
                        const ac = String(win.resourceClass || rn || "");
                        const cap = String(win.caption || "");
                        if (isOwnOverlay(win, ac, rn, cap)) {
                            applyCapturePrivacy(win);
                        }
                    }
                }
            });
        } catch (_e) {
            // Daemon may be shutting down.
        }
    }

    function scheduleSnapshot() {
        const minInterval = unanswered >= MAX_UNANSWERED ? BACKOFF_MS : THROTTLE_MS;
        const now = Date.now();
        if (now - lastSendMs >= minInterval) {
            if (pendingTimer && pendingTimer.active) {
                pendingTimer.stop();
            }
            sendSnapshotNow();
            return;
        }

        dirty = true;
        if (!pendingTimer) {
            try {
                pendingTimer = new QTimer();
                pendingTimer.singleShot = true;
                pendingTimer.timeout.connect(function () {
                    if (dirty) {
                        sendSnapshotNow();
                    }
                });
            } catch (_e) {
                pendingTimer = null;
            }
        }
        if (pendingTimer) {
            pendingTimer.interval = minInterval;
            if (!pendingTimer.active) {
                pendingTimer.start();
            }
        }
    }

    function hookWindow(w) {
        if (!w) {
            return;
        }
        const resourceName = String(w.resourceName || "");
        const appClass = String(w.resourceClass || resourceName || "");
        const caption = String(w.caption || "");
        if (isOwnOverlay(w, appClass, resourceName, caption)) {
            applyCapturePrivacy(w);
        }

        const key = String(w.internalId || w.windowId || "");
        if (!key || trackedWindows.has(key)) {
            return;
        }
        trackedWindows.add(key);

        if (w.frameGeometryChanged) {
            w.frameGeometryChanged.connect(scheduleSnapshot);
        }
        if (w.minimizedChanged) {
            w.minimizedChanged.connect(scheduleSnapshot);
        }
        if (w.fullScreenChanged) {
            w.fullScreenChanged.connect(scheduleSnapshot);
        }
        if (w.desktopsChanged) {
            w.desktopsChanged.connect(scheduleSnapshot);
        }
        if (w.desktopPresenceChanged) {
            w.desktopPresenceChanged.connect(scheduleSnapshot);
        }
        if (w.maximizedChanged) {
            w.maximizedChanged.connect(scheduleSnapshot);
        }
        // KWin 6 exposes stacking changes per-window; Workspace.stackingOrderChanged does not exist.
        if (w.stackingOrderChanged) {
            w.stackingOrderChanged.connect(scheduleSnapshot);
        }
        if (w.opacityChanged) {
            w.opacityChanged.connect(scheduleSnapshot);
        }
        if (w.closed) {
            w.closed.connect(function () {
                trackedWindows.delete(key);
                scheduleSnapshot();
            });
        }
    }

    const initial = typeof workspace.windowList === "function"
        ? workspace.windowList()
        : (typeof workspace.clientList === "function" ? workspace.clientList() : getAllWindows());
    for (let i = 0; i < initial.length; i++) {
        hookWindow(initial[i]);
    }

    if (workspace.windowAdded) {
        workspace.windowAdded.connect(function (w) {
            hookWindow(w);
            scheduleSnapshot();
        });
    } else if (workspace.clientAdded) {
        workspace.clientAdded.connect(function (w) {
            hookWindow(w);
            scheduleSnapshot();
        });
    }

    if (workspace.windowRemoved) {
        workspace.windowRemoved.connect(function (w) {
            if (w) {
                trackedWindows.delete(String(w.internalId || w.windowId || ""));
            }
            scheduleSnapshot();
        });
    } else if (workspace.clientRemoved) {
        workspace.clientRemoved.connect(function (w) {
            if (w) {
                trackedWindows.delete(String(w.internalId || w.windowId || ""));
            }
            scheduleSnapshot();
        });
    }

    if (workspace.currentDesktopChanged) {
        workspace.currentDesktopChanged.connect(scheduleSnapshot);
    }
    if (workspace.stackingOrderChanged) {
        workspace.stackingOrderChanged.connect(scheduleSnapshot);
    }
    if (workspace.cursorPosChanged) {
        workspace.cursorPosChanged.connect(scheduleSnapshot);
    }

    if (typeof registerShortcut === "function") {
        registerShortcut(
            "desktopeffects-pickup-snowball",
            "Взять снежок",
            "Meta+Shift+B",
            function () {
                callDBus(DBUS_SERVICE, DBUS_PATH, DBUS_IFACE, "RequestSnowballPickup");
            }
        );
        registerShortcut(
            "desktopeffects-firework-burst",
            "Вспышка / Фейерверк у курсора",
            "Meta+Shift+F",
            function () {
                const pos = workspace.cursorPos;
                if (pos) {
                    callDBus(DBUS_SERVICE, DBUS_PATH, DBUS_IFACE, "TriggerClickEffect", JSON.stringify([pos.x, pos.y]));
                }
            }
        );
    }

    sendSnapshotNow();
})();
