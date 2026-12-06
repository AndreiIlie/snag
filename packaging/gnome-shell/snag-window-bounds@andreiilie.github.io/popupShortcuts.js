import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';

const mediaKeys = 'org.gnome.settings-daemon.plugins.media-keys';
const daemon = 'org.gnome.SettingsDaemon.MediaKeys';
// Snag's overlay windows set this Wayland app ID and title.
const overlayName = 'snag';

// Settings Daemon 50 registers these keys like custom shortcuts, for the desktop and Overview only.
const launcherKeys = [
    'logout', 'reboot', 'shutdown', 'help', 'terminal', 'home', 'media', 'calculator', 'search',
    'email', 'control-center', 'www', 'battery-status', 'rfkill', 'rfkill-bluetooth',
];

// Mutter ignores Lock and Mod2, so an effective mask only holds these modifiers, whose masks are
// fixed.
const maskTokens = [[0x1, '<Shift>'], [0x4, '<Control>'], [0x8, '<Mod1>'], [0x20, '<Mod3>'],
    [0x40, '<Mod4>'], [0x80, '<Mod5>']];
const tokenMask = maskTokens.reduce((mask, [bit]) => mask | bit, 0);
// Temporary probe grabs add one of these modifier sets, rarely used ones first.
const rare = [0x20, 0x80, 0xa0];
const probes = [...rare, ...[0x1, 0x4, 0x8].flatMap(extra => rare.map(mask => mask | extra)),
    0x1, 0x4, 0x8, 0x40];

function tokens(mask) {
    return maskTokens.filter(([bit]) => mask & bit).map(([, token]) => token).join('');
}

function runsSnag(command) {
    try {
        return GLib.path_get_basename(GLib.shell_parse_argv(command)[1][0]) === 'snag';
    } catch {
        return false;
    }
}

/**
 * Runs Snag's custom shortcut while a Shell menu, app folder or the screenshot UI holds input,
 * then hands that input to the first overlay window of a Snag process the shortcut launches. A
 * press in the Activities Overview, which Shell runs itself, likewise leaves the Overview for that
 * window.
 */
export class PopupShortcuts {
    /**
     * @param {object} shell - Clutter, Meta and Shell namespaces, Main, global, the PopupMenuBase
     *   and AppFolderDialog classes, the session bus and an optional settings backend
     */
    constructor(shell) {
        this._shell = shell;
        this._observed = null;
        this._pending = null;
        const {Clutter, Main, Shell} = shell;
        const {NORMAL, OVERVIEW, ALL, LOGIN_SCREEN} = Shell.ActionMode;
        // The Settings Daemon registers custom shortcuts with one of these modes. Shell filters
        // the first in popups but runs the second, used for shortcuts enabled on the lock screen.
        // It runs both in the Overview.
        this._launcherModes = NORMAL | OVERVIEW;
        this._lockScreenModes = (ALL & ~LOGIN_SCREEN) >>> 0;
        // Mutter reports the binding of each key press here before Shell filters or runs it.
        this._signal = GObject.signal_lookup('filter-keybinding', Shell.WM);
        this._hook = GObject.signal_add_emission_hook(this._signal, 0, (_hint, [, binding]) => {
            const event = Clutter.get_current_event();
            this._observed = event?.type() === Clutter.EventType.KEY_PRESS ? {
                mask: binding.get_mask(),
                keycode: event.get_key_code(),
                time: event.get_time_us(),
            } : null;
            // A Snag shortcut enabled on the lock screen still runs in popups, and either kind runs
            // in the Overview, so only watch for the overlay its launch maps.
            const observed = this._observed;
            const overview = Main.actionMode === OVERVIEW;
            const press = observed && (this._snagPress(observed, event, this._lockScreenModes) ??
                (overview ? this._snagPress(observed, event, this._launcherModes) : null));
            if (press)
                this._arm(press);
            return true;
        });
        this._filter = Clutter.Event.add_filter(null, event => this._filterEvent(event));
    }

    destroy() {
        this._shell.Clutter.Event.remove_filter(this._filter);
        GObject.signal_remove_emission_hook(this._signal, this._hook);
        this._clearPending();
    }

