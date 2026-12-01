import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';

const mediaKeys = 'org.gnome.settings-daemon.plugins.media-keys';
const daemon = 'org.gnome.SettingsDaemon.MediaKeys';

// Settings Daemon 50 registers these keys like custom shortcuts, for the desktop and Overview only.
const launcherKeys = [
    'logout', 'reboot', 'shutdown', 'help', 'terminal', 'home', 'media', 'calculator', 'search',
    'email', 'control-center', 'www', 'battery-status', 'rfkill', 'rfkill-bluetooth',
];

// Temporary probe grabs add one of these rarely used modifier sets, with Mutter's fixed masks.
const probes = [];
for (const [extra, extraMask] of [['', 0], ['<Shift>', 0x1], ['<Control>', 0x4], ['<Alt>', 0x8]]) {
    for (const [rare, rareMask] of [['<Mod3>', 0x20], ['<Mod5>', 0x80], ['<Mod3><Mod5>', 0xa0]])
        probes.push([rare + extra, rareMask | extraMask]);
}
// Mutter ignores Lock and Mod2, so an effective mask only holds these modifiers.
const maskTokens = [[0x1, '<Shift>'], [0x4, '<Control>'], [0x8, '<Mod1>'], [0x20, '<Mod3>'],
    [0x40, '<Mod4>'], [0x80, '<Mod5>']];
const tokenMask = maskTokens.reduce((mask, [bit]) => mask | bit, 0);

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
 * then hands that input to the first overlay window Snag maps.
 */
export class PopupShortcuts {
    /**
     * @param {object} shell - Clutter, Meta and Shell namespaces, Main, global, the PopupMenu and
     *   AppFolderDialog classes, the session bus and an optional settings backend
     */
    constructor(shell) {
        this._shell = shell;
        this._observed = null;
        this._pending = null;
        const {Clutter, Shell} = shell;
        // Mutter reports the binding of each key press here before Shell filters it.
        this._signal = GObject.signal_lookup('filter-keybinding', Shell.WM);
        this._hook = GObject.signal_add_emission_hook(this._signal, 0, (_hint, [, binding]) => {
            const event = Clutter.get_current_event();
            this._observed = event?.type() === Clutter.EventType.KEY_PRESS ? {
                mask: binding.get_mask(),
                keycode: event.get_key_code(),
                time: event.get_time_us(),
            } : null;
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
        const {Clutter, Main, Meta, Shell, global} = this._shell;
        if (event.type() !== Clutter.EventType.KEY_PRESS)
            return Clutter.EVENT_PROPAGATE;
        const observed = this._observed;
        this._observed = null;
        if (observed?.keycode !== event.get_key_code() || observed.time !== event.get_time_us() ||
            event.get_flags() & Clutter.EventFlags.FLAG_REPEATED ||
            Main.actionMode !== Shell.ActionMode.POPUP)
            return Clutter.EVENT_PROPAGATE;

        const record = Main.modalActorFocusStack.at(-1);
        const dismiss = this._dismisser(record?.actor);
        const action = global.display.get_keybinding_action(observed.keycode, observed.mask);
        const {shellDBusService} = Main;
        const sender = shellDBusService._grabbedAccelerators.get(action);
        const daemonOwner = shellDBusService._senderChecker._allowlistMap.get(daemon);
        // Only bindings registered like custom shortcuts are left out of Shell's popups.
        const modes = Main.wm._allowedKeybindings[Meta.external_binding_name_for_action(action)];
        const {NORMAL, OVERVIEW} = Shell.ActionMode;
        if (!dismiss || !sender || sender !== daemonOwner || modes !== (NORMAL | OVERVIEW))
            return Clutter.EVENT_PROPAGATE;

        const owner = this._owner(this._candidates(), observed.keycode, observed.mask);
        if (!owner?.snag)
            return Clutter.EVENT_PROPAGATE;
        global.display.emit('accelerator-activated', action, event.get_source_device(),
            event.get_time());
        this._await(record, dismiss, sender);
        return Clutter.EVENT_STOP;
    }

    _dismisser(actor) {
        const {Main, PopupMenu, AppFolderDialog} = this._shell;
        if (!actor)
            return null;
        if (actor === Main.screenshotUI)
            return () => actor.close(true);
        if (actor instanceof AppFolderDialog)
            return () => actor.popdown();
        const menu = actor._delegate;
        return menu instanceof PopupMenu && menu.actor === actor ? () => menu.close() : null;
    }

    _settings(schema, path = null) {
        return Gio.Settings.new_full(Gio.SettingsSchemaSource.get_default().lookup(schema, true),
            this._shell.settingsBackend ?? null, path);
    }

    /** The Settings Daemon bindings registered for the desktop and Overview only. */
    _candidates() {
        const settings = this._settings(mediaKeys);
        const candidates = launcherKeys.flatMap(id => [id, `${id}-static`]
            .filter(key => settings.settings_schema.has_key(key))
            .flatMap(key => settings.get_strv(key))
            .map(accelerator => ({id, accelerator, snag: false})));
        for (const path of settings.get_strv('custom-keybindings')) {
            const custom = this._settings(`${mediaKeys}.custom-keybinding`, path);
            // A shortcut enabled on the lock screen is registered for popups as well.
            if (!custom.get_boolean('enable-in-lockscreen')) {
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
        for (const [probe, probeMask] of probes) {
            const lookup = mask | probeMask;
            // A usable probe is free on this key, and Mutter's lookup keeps its modifiers.
            if (!unresolved.size || probeMask & mask ||
                !this._resolves(tokens(lookup) + key, keycode, lookup))
                continue;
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

    _await(record, dismiss, sender) {
        const {bus, global} = this._shell;
        this._clearPending();
        const pending = this._pending = {record, dismiss, pid: 0};
        pending.launch = bus.signal_subscribe(sender, 'org.gtk.gio.DesktopAppInfo', 'Launched',
            '/org/gtk/gio/DesktopAppInfo', null, Gio.DBusSignalFlags.NONE,
            (_bus, _sender, _path, _interface, _signal, parameters) => {
                bus.signal_unsubscribe(pending.launch);
                pending.launch = 0;
                pending.pid = parameters.get_child_value(2).get_int64();
            });
        pending.map = global.window_manager.connect('map', (_wm, actor) => this._onMap(actor));
    }

    _onMap(actor) {
        const {Main} = this._shell;
        const {record, dismiss, pid} = this._pending;
        const window = actor.meta_window;
        const open = Main.modalActorFocusStack.includes(record);
        if (open && (!pid || window.get_pid() !== pid))
            return;
        this._clearPending();
        // Another popup on top keeps its input.
        if (open && Main.modalActorFocusStack.at(-1) === record) {
            dismiss();
            Main.activateWindow(window);
        }
    }

    _clearPending() {
        const pending = this._pending;
        if (!pending)
            return;
        this._pending = null;
        if (pending.launch)
            this._shell.bus.signal_unsubscribe(pending.launch);
        this._shell.global.window_manager.disconnect(pending.map);
    }
}
