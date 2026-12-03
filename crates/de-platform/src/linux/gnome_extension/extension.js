import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import St from 'gi://St';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as AltTab from 'resource:///org/gnome/shell/ui/altTab.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';
import {Workspace} from 'resource:///org/gnome/shell/ui/workspace.js';

const OVERLAY_APP_ID = 'org.desktopeffects.overlay';
const OVERLAY_TITLE_PREFIX = 'desktopeffects-overlay-';
const BRIDGE_SERVICE = 'org.desktopeffects.GnomeBridge';
const BRIDGE_PATH = '/Bridge';
const BRIDGE_IFACE = 'org.desktopeffects.GnomeBridge';
const SNI_WATCHER_BUS = 'org.kde.StatusNotifierWatcher';

export default class DesktopEffectsExtension extends Extension {
    enable() {
        this._windowSignals = new Map();
        this._trackedWindowSignals = new Map();
        this._displaySignals = [];
        this._layoutSignals = [];
        this._origIsOverviewWindow = null;
        this._origGetWindowList = null;
        this._stateTimerId = 0;
        this._cursorTimerId = 0;
        this._lastCursorX = -1;
        this._lastCursorY = -1;
        this._lastShift = false;
        this._lastSentMs = 0;
        this._sniWatchId = 0;
        this._panelButton = null;
        this._language = 'eng';
        this._menuLabelItems = [];

        // Exclude desktopeffects overlay windows from GNOME Overview.
        if (Workspace?.prototype?._isOverviewWindow) {
            const orig = Workspace.prototype._isOverviewWindow;
            this._origIsOverviewWindow = orig;
            const self = this;
            Workspace.prototype._isOverviewWindow = function (win) {
                const metaWindow = win?.metaWindow ?? win;
                if (self._isOverlayWindow(metaWindow)) {
                    return false;
                }
                return orig.call(this, win);
            };
        }

        // Exclude desktopeffects overlay windows from Alt+Tab window switcher.
        if (AltTab?.WindowSwitcherPopup?.prototype?._getWindowList) {
            const origGetList = AltTab.WindowSwitcherPopup.prototype._getWindowList;
            this._origGetWindowList = origGetList;
            const self = this;
            AltTab.WindowSwitcherPopup.prototype._getWindowList = function (...args) {
                const list = origGetList.apply(this, args);
                return Array.isArray(list)
                    ? list.filter((w) => !self._isOverlayWindow(w))
                    : list;
            };
        }

        this._displaySignals.push(
            global.display.connect('window-created', (_display, win) => {
                this._handleWindow(win);
            })
        );

        this._displaySignals.push(
            global.display.connect('restacked', () => {
                this._scheduleBridgeUpdate();
            })
        );

        this._layoutSignals.push(
            Main.layoutManager.connect('monitors-changed', () => {
                this._repositionAllOverlays();
            })
        );

        if (global.workspace_manager) {
            this._displaySignals.push(
                global.workspace_manager.connect('active-workspace-changed', () => {
                    this._scheduleBridgeUpdate();
                })
            );
        }

        for (const actor of global.get_window_actors()) {
            const win = actor.meta_window ?? actor.get_meta_window?.();
            if (win) {
                this._handleWindow(win);
            }
        }

        // Light ~60 Hz pointer watcher: only emits D-Bus updates when pointer actually moves.
        this._cursorTimerId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 16, () => {
            const [cx, cy, mods] = global.get_pointer();
            const shift = Boolean(mods & Clutter.ModifierType.SHIFT_MASK);
            if (shift !== this._lastShift) {
                this._sendInput(shift ? 'RequestSnowballPickup' : 'RequestSnowballRelease', null);
            }
            this._lastShift = shift;
            if (cx !== this._lastCursorX || cy !== this._lastCursorY) {
                this._lastCursorX = cx;
                this._lastCursorY = cy;
                this._scheduleBridgeUpdate();
            }
            return GLib.SOURCE_CONTINUE;
        });