    _filterEvent(event) {
        const {Clutter, global} = this._shell;
        if (event.type() !== Clutter.EventType.KEY_PRESS)
            return Clutter.EVENT_PROPAGATE;
        const observed = this._observed;
        this._observed = null;
        // A press observed above only gets here when Shell filtered its binding.
        if (observed?.keycode !== event.get_key_code() || observed.time !== event.get_time_us())
            return Clutter.EVENT_PROPAGATE;
        const press = this._snagPress(observed, event, this._launcherModes);
        if (!press)
            return Clutter.EVENT_PROPAGATE;
        // Watch for the launch before the Settings Daemon can report it.
        this._arm(press);
        global.display.emit('accelerator-activated', press.action, event.get_source_device(),
            event.get_time());
        return Clutter.EVENT_STOP;
    }

    /**
     * What holds input and the Settings Daemon action of a press of Snag's shortcut whose action
     * Shell allows in the given modes, or null.
     */
    _snagPress({keycode, mask}, event, modes) {
        const {Clutter, Main, Meta, global} = this._shell;
        // Only popups and the Overview qualify, and the lock screen keeps GNOME's own handling.
        if (Main.sessionMode.isLocked || event.get_flags() & Clutter.EventFlags.FLAG_REPEATED)
            return null;
        const input = this._input(modes);
        const action = global.display.get_keybinding_action(keycode, mask);
        const {shellDBusService} = Main;
        const sender = shellDBusService._grabbedAccelerators.get(action);
        const daemonOwner = shellDBusService._senderChecker._allowlistMap.get(daemon);
        const allowed = Main.wm._allowedKeybindings[Meta.external_binding_name_for_action(action)];
        if (!input || !sender || sender !== daemonOwner || allowed >>> 0 !== modes)
            return null;
        const candidates = this._candidates(modes === this._lockScreenModes);
        const owner = this._owner(candidates, keycode, mask);
        return owner?.snag ? {...input, sender, action} : null;
    }

    /**
     * The modal record holding input, to watch until the overlay maps, and the popups to dismiss
     * then: in popup mode the popups from _popups and the top one's record, and in the Overview its
     * own record and none. Null in any other mode.
     */
    _input(modes) {
        const {Main, Shell} = this._shell;
        const {POPUP, OVERVIEW} = Shell.ActionMode;
        if (Main.actionMode === OVERVIEW) {
            // The Overview's grab set this mode, so its record is on top.
            const record = Main.modalActorFocusStack.at(-1);
            return record ? {record, popups: []} : null;
        }
        const popups = Main.actionMode === POPUP ? this._popups(modes) : null;
        return popups && {record: popups[0].record, popups};
    }

    /**
     * The popups holding input, from the top of the modal stack down to the one opened outside
     * popup mode, each with its dismisser. Null when one can't be dismissed or Shell wouldn't
     * allow the shortcut once they close, such as over a system dialog.
     */
    _popups(modes) {
        const {Main, Shell} = this._shell;
        const stack = Main.modalActorFocusStack;
        const popups = [];
        for (let i = stack.length - 1; i >= 0; i--) {
            const record = stack[i];
            const dismiss = this._dismisser(record.actor);
            if (!dismiss)
                return null;
            popups.push({record, dismiss});
            // Closing them returns to the mode saved below, or to the normal mode once no grab
            // is left.
            if (record.actionMode !== Shell.ActionMode.POPUP)
                return i === 0 || record.actionMode & modes ? popups : null;
        }
        return null;
    }

    _dismisser(actor) {
        const {Main, PopupMenuBase, AppFolderDialog} = this._shell;
        if (!actor)
            return null;
        if (actor === Main.screenshotUI)
            return () => actor.close(true);
        if (actor instanceof AppFolderDialog)
            return () => actor.popdown();
        const menu = actor._delegate;
        return menu instanceof PopupMenuBase && menu.actor === actor &&
            typeof menu.close === 'function' ? () => menu.close() : null;
    }

    _settings(schema, path = null) {
        return Gio.Settings.new_full(Gio.SettingsSchemaSource.get_default().lookup(schema, true),
            this._shell.settingsBackend ?? null, path);
    }

    /**
     * The Settings Daemon bindings registered with one set of custom shortcut modes: those for
     * the desktop and Overview only, or the custom shortcuts enabled on the lock screen.
     */
    _candidates(lockScreen) {
        const settings = this._settings(mediaKeys);
        const candidates = lockScreen ? [] : launcherKeys.flatMap(id => [id, `${id}-static`]
            .filter(key => settings.settings_schema.has_key(key))
            .flatMap(key => settings.get_strv(key))
            .map(accelerator => ({id, accelerator, snag: false})));
        for (const path of settings.get_strv('custom-keybindings')) {
            const custom = this._settings(`${mediaKeys}.custom-keybinding`, path);
            if (custom.get_boolean('enable-in-lockscreen') === lockScreen) {
                candidates.push({
                    id: path,
                    accelerator: custom.get_string('binding'),
                    snag: runsSnag(custom.get_string('command')),
                });
            }
        }
        // The daemon registers neither empty nor disabled bindings.
        return candidates.filter(({accelerator}) => accelerator && accelerator !== 'disabled');
    }

