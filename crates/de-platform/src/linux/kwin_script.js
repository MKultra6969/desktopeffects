// Event-driven KWin 5/6 bridge script for desktopeffects.
// Emits window stacking order, geometry, states, and cursor coordinates over D-Bus
// to org.desktopeffects.KWinBridge (/Bridge).

(function () {
    const DBUS_SERVICE = "org.desktopeffects.KWinBridge";
    const DBUS_PATH = "/Bridge";
    const DBUS_IFACE = "org.desktopeffects.KWinBridge";
    const THROTTLE_MS = 16;

    const trackedWindows = new Set();
    let lastSendMs = 0;
    let pendingTimer = null;
    let dirty = false;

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

            const appClass = String(w.resourceClass || w.resourceName || "");
            const caption = String(w.caption || "");
            if (
                appClass === "desktopeffects" ||
                appClass === "org.desktopeffects.overlay" ||
                caption.indexOf("desktopeffects-overlay-") === 0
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
                app_class: appClass
            });
        }

        const cpos = workspace.cursorPos || { x: 0, y: 0 };
        const payload = JSON.stringify({
            windows: windows,
            cursor_x: Number(cpos.x || 0),
            cursor_y: Number(cpos.y || 0)
        });

        try {
            callDBus(DBUS_SERVICE, DBUS_PATH, DBUS_IFACE, "UpdateState", payload);
        } catch (_e) {
            // Daemon may be shutting down.
        }
    }

    function scheduleSnapshot() {
        const now = Date.now();
        if (now - lastSendMs >= THROTTLE_MS) {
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
                pendingTimer.interval = THROTTLE_MS;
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
        if (pendingTimer && !pendingTimer.active) {
            pendingTimer.start();
        }
    }

    function hookWindow(w) {
        if (!w) {
            return;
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

    if (workspace.stackingOrderChanged) {
        workspace.stackingOrderChanged.connect(scheduleSnapshot);
    }
    if (workspace.cursorPosChanged) {
        workspace.cursorPosChanged.connect(scheduleSnapshot);
    }

    sendSnapshotNow();
})();