        // Fallback top-bar panel indicator if AppIndicator/StatusNotifierWatcher is absent.
        this._sniWatchId = Gio.DBus.session.watch_name(
            SNI_WATCHER_BUS,
            Gio.BusNameWatcherFlags.NONE,
            () => {
                this._destroyPanelButton();
            },
            () => {
                this._ensurePanelButton();
            }
        );

        this._sendBridgeSnapshot();
    }

    disable() {
        if (this._sniWatchId) {
            Gio.DBus.session.unwatch_name(this._sniWatchId);
            this._sniWatchId = 0;
        }
        this._destroyPanelButton();

        if (this._cursorTimerId) {
            GLib.Source.remove(this._cursorTimerId);
            this._cursorTimerId = 0;
        }
        if (this._stateTimerId) {
            GLib.Source.remove(this._stateTimerId);
            this._stateTimerId = 0;
        }

        if (this._origIsOverviewWindow && Workspace?.prototype) {
            Workspace.prototype._isOverviewWindow = this._origIsOverviewWindow;
            this._origIsOverviewWindow = null;
        }
        if (this._origGetWindowList && AltTab?.WindowSwitcherPopup?.prototype) {
            AltTab.WindowSwitcherPopup.prototype._getWindowList = this._origGetWindowList;
            this._origGetWindowList = null;
        }

        for (const id of this._displaySignals) {
            global.display.disconnect(id);
        }
        this._displaySignals = [];

        for (const id of this._layoutSignals) {
            Main.layoutManager.disconnect(id);
        }
        this._layoutSignals = [];

        this._disconnectSignalMap(this._windowSignals);
        this._disconnectSignalMap(this._trackedWindowSignals);
    }

    _disconnectSignalMap(map) {
        for (const [win, ids] of map.entries()) {
            for (const id of ids) {
                try {
                    win.disconnect(id);
                } catch (_e) {
                    // Window may already be destroyed.
                }
            }
        }
        map.clear();
    }

    _isOverlayWindow(win) {
        if (!win) {
            return false;
        }
        const wmClass = win.get_wm_class?.() ?? '';
        const wmInstance = win.get_wm_class_instance?.() ?? '';
        const sandboxId = win.get_sandboxed_app_id?.() ?? '';
        const gtkAppId = win.get_gtk_application_id?.() ?? '';
        const title = win.get_title?.() ?? '';

        return (
            wmClass === OVERLAY_APP_ID ||
            wmInstance === OVERLAY_APP_ID ||
            sandboxId === OVERLAY_APP_ID ||
            gtkAppId === OVERLAY_APP_ID ||
            title.startsWith(OVERLAY_TITLE_PREFIX)
        );
    }

    _handleWindow(win) {
        if (!win) {
            return;
        }
        if (this._isOverlayWindow(win)) {
            this._setupOverlayWindow(win);
            return;
        }

        this._hookTrackedWindow(win);

        // Wayland clients may assign title/app_id slightly after window-created.
        if (!this._windowSignals.has(win)) {
            const ids = [];
            ids.push(
                win.connect('notify::title', () => {
                    if (this._isOverlayWindow(win)) {
                        this._setupOverlayWindow(win);
                    }
                })
            );
            ids.push(
                win.connect('notify::wm-class', () => {
                    if (this._isOverlayWindow(win)) {
                        this._setupOverlayWindow(win);
                    } else {
                        this._scheduleBridgeUpdate();
                    }
                })
            );
            ids.push(
                win.connect('unmanaged', () => {
                    this._cleanupWindowSignals(this._windowSignals, win);
                    this._cleanupWindowSignals(this._trackedWindowSignals, win);
                    this._scheduleBridgeUpdate();
                })
            );
            this._windowSignals.set(win, ids);
        }
        this._scheduleBridgeUpdate();
    }

    _hookTrackedWindow(win) {
        if (this._trackedWindowSignals.has(win)) {
            return;
        }
        const ids = [];
        ids.push(win.connect('position-changed', () => this._scheduleBridgeUpdate()));
        ids.push(win.connect('size-changed', () => this._scheduleBridgeUpdate()));
        ids.push(win.connect('notify::minimized', () => this._scheduleBridgeUpdate()));
        ids.push(win.connect('notify::fullscreen', () => this._scheduleBridgeUpdate()));
        ids.push(win.connect('workspace-changed', () => this._scheduleBridgeUpdate()));
        this._trackedWindowSignals.set(win, ids);
    }

    _cleanupWindowSignals(map, win) {
        const ids = map.get(win);
        if (!ids) {
            return;
        }
        for (const id of ids) {
            try {
                win.disconnect(id);
            } catch (_e) {
                // Ignore already-disconnected signal.
            }
        }
        map.delete(win);
    }

    _scheduleBridgeUpdate() {
        const now = GLib.get_monotonic_time() / 1000;
        if (now - this._lastSentMs >= 16) {
            if (this._stateTimerId) {
                GLib.Source.remove(this._stateTimerId);
                this._stateTimerId = 0;
            }
            this._sendBridgeSnapshot();
            return;
        }
        if (!this._stateTimerId) {
            this._stateTimerId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 16, () => {
                this._stateTimerId = 0;
                this._sendBridgeSnapshot();
                return GLib.SOURCE_REMOVE;
            });
        }
    }

    _sendBridgeSnapshot() {
        this._lastSentMs = GLib.get_monotonic_time() / 1000;
        const actors = global.get_window_actors();
        const windows = [];

        for (let i = 0; i < actors.length; i++) {
            const actor = actors[i];
            const win = actor.meta_window ?? actor.get_meta_window?.();
            if (!win || this._isOverlayWindow(win)) {
                continue;
            }
            const rect = win.get_frame_rect?.();
            if (!rect) {
                continue;
            }
            const wtype = win.get_window_type?.();
            const isDesktopOrPanel =
                wtype === Meta.WindowType.DESKTOP || wtype === Meta.WindowType.DOCK;
            const appClass = String(
                win.get_wm_class?.() ??
                win.get_sandboxed_app_id?.() ??
                win.get_gtk_application_id?.() ??
                ''
            );

            const isMaximized = Boolean(
                (win.is_fullscreen?.() ?? win.fullscreen) ||
                (win.get_maximized?.() === Meta.MaximizeFlags.BOTH)
            );
            const activeWorkspace = global.workspace_manager?.get_active_workspace?.();
            const isOnOtherDesktop = Boolean(
                activeWorkspace &&
                !(win.is_on_all_workspaces?.() ?? false) &&
                win.located_on_workspace &&
                !win.located_on_workspace(activeWorkspace)
            );

            windows.push({
                id: String(win.get_id?.() ?? i),
                x: Math.round(rect.x),
                y: Math.round(rect.y),
                width: Math.max(0, Math.round(rect.width)),
                height: Math.max(0, Math.round(rect.height)),
                z_order: i,
                is_minimized: Boolean(win.minimized),
                is_fullscreen: Boolean(win.is_fullscreen?.() ?? win.fullscreen),
                is_desktop_or_panel: isDesktopOrPanel,
                is_maximized: isMaximized,
                is_on_other_desktop: isOnOtherDesktop,
                app_class: appClass,
            });
        }

        const [cx, cy] = global.get_pointer();
        const payload = JSON.stringify({
            windows,
            cursor_x: Number(cx || 0),
            cursor_y: Number(cy || 0),
        });

        Gio.DBus.session.call(
            BRIDGE_SERVICE,
            BRIDGE_PATH,
            BRIDGE_IFACE,
            'UpdateState',
            new GLib.Variant('(s)', [payload]),
            null,
            Gio.DBusCallFlags.NO_AUTO_START,
            500,
            null,
            null
        );
    }

    _sendInput(method, parameters) {
        Gio.DBus.session.call(
            BRIDGE_SERVICE,
            BRIDGE_PATH,
            BRIDGE_IFACE,
            method,
            parameters,
            null,
            Gio.DBusCallFlags.NO_AUTO_START,
            500,
            null,
            null
        );
    }

    _readLanguage() {
        try {
            const result = Gio.DBus.session.call_sync(
                BRIDGE_SERVICE,
                BRIDGE_PATH,
                BRIDGE_IFACE,
                'GetLanguage',
                null,
                new GLib.VariantType('(s)'),
                Gio.DBusCallFlags.NO_AUTO_START,
                500,
                null
            );
            const [language] = result.deep_unpack();
            return language === 'rus' ? 'rus' : 'eng';
        } catch (_e) {
            // Daemon not running yet: fall back to the saved config below.
        }
        try {
            const path = GLib.build_filenamev([
                GLib.get_user_config_dir(),
                'desktopeffects',
                'config.toml',
            ]);
            const [ok, contents] = GLib.file_get_contents(path);
            if (ok && contents) {
                const text = new TextDecoder().decode(contents);
                const match = text.match(/^\s*language\s*=\s*"([^"]+)"/m);
                if (match && match[1].toLowerCase() === 'rus') {
                    return 'rus';
                }
            }
        } catch (_e) {
            // Missing or unreadable config defaults to English.
        }
        return 'eng';
    }

    _tr(en, ru) {
        return this._language === 'rus' ? ru : en;
    }

    _addMenuAction(menu, en, ru, callback) {
        const item = new PopupMenu.PopupMenuItem(this._tr(en, ru));
        item.connect('activate', () => callback());
        menu.addMenuItem(item);
        this._menuLabelItems.push({item, en, ru});
        return item;
    }

    _syncPanelMenuLanguage() {
        const language = this._readLanguage();
        if (language === this._language) {
            return;
        }
        this._language = language;
        for (const {item, en, ru} of this._menuLabelItems) {
            const label = item.label;
            if (!label) {
                continue;
            }
            if (typeof label.set_text === 'function') {
                label.set_text(this._tr(en, ru));
            } else if ('text' in label) {
                label.text = this._tr(en, ru);
            }
        }
    }

    _ensurePanelButton() {
        if (this._panelButton) {
            return;
        }
        this._language = this._readLanguage();
        this._menuLabelItems = [];
        const button = new PanelMenu.Button(0.0, 'DesktopEffects', false);
        const icon = new St.Icon({
            icon_name: 'weather-snow-symbolic',
            style_class: 'system-status-icon',
        });
        button.add_child(icon);

        this._addMenuAction(button.menu, 'Pause / Resume', 'Пауза / Возобновить', () => {
            this._sendCommand('toggle_pause', '');
        });

        const sceneItem = new PopupMenu.PopupSubMenuMenuItem(
            this._tr('Effect mode', 'Режим эффекта')
        );
        this._menuLabelItems.push({
            item: sceneItem,
            en: 'Effect mode',
            ru: 'Режим эффекта',
        });
        this._addMenuAction(sceneItem.menu, 'Snow', 'Снег', () =>
            this._sendCommand('set_scene', 'snow')
        );
        this._addMenuAction(sceneItem.menu, 'Rain', 'Дождь', () =>
            this._sendCommand('set_scene', 'rain')
        );
        this._addMenuAction(
            sceneItem.menu,
            'Mix (Snow + Rain)',
            'Микс (Снег + Дождь)',
            () => this._sendCommand('toggle_mix', '')
        );
        button.menu.addMenuItem(sceneItem);

        this._addMenuAction(button.menu, 'Blow away', 'Сдуть порывом ветра', () => {
            this._sendCommand('blow_away', '');
        });
        this._addMenuAction(button.menu, 'Click effect at cursor', 'Вспышка у курсора', () => {
            const [x, y] = global.get_pointer();
            this._sendInput('TriggerClickEffect', new GLib.Variant('(dd)', [x, y]));
        });
        for (const [en, ru, command] of [
            ['Drop all icicles', 'Сбросить все сосульки', 'drop_all_icicles'],
            ['Regrow icicles', 'Отрастить сосульки', 'regrow_all_icicles'],
            ['Toggle garland', 'Переключить гирлянду', 'toggle_garland'],
            ['Toggle sound effects', 'Переключить звуки', 'toggle_sound'],
        ]) {
            this._addMenuAction(button.menu, en, ru, () => this._sendCommand(command, ''));
        }

        const presetsItem = new PopupMenu.PopupSubMenuMenuItem(
            this._tr('Graphics preset', 'Пресет графики')
        );
        this._menuLabelItems.push({
            item: presetsItem,
            en: 'Graphics preset',
            ru: 'Пресет графики',
        });
        for (const preset of ['Pentium', 'Low', 'Mid', 'High', 'SUPERMEGAULTRA']) {
            presetsItem.menu.addAction(preset, () => {
                this._sendCommand('set_preset', preset);
            });
        }
        button.menu.addMenuItem(presetsItem);

        this._addMenuAction(button.menu, 'Settings...', 'Настройки...', () => {
            this._sendCommand('open_settings', '');
        });
        button.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
        this._addMenuAction(button.menu, 'Quit', 'Выход', () => {
            this._sendCommand('quit', '');
        });

        button.menu.connect('open-state-changed', (_menu, open) => {
            if (open) {
                this._syncPanelMenuLanguage();
            }
        });

        Main.panel.addToStatusArea('desktopeffects', button);
        this._panelButton = button;
    }

    _destroyPanelButton() {
        if (this._panelButton) {
            this._panelButton.destroy();
            this._panelButton = null;
            this._menuLabelItems = [];
        }
    }

    _sendCommand(command, arg) {
        Gio.DBus.session.call(
            BRIDGE_SERVICE,
            BRIDGE_PATH,
            BRIDGE_IFACE,
            'TriggerCommand',
            new GLib.Variant('(ss)', [command, arg]),
            null,
            Gio.DBusCallFlags.NO_AUTO_START,
            500,
            null,
            null
        );
    }

    _setupOverlayWindow(win) {
        try {
            win.make_above();
            win.stick();
        } catch (_e) {
            // Some window states forbid stick/make_above during early map.
        }

        const actor = win.get_compositor_private?.();
        if (actor) {
            actor.reactive = false;
        }

        this._positionOverlayWindow(win);

        GLib.idle_add(GLib.PRIORITY_DEFAULT, () => {
            try {
                if (this._isOverlayWindow(win)) {
                    win.make_above();
                    win.stick();
                    const a = win.get_compositor_private?.();
                    if (a) {
                        a.reactive = false;
                    }
                    this._positionOverlayWindow(win);
                }
            } catch (_e) {
                // Ignore if window closed before idle ran.
            }
            return GLib.SOURCE_REMOVE;
        });
    }

    _repositionAllOverlays() {
        for (const actor of global.get_window_actors()) {
            const win = actor.meta_window ?? actor.get_meta_window?.();
            if (win && this._isOverlayWindow(win)) {
                this._positionOverlayWindow(win);
            }
        }
    }

    _positionOverlayWindow(win) {
        const monitors = Main.layoutManager.monitors;
        if (!monitors || monitors.length === 0) {
            return;
        }
        const title = win.get_title?.() ?? '';
        let targetMonitor = monitors[Main.layoutManager.primaryIndex] ?? monitors[0];

        if (title.startsWith(OVERLAY_TITLE_PREFIX)) {
            const suffix = title.slice(OVERLAY_TITLE_PREFIX.length);
            const idx = Number.parseInt(suffix, 10);
            if (!Number.isNaN(idx) && idx >= 0 && idx < monitors.length) {
                targetMonitor = monitors[idx];
            } else {
                const byConnector = monitors.find(
                    (_m, i) => global.backend?.get_monitor_manager?.()?.get_monitor_name?.(i) === suffix
                );
                if (byConnector) {
                    targetMonitor = byConnector;
                }
            }
        }

        try {
            win.move_resize_frame(
                false,
                targetMonitor.x,
                targetMonitor.y,
                targetMonitor.width,
                targetMonitor.height
            );
        } catch (_e) {
            // Ignore transient resize rejection.
        }
    }
}