    /** The only candidate whose chord Mutter resolves to the pressed key, or null when unclear. */
    _owner(candidates, keycode, mask) {
        if (mask & ~tokenMask)
            return null;
        // Mutter reads a keycode from 0x and at least two hex digits.
        const key = `0x${keycode.toString(16).padStart(2, '0')}`;
        const unresolved = new Set(candidates);
        const owners = new Set();
        for (const probeMask of probes) {
            const lookup = mask | probeMask;
            // A usable probe only adds modifiers, is free on this key, and Mutter's lookup keeps
            // its modifiers.
            if (!unresolved.size || probeMask & mask ||
                !this._resolves(tokens(lookup) + key, keycode, lookup))
                continue;
            const probe = tokens(probeMask);
            for (const candidate of unresolved) {
                const modifiers = candidate.accelerator.match(/^(?:<[^>]*>)*/)[0];
                let resolves = this._resolves(probe + modifiers + key, keycode, lookup);
                if (resolves)
                    resolves = this._resolves(probe + candidate.accelerator, keycode, lookup);
                if (resolves === null)
                    continue;
                unresolved.delete(candidate);
                if (resolves)
                    owners.add(candidate.id);
            }
        }
        if (unresolved.size || owners.size !== 1)
            return null;
        const [id] = owners;
        return candidates.find(candidate => candidate.id === id);
    }

    /** Whether a temporary grab of the accelerator holds the key, or null when grabbing fails. */
    _resolves(accelerator, keycode, mask) {
        const {Meta, global: {display}} = this._shell;
        const action = display.grab_accelerator(accelerator, Meta.KeyBindingFlags.CUSTOM_TRIGGER);
        if (action === Meta.KeyBindingAction.NONE)
            return null;
        try {
            return display.get_keybinding_action(keycode, mask) === action;
        } finally {
            display.ungrab_accelerator(action);
        }
    }

    /**
     * Collects the processes the Settings Daemon launches from now on, until one of them maps a
     * Snag overlay or the popup or Overview closes. Another press in the same popup or Overview
     * keeps collecting.
     */
    _arm({record, popups, sender}) {
        const {bus, global} = this._shell;
        if (this._pending?.record === record && this._pending.sender === sender)
            return;
        this._clearPending();
        const pending = this._pending = {record, popups, sender, pids: new Set()};
        pending.launch = bus.signal_subscribe(sender, 'org.gtk.gio.DesktopAppInfo', 'Launched',
            '/org/gtk/gio/DesktopAppInfo', null, Gio.DBusSignalFlags.NONE,
            (_bus, _sender, _path, _interface, _signal, parameters) =>
                pending.pids.add(parameters.get_child_value(2).get_int64()));
        pending.map = global.window_manager.connect('map', (_wm, actor) => this._onMap(actor));
    }

    _onMap(actor) {
        const {Main} = this._shell;
        const {record, popups, pids} = this._pending;
        const window = actor.meta_window;
        const stack = Main.modalActorFocusStack;
        const open = stack.includes(record);
        if (open && !(pids.has(window.get_pid()) && this._isOverlay(window)))
            return;
        this._clearPending();
        // Another popup on top keeps its input.
        if (!open || Main.sessionMode.isLocked || stack.at(-1) !== record)
            return;
        // Close every popup that held input at the press, so Shell leaves popup mode. One that
        // closed along with the popup above it is skipped.
        for (const {record: popup, dismiss} of popups) {
            if (stack.at(-1) === popup)
                dismiss();
        }
        // Activating the window also hides the Overview.
        Main.activateWindow(window);
    }

    _isOverlay(window) {
        const {Meta} = this._shell;
        return window.get_client_type() === Meta.WindowClientType.WAYLAND &&
            window.get_wm_class() === overlayName && window.get_title() === overlayName;
    }

    _clearPending() {
        const pending = this._pending;
        if (!pending)
            return;
        this._pending = null;
        this._shell.bus.signal_unsubscribe(pending.launch);
        this._shell.global.window_manager.disconnect(pending.map);
    }
}
