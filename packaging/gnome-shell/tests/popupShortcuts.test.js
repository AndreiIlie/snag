// Headless regressions for popupShortcuts.js. From the repository root, run:
//     gjs -m packaging/gnome-shell/tests/popupShortcuts.test.js
// The fakes follow GNOME Shell 50.1: Mutter's keybinding filter runs before the extension's
// Clutter filter, and Shell filters a binding unless its registered modes include the action mode.
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import System from 'system';

import {PopupShortcuts} from '../snag-window-bounds@andreiilie.github.io/popupShortcuts.js';

const mediaKeys = 'org.gnome.settings-daemon.plugins.media-keys';
const customRoot = '/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings';
const daemonName = 'org.gnome.SettingsDaemon.MediaKeys';
const daemonOwner = ':1.20';
const schemas = Gio.SettingsSchemaSource.get_default();
if (!schemas?.lookup(mediaKeys, true)) {
    printerr(`The ${mediaKeys} schema from GNOME Settings Daemon is required.`);
    System.exit(1);
}

const [SHIFT, LOCK, CONTROL, MOD1, MOD2, MOD3, MOD4, MOD5] =
    [0x1, 0x2, 0x4, 0x8, 0x10, 0x20, 0x40, 0x80];
const ActionMode = {
    NONE: 0, NORMAL: 1, OVERVIEW: 2, LOCK_SCREEN: 4, UNLOCK_SCREEN: 8, LOGIN_SCREEN: 16,
    SYSTEM_MODAL: 32, POPUP: 128, ALL: -1,
};
const launcher = ActionMode.NORMAL | ActionMode.OVERVIEW;
const power =
    launcher | ActionMode.LOCK_SCREEN | ActionMode.UNLOCK_SCREEN | ActionMode.LOGIN_SCREEN;
// Shell stores registered modes as unsigned D-Bus values.
const lockscreen = (0xffffffff & ~ActionMode.LOGIN_SCREEN) >>> 0;
const tokenMasks = {
    shift: SHIFT, shft: SHIFT, control: CONTROL, ctrl: CONTROL, ctl: CONTROL, primary: CONTROL,
    alt: MOD1, mod1: MOD1, meta: MOD1, mod2: MOD2, mod3: MOD3, mod4: MOD4, super: MOD4, hyper: 0,
    mod5: MOD5,
};

// Key codes for each layout. A second key produces F9, as on some keyboards.
const us = {
    s: [39], x: [53], t: [28], Print: [107], Delete: [119], F1: [67], F9: [75, 199], Escape: [9],
    XF86Tools: [191], XF86Mail: [171], XF86Explorer: [160], XF86WLAN: [254], XF86UWB: [247],
    XF86RFKill: [255], XF86Search: [233], XF86Bluetooth: [253], XF86AudioMedia: [242],
    XF86Calculator: [156], XF86WWW: [166], XF86Battery: [252], XF86Suspend: [221], XF86Sleep: [158],
    XF86PowerOff: [124],
};
const dvorak = {...us, s: [47], x: [56], t: [45]};
// Mutter resolves Latin shortcuts on a non-Latin layout through a US layout.
const russian = {latin: false, Print: [107], Escape: [9], F9: [75, 199]};

// GNOME 50.1 Settings Daemon defaults that Shell filters in popups, plus some that it allows.
const defaultBindings = [
    ['XF86Tools', launcher], ['XF86Mail', launcher], ['XF86Suspend', power],
    ['XF86Hibernate', power], ['XF86Explorer', launcher], ['XF86WLAN', launcher],
    ['XF86UWB', launcher], ['XF86RFKill', launcher],
    ['XF86Search', launcher], ['<Super>F1', launcher], ['XF86Bluetooth', launcher],
    ['XF86AudioMedia', launcher], ['XF86Calculator', launcher], ['<Primary><Alt>t', launcher],
    ['XF86WWW', launcher], ['<Control><Alt>Delete', launcher], ['XF86Battery', launcher],
    ['XF86Sleep', power], ['XF86PowerOff', power], ['XF86AudioRepeat', 0xffffffff],
    ['<Alt><Super>s', 0xffffffff], ['<Super>l', (0xffffffff & ~ActionMode.UNLOCK_SCREEN) >>> 0],
];

const FakeWM = GObject.registerClass({
    Signals: {
        'filter-keybinding': {
            param_types: [GObject.TYPE_JSOBJECT],
            return_type: GObject.TYPE_BOOLEAN,
            accumulator: GObject.AccumulatorType.TRUE_HANDLED,
        },
        'map': {param_types: [GObject.TYPE_JSOBJECT]},
    },
}, class FakeWM extends GObject.Object {});

function tokensFor(mask) {
    return [[SHIFT, '<Shift>'], [CONTROL, '<Control>'], [MOD1, '<Alt>'], [MOD3, '<Mod3>'],
        [MOD4, '<Super>'], [MOD5, '<Mod5>']]
        .filter(([bit]) => mask & bit).map(([, token]) => token).join('');
}

/** Mutter's accelerator grabs and lookups on the current keymap. */
class FakeDisplay {
    constructor() {
        this.layout = us;
        // Caps Lock, Num Lock and the keymap's Scroll Lock modifier.
        this.ignored = LOCK | MOD2;
        this.index = new Map();
        this.grabs = new Map();
        this.nextAction = 200;
        this.activations = [];
        // Runs while Shell forwards an activation, like a launch reported at once.
        this.onActivate = null;
    }

    _parse(accelerator) {
        let mask = 0;
        let rest = accelerator;
        for (let token; (token = rest.match(/^<([^>]*)>/)); rest = rest.slice(token[0].length))
            mask |= tokenMasks[token[1].toLowerCase()] ?? 0;
        if (rest.length >= 4 && rest.startsWith('0x'))
            return {mask, keycode: parseInt(rest, 16)};
        return /^\w+$/.test(rest) ? {mask, keysym: rest} : null;
    }

    _keycodes(combo) {
        if (combo.keycode)
            return [combo.keycode];
        const fallback = this.layout.latin === false ? us[combo.keysym] : null;
        return this.layout[combo.keysym] ?? fallback ?? [];
    }

    _index(action) {
        const grab = this.grabs.get(action);
        grab.keycodes = this._keycodes(grab.combo);
        const keys = grab.keycodes.map(keycode => `${grab.combo.mask}/${keycode}`);
        if (!keys.length || keys.some(key => this.index.has(key)))
            return false;
        for (const key of keys)
            this.index.set(key, action);
        return true;
    }

    grab_accelerator(accelerator, flags) {
        const combo = this._parse(accelerator);
        if (!combo)
            return 0;
        const action = this.nextAction++;
        this.grabs.set(action, {combo, flags});
        if (this._index(action))
            return action;
        this.grabs.delete(action);
        return 0;
    }

    ungrab_accelerator(action) {
        for (const [key, value] of this.index) {
            if (value === action)
                this.index.delete(key);
        }
        return this.grabs.delete(action);
    }

    get_keybinding_action(keycode, mask) {
        return this.index.get(`${mask & 0xff & ~this.ignored}/${keycode}`) ?? 0;
    }

    binding(action) {
        const {mask} = this.grabs.get(action).combo;
        return {get_name: () => `external-grab-${action}`, get_mask: () => mask};
    }

    setLayout(layout) {
        this.layout = layout;
        this.index.clear();
        for (const action of this.grabs.keys())
            this._index(action);
    }

    emit(signal, action, device, time) {
        this.activations.push({signal, action, device, time});
        this.onActivate?.(action);
    }
}

class FakeBus {
    constructor() {
        this.subscriptions = new Map();
        this.nextId = 1;
    }

    signal_subscribe(sender, iface, member, path, _arg0, _flags, callback) {
        this.subscriptions.set(this.nextId, {sender, iface, member, path, callback});
        return this.nextId++;
    }

    signal_unsubscribe(id) {
        this.subscriptions.delete(id);
    }

    launched(sender, pid) {
        const parameters = new GLib.Variant('(aysxasa{sv})', [[], '', pid, [], {}]);
        for (const {callback, ...match} of [...this.subscriptions.values()]) {
            if (match.sender === sender && match.iface === 'org.gtk.gio.DesktopAppInfo' &&
                match.member === 'Launched' && match.path === '/org/gtk/gio/DesktopAppInfo')
                callback(this, sender, match.path, match.iface, match.member, parameters);
        }
    }
}

/** Shell's PopupMenuBase, which both PopupMenu and the Quick Settings submenus extend. */
class FakeMenuBase {
    constructor() {
        this.actor = {_delegate: this};
        this.closed = 0;
    }

    close() {
        this.closed++;
        this.session.close(this.actor);
    }
}

class FakeFolder {
    constructor() {
        this.poppedDown = 0;
    }
}

/** A GNOME Shell session with the Settings Daemon's grabs and the extension's dependencies. */
class Session {
    constructor() {
        this.backend = Gio.memory_settings_backend_new();
        this.settings = Gio.Settings.new_full(schemas.lookup(mediaKeys, true), this.backend, null);
        this.display = new FakeDisplay();
        this.wm = new FakeWM();
        this.bus = new FakeBus();
        this.time = 1000000;
        this.device = {name: 'keyboard'};
        this.filters = new Map();
        this.currentEvent = null;
        this.activated = [];
        const session = this;
        this.Main = {
            actionMode: ActionMode.NORMAL,
            sessionMode: {isLocked: false},
            modalActorFocusStack: [],
            shellDBusService: {
                _grabbedAccelerators: new Map(),
                _senderChecker: {_allowlistMap: new Map([[daemonName, daemonOwner]])},
            },
            wm: {_allowedKeybindings: {}},
            screenshotUI: {closed: [], close(instantly) {
                this.closed.push(instantly);
                session.close(this);
            }},
            activateWindow: window => this.activated.push(window),
        };
        // Shell's filter: a binding runs only in its registered action modes.
        this.wm.connect('filter-keybinding', (_wm, binding) =>
            !(this.Main.wm._allowedKeybindings[binding.get_name()] & this.Main.actionMode));
        this.Clutter = {
            EventType: {KEY_PRESS: 1, KEY_RELEASE: 2},
            EventFlags: {FLAG_REPEATED: 1 << 2},
            EVENT_PROPAGATE: false,
            EVENT_STOP: true,
            get_current_event: () => this.currentEvent,
            Event: {
                add_filter: (_stage, filter) => {
                    const id = this.filters.size + 1;
                    this.filters.set(id, filter);
                    return id;
                },
                remove_filter: id => this.filters.delete(id),
            },
        };
        this.FakeMenu = class extends FakeMenuBase {
            session = session;
        };
        // A Quick Settings submenu, which is no PopupMenu.
        this.FakeSubmenu = class extends FakeMenuBase {
            session = session;
        };
        this.FakeFolder = class extends FakeFolder {
            popdown() {
                this.poppedDown++;
                session.close(this);
            }
        };
    }

    customSettings(path) {
        const schema = schemas.lookup(`${mediaKeys}.custom-keybinding`, true);
        return Gio.Settings.new_full(schema, this.backend, path);
    }

    custom(id, binding, command = 'snag', lockscreenEnabled = false) {
        const path = `${customRoot}/${id}/`;
        const custom = this.customSettings(path);
        custom.set_string('name', id);
        custom.set_string('binding', binding);
        custom.set_string('command', command);
        custom.set_boolean('enable-in-lockscreen', lockscreenEnabled);
        const paths = this.settings.get_strv('custom-keybindings');
        if (!paths.includes(path))
            this.settings.set_strv('custom-keybindings', [...paths, path]);
        return path;
    }

    register(accelerator, modes, owner = daemonOwner) {
        const action = this.display.grab_accelerator(accelerator, 0);
        if (action) {
            this.Main.shellDBusService._grabbedAccelerators.set(action, owner);
            this.Main.wm._allowedKeybindings[`external-grab-${action}`] = modes;
        }
        return action;
    }

    unregister(action) {
        this.display.ungrab_accelerator(action);
        this.Main.shellDBusService._grabbedAccelerators.delete(action);
    }

    /** Registers the default bindings, then the custom shortcuts, as the Settings Daemon does. */
    startDaemon() {
        for (const [accelerator, modes] of defaultBindings)
            this.register(accelerator, modes);
        const actions = {};
        for (const path of this.settings.get_strv('custom-keybindings')) {
            const custom = this.customSettings(path);
            const binding = custom.get_string('binding');
            const modes = custom.get_boolean('enable-in-lockscreen') ? lockscreen : launcher;
            if (binding)
                actions[path] = this.register(binding, modes);
        }
        return actions;
    }

    enable() {
        this.shortcuts = new PopupShortcuts({
            Clutter: this.Clutter,
            Meta: {
                KeyBindingFlags: {CUSTOM_TRIGGER: 1 << 6},
                KeyBindingAction: {NONE: 0},
                WindowClientType: {WAYLAND: 0, X11: 1},
                external_binding_name_for_action: action => `external-grab-${action}`,
            },
            Shell: {ActionMode, WM: FakeWM},
            Main: this.Main,
            global: {display: this.display, window_manager: this.wm},
            PopupMenuBase: FakeMenuBase,
            AppFolderDialog: this.FakeFolder,
            bus: this.bus,
            settingsBackend: this.backend,
        });
        return this;
    }

    /** A grab in another mode, such as the Overview's or a system dialog's. */
    grab(mode) {
        const {Main} = this;
        const actor = {};
        Main.modalActorFocusStack.push({actor, grab: {}, actionMode: Main.actionMode});
        Main.actionMode = mode;
        return actor;
    }

    open(actor) {
        this.Main.modalActorFocusStack.push({actor, grab: {}, actionMode: this.Main.actionMode});
        this.Main.actionMode = ActionMode.POPUP;
        return actor;
    }

    openMenu() {
        return this.open(new this.FakeMenu().actor)._delegate;
    }

    close(actor) {
        const stack = this.Main.modalActorFocusStack;
        const index = stack.findIndex(record => record.actor === actor);
        if (index < 0)
            return;
        if (index === stack.length - 1)
            this.Main.actionMode = stack[index].actionMode;
        stack.splice(index, 1);
        // Shell returns to the normal mode once no grab is left.
        if (!stack.length)
            this.Main.actionMode = ActionMode.NORMAL;
    }

    _event(type, keycode, state, flags = 0) {
        const time = this.time++;
        return {
            type: () => type,
            get_key_code: () => keycode,
            get_state: () => state,
            get_flags: () => flags,
            get_time: () => Math.floor(time / 1000),
            get_time_us: () => time,
            get_source_device: () => this.device,
        };
    }

    /** One key press and release through Mutter's keybindings, then the later Clutter filters. */
    press(key, state = 0, {repeat = false, releaseState = state} = {}) {
        const keycode = typeof key === 'number' ? key : this.display._keycodes({keysym: key})[0];
        const flags = repeat ? this.Clutter.EventFlags.FLAG_REPEATED : 0;
        const result = this._deliver(this._event(1, keycode, state, flags));
        this._deliver(this._event(2, keycode, releaseState));
        return result;
    }

    _deliver(event) {
        this.currentEvent = event;
        try {
            const {display} = this;
            const action = display.get_keybinding_action(event.get_key_code(), event.get_state());
            if (action && !this.wm.emit('filter-keybinding', display.binding(action))) {
                if (event.type() === 1)
                    display.emit('accelerator-activated', action, this.device, event.get_time());
                return 'native';
            }
            for (const filter of this.filters.values()) {
                if (filter(event, null))
                    return 'stopped';
            }
            return 'propagated';
        } finally {
            this.currentEvent = null;
        }
    }

    /** Maps a window, by default one of Snag's overlay windows. */
    map(pid, {name = 'snag', title = 'snag', client = 0} = {}) {
        const window = {
            pid,
            get_pid: () => pid,
            get_wm_class: () => name,
            get_title: () => title,
            get_client_type: () => client,
        };
        this.wm.emit('map', {meta_window: window});
        return window;
    }

    get mapHandlers() {
        return GObject.signal_handler_find(this.wm, {signalId: 'map'}) ? 1 : 0;
    }
}

const tests = [];
function test(name, body) {
    tests.push([name, body]);
}

function assertEqual(actual, expected, message) {
    const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
    if (a !== e)
        throw new Error(`${message}: expected ${e}, got ${a}`);
}

function activations(session) {
    return session.display.activations.map(({action}) => action);
}

test('Print captures over a menu once alongside GNOME default bindings', () => {
    const session = new Session();
    const path = session.custom('custom0', 'Print', 'snag --accept-on-select');
    session.settings.set_strv('calculator', ['disabled']);
    const actions = session.startDaemon();
    session.enable().openMenu();
    assertEqual(session.press('Print'), 'stopped', 'press');
    assertEqual(activations(session), [actions[path]], 'one activation for the press and release');
    assertEqual(session.display.activations[0].device, session.device, 'source device');
});

test('the first press works when the shortcut was registered before enable or unlock', () => {
    const session = new Session();
    const path = session.custom('custom0', '<Shift><Super>s');
    const actions = session.startDaemon();
    session.enable().openMenu();
    assertEqual(session.press('s', SHIFT | MOD4), 'stopped', 'first press after enable');
    session.shortcuts.destroy();
    session.enable();
    assertEqual(session.press('s', SHIFT | MOD4), 'stopped', 'first press after enable again');
    assertEqual(activations(session), [actions[path], actions[path]], 'activations');
});

test('layout changes move the shortcut with its key', () => {
    const session = new Session();
    const path = session.custom('custom0', '<Shift><Super>s');
    const actions = session.startDaemon();
    session.enable().openMenu();
    session.display.setLayout(dvorak);
    assertEqual(session.press(39, SHIFT | MOD4), 'propagated', 'the old key position');
    assertEqual(session.press(47, SHIFT | MOD4), 'stopped', 'the Dvorak S key');
    session.display.setLayout(russian);
    assertEqual(session.press(39, SHIFT | MOD4), 'stopped', 'the Latin S key on a Russian layout');
    assertEqual(activations(session), [actions[path], actions[path]], 'activations');
});

test('lock modifiers are ignored and extra modifiers do not match', () => {
    const session = new Session();
    session.custom('custom0', '<Shift><Super>s');
    session.startDaemon();
    session.enable().openMenu();
    assertEqual(session.press('s', SHIFT | MOD4 | LOCK | MOD2), 'stopped', 'Caps and Num Lock');
    assertEqual(session.press('s', SHIFT | MOD4 | CONTROL), 'propagated', 'extra Control');
    assertEqual(session.display.activations.length, 1, 'activations');
});

test('rebinding the shortcut moves the popup trigger', () => {
    const session = new Session();
    const path = session.custom('custom0', '<Shift><Super>s');
    const actions = session.startDaemon();
    session.enable().openMenu();
    session.custom('custom0', '<Shift><Super>x');
    session.unregister(actions[path]);
    const rebound = session.register('<Shift><Super>x', launcher);
    assertEqual(session.press('s', SHIFT | MOD4), 'propagated', 'old shortcut');
    assertEqual(session.press('x', SHIFT | MOD4), 'stopped', 'new shortcut');
    assertEqual(activations(session), [rebound], 'activations');
});

test('another shortcut on the same keys leaves the press to GNOME', () => {
    const session = new Session();
    session.custom('custom0', '<Shift><Super>s');
    session.custom('custom1', '<Shift><Super>s', 'gnome-terminal');
    const actions = session.startDaemon();
    assertEqual(actions[`${customRoot}/custom1/`], 0, 'the second registration fails');
    session.enable().openMenu();
    assertEqual(session.press('s', SHIFT | MOD4), 'propagated', 'custom conflict');

    const builtIn = new Session();
    builtIn.custom('custom0', '<Primary><Alt>t');
    builtIn.startDaemon();
    builtIn.enable().openMenu();
    assertEqual(builtIn.press('t', CONTROL | MOD1), 'propagated', 'built-in terminal conflict');

    const staticKey = new Session();
    staticKey.custom('custom0', 'XF86Calculator');
    staticKey.startDaemon();
    staticKey.enable().openMenu();
    assertEqual(staticKey.press('XF86Calculator'), 'propagated', 'static calculator conflict');
    assertEqual([session, builtIn, staticKey].flatMap(activations), [], 'activations');
});

test('shortcuts registered for other action modes do not compete', () => {
    const session = new Session();
    const path = session.custom('custom0', '<Shift><Super>s');
    session.custom('custom1', '<Shift><Super>s', 'gnome-terminal', true);
    const actions = session.startDaemon();
    session.enable().openMenu();
    assertEqual(session.press('s', SHIFT | MOD4), 'stopped', 'lock screen shortcut, same keys');
    assertEqual(activations(session), [actions[path]], 'activations');
});

test('power keys stay with GNOME even when Snag shares them', () => {
    const session = new Session();
    session.custom('custom0', 'XF86Sleep');
    session.startDaemon();
    session.enable().openMenu();
    assertEqual(session.press('XF86Sleep'), 'propagated', 'suspend key');
    assertEqual(session.display.activations, [], 'activations');
});

test('an unresolvable competitor with the same modifiers leaves the press to GNOME', () => {
    const session = new Session();
    session.custom('custom0', '<Shift><Super>s');
    session.custom('custom1', '<Shift><Super>odiaeresis', 'gnome-terminal');
    session.startDaemon();
    session.enable().openMenu();
    assertEqual(session.press('s', SHIFT | MOD4), 'propagated', 'unresolved competitor');

    const other = new Session();
    other.custom('custom0', '<Shift><Super>s');
    other.custom('custom1', '<Super>odiaeresis', 'gnome-terminal');
    other.startDaemon();
    other.enable().openMenu();
    assertEqual(other.press('s', SHIFT | MOD4), 'stopped', 'a competitor with other modifiers');
});

test('an occupied probe mask is retried with another', () => {
    const session = new Session();
    session.custom('custom0', '<Control>F9');
    session.startDaemon();
    // Another application holds the second F9 key under the first probe mask.
    session.display.grab_accelerator(`${tokensFor(CONTROL | MOD3)}0xc7`, 0);
    session.enable().openMenu();
    assertEqual(session.press(75, CONTROL), 'stopped', 'retried probe');

    const occupied = new Session();
    occupied.custom('custom0', '<Control>F9');
    occupied.startDaemon();
    for (const rare of [MOD3, MOD5, MOD3 | MOD5, 0]) {
        for (const extra of [0, SHIFT, CONTROL, MOD1, MOD4])
            occupied.display.grab_accelerator(`${tokensFor(CONTROL | rare | extra)}0xc7`, 0);
    }
    occupied.enable().openMenu();
    assertEqual(occupied.press(75, CONTROL), 'propagated', 'every probe mask occupied');
    assertEqual(occupied.display.activations, [], 'activations');
});

test('a probe never repeats a modifier of the press', () => {
    const session = new Session();
    const path = session.custom('custom0', '<Shift><Super>s');
    session.custom('custom1', '<Super>s', 'gnome-terminal');
    const actions = session.startDaemon();
    // The other shortcut can't be probed with the rare modifiers alone.
    for (const rare of [MOD3, MOD5, MOD3 | MOD5])
        session.display.grab_accelerator(`${tokensFor(MOD4 | rare)}0x27`, 0);
    session.enable().openMenu();
    assertEqual(session.press('s', SHIFT | MOD4), 'stopped', 'press');
    assertEqual(activations(session), [actions[path]], 'activations');
});

test('a probe modifier that Mutter ignores is skipped', () => {
    const session = new Session();
    const path = session.custom('custom0', '<Shift><Super>s');
    const actions = session.startDaemon();
    // Some keymaps put Scroll Lock on Mod3, which Mutter's lookups then ignore.
    session.display.ignored |= MOD3;
    session.enable().openMenu();
    assertEqual(session.press('s', SHIFT | MOD4), 'stopped', 'press');
    assertEqual(activations(session), [actions[path]], 'activations');
});

test('a chord holding Mod3 and Mod5 is probed with another modifier', () => {
    const session = new Session();
    const path = session.custom('custom0', '<Mod3><Mod5>s');
    const actions = session.startDaemon();
    session.enable().openMenu();
    assertEqual(session.press('s', MOD3 | MOD5), 'stopped', 'Shift probe');
    // Another application holds the key under the Shift probe.
    session.display.grab_accelerator(`${tokensFor(SHIFT | MOD3 | MOD5)}0x27`, 0);
    assertEqual(session.press('s', MOD3 | MOD5), 'stopped', 'Control probe');
    assertEqual(activations(session), [actions[path], actions[path]], 'activations');

    const shared = new Session();
    shared.custom('custom0', '<Mod3><Mod5>s');
    shared.custom('custom1', '<Mod3><Mod5>s', 'gnome-terminal');
    shared.startDaemon();
    shared.enable().openMenu();
    assertEqual(shared.press('s', MOD3 | MOD5), 'propagated', 'another shortcut, same keys');
    assertEqual(shared.display.activations, [], 'no activation');
});

test('an earlier press of the same key does not identify a later one', () => {
    const session = new Session();
    session.custom('custom0', '<Shift><Super>s');
    session.startDaemon();
    session.enable();
    // Releasing the modifiers first leaves Mutter's observation of this key unused.
    assertEqual(session.press('s', SHIFT | MOD4, {releaseState: 0}), 'native', 'desktop press');
    session.openMenu();
    assertEqual(session.press('s'), 'propagated', 'plain S in the menu');
    assertEqual(session.display.activations.length, 1, 'activations');
});

test('shortcuts on the desktop keep their native handling', () => {
    const session = new Session();
    const path = session.custom('custom0', '<Shift><Super>s');
    const lockscreenPath = session.custom('custom1', '<Shift><Super>x', 'snag', true);
    const actions = session.startDaemon();
    session.enable();
    assertEqual(session.press('s', SHIFT | MOD4), 'native', 'normal mode');
    assertEqual(session.press('x', SHIFT | MOD4), 'native', 'enabled on the lock screen');
    assertEqual(activations(session), [actions[path], actions[lockscreenPath]], 'activations');
    assertEqual(session.bus.subscriptions.size + session.mapHandlers, 0, 'no handoff');
});

test('a press in the Overview runs natively and hands it to the first overlay', () => {
    const session = new Session();
    const path = session.custom('custom0', '<Shift><Super>s');
    const actions = session.startDaemon();
    session.enable().grab(ActionMode.OVERVIEW);
    assertEqual(session.press('s', SHIFT | MOD4), 'native', 'press');
    assertEqual(activations(session), [actions[path]], 'one native activation');
    session.bus.launched(daemonOwner, 190);
    const overlay = session.map(190);
    session.map(190);
    assertEqual(session.activated, [overlay], 'handoff to the first overlay');
    assertEqual(session.bus.subscriptions.size + session.mapHandlers, 0, 'handoff finished');
});

test('other windows, launches and senders never leave the Overview', () => {
    const session = new Session();
    session.custom('custom0', '<Shift><Super>s');
    session.startDaemon();
    session.enable().grab(ActionMode.OVERVIEW);
    session.press('s', SHIFT | MOD4);
    session.map(0);
    session.bus.launched(':1.99', 191);
    session.map(191);
    session.bus.launched(daemonOwner, 192);
    session.map(193);
    session.map(192, {name: 'org.gnome.Terminal', title: 'Terminal'});
    session.map(192, {client: 1});
    assertEqual(session.activated.length, 0, 'no handoff to other windows');
    const overlay = session.map(192);
    assertEqual(session.activated, [overlay], 'handoff to the overlay');
});

test('closing the Overview before the overlay maps drops the handoff', () => {
    const session = new Session();
    session.custom('custom0', '<Shift><Super>s');
    session.startDaemon();
    const overview = session.enable().grab(ActionMode.OVERVIEW);
    session.press('s', SHIFT | MOD4);
    session.bus.launched(daemonOwner, 200);
    session.close(overview);
    session.map(200);
    assertEqual(session.activated.length, 0, 'no activation');
    assertEqual(session.bus.subscriptions.size + session.mapHandlers, 0, 'handoff dropped');
});

test('a menu opened over the Overview after the press keeps its input', () => {
    const session = new Session();
    session.custom('custom0', '<Shift><Super>s');
    session.startDaemon();
    session.enable().grab(ActionMode.OVERVIEW);
    session.press('s', SHIFT | MOD4);
    session.bus.launched(daemonOwner, 210);
    const menu = session.openMenu();
    session.map(210);
    assertEqual([menu.closed, session.activated.length], [0, 0], 'menu untouched');
    assertEqual(session.bus.subscriptions.size + session.mapHandlers, 0, 'handoff dropped');
});

test('other or ambiguous shortcuts in the Overview arm nothing', () => {
    const session = new Session();
    session.register('<Shift><Super>s', launcher, ':1.99');
    session.custom('custom0', '<Shift><Super>s');
    session.custom('custom1', '<Shift><Super>x', 'gnome-terminal');
    session.custom('custom2', '<Control>F9', 'sh -c snag');
    session.startDaemon();
    session.enable().grab(ActionMode.OVERVIEW);
    assertEqual(session.press('s', SHIFT | MOD4), 'native', 'another registrant');
    assertEqual(session.press('x', SHIFT | MOD4), 'native', 'another command');
    assertEqual(session.press('F9', CONTROL), 'native', 'Snag through a shell');

    const ambiguous = new Session();
    ambiguous.custom('custom0', '<Shift><Super>s');
    ambiguous.custom('custom1', '<Shift><Super>odiaeresis', 'gnome-terminal');
    ambiguous.startDaemon();
    ambiguous.enable().grab(ActionMode.OVERVIEW);
    assertEqual(ambiguous.press('s', SHIFT | MOD4), 'native', 'unresolved competitor');
    const handlers = [session, ambiguous].map(each => each.bus.subscriptions.size +
        each.mapHandlers);
    assertEqual(handlers, [0, 0], 'no handoff');
});

test('a Snag shortcut enabled on the lock screen also leaves the Overview', () => {
    const session = new Session();
    const path = session.custom('custom0', '<Shift><Super>s', 'snag', true);
    const actions = session.startDaemon();
    session.enable().grab(ActionMode.OVERVIEW);
    session.display.onActivate = () => session.bus.launched(daemonOwner, 220);
    assertEqual(session.press('s', SHIFT | MOD4), 'native', 'press');
    assertEqual(activations(session), [actions[path]], 'one native activation');
    const overlay = session.map(220);
    assertEqual(session.activated, [overlay], 'handoff');
});

test('autorepeat presses stay with GNOME', () => {
    const session = new Session();
    session.custom('custom0', '<Shift><Super>s');
    session.startDaemon();
    session.enable().openMenu();
    assertEqual(session.press('s', SHIFT | MOD4, {repeat: true}), 'propagated', 'repeat');
    assertEqual(session.display.activations, [], 'activations');
});

test('unrelated shortcuts and other registrants stay with GNOME', () => {
    const session = new Session();
    // Another application grabbed Snag's keys before the Settings Daemon.
    session.register('<Shift><Super>s', launcher, ':1.99');
    session.custom('custom0', '<Shift><Super>s');
    session.custom('custom1', '<Shift><Super>x', 'gnome-terminal');
    session.custom('custom2', '<Control>F9', 'sh -c snag');
    session.startDaemon();
    session.enable().openMenu();
    assertEqual(session.press('s', SHIFT | MOD4), 'propagated', 'another registrant');
    assertEqual(session.press('x', SHIFT | MOD4), 'propagated', 'another command');
    assertEqual(session.press('F9', CONTROL), 'propagated', 'Snag through a shell');
    assertEqual(session.press('Escape'), 'propagated', 'a key without a binding');
    assertEqual(session.display.activations, [], 'activations');
});

test('commands that run Snag directly qualify', () => {
    const session = new Session();
    session.custom('custom0', '<Shift><Super>s', '/usr/bin/snag --accept-on-select --delay 500');
    session.startDaemon();
    session.enable().openMenu();
    assertEqual(session.press('s', SHIFT | MOD4), 'stopped', 'absolute path with arguments');
});

test('the first Snag window takes input from the menu', () => {
    const session = new Session();
    session.custom('custom0', '<Shift><Super>s');
    session.startDaemon();
    session.enable();
    const menu = session.openMenu();
    session.press('s', SHIFT | MOD4);
    session.map(0);
    session.bus.launched(':1.99', 7);
    session.map(7);
    session.bus.launched(daemonOwner, 4242);
    session.map(1111);
    assertEqual([menu.closed, session.activated.length], [0, 0], 'other launches and windows');
    const first = session.map(4242);
    session.map(4242);
    assertEqual([menu.closed, session.activated], [1, [first]], 'handoff to the first window');
    assertEqual(session.Main.modalActorFocusStack.length, 0, 'menu input released');
    assertEqual(session.bus.subscriptions.size + session.mapHandlers, 0, 'handoff finished');
});

test('a launch reported during dispatch is not missed', () => {
    const session = new Session();
    session.custom('custom0', '<Shift><Super>s');
    session.startDaemon();
    session.enable();
    const menu = session.openMenu();
    session.display.onActivate = () => session.bus.launched(daemonOwner, 70);
    assertEqual(session.press('s', SHIFT | MOD4), 'stopped', 'press');
    const overlay = session.map(70);
    assertEqual([menu.closed, session.activated], [1, [overlay]], 'handoff');
});

test('other launches by the Settings Daemon never take the menu input', () => {
    const session = new Session();
    session.custom('custom0', '<Shift><Super>s');
    session.startDaemon();
    session.enable();
    const menu = session.openMenu();
    session.press('s', SHIFT | MOD4);
    // Launches for other shortcuts arrive before and after Snag's own.
    for (const pid of [80, 81, 82])
        session.bus.launched(daemonOwner, pid);
    session.map(80, {name: 'org.gnome.Terminal', title: 'Terminal'});
    session.map(82, {name: 'org.gnome.Calculator', title: 'Calculator'});
    session.map(83);
    session.map(81, {client: 1});
    session.map(81, {title: 'Snag preferences'});
    assertEqual([menu.closed, session.activated.length], [0, 0], 'no handoff to other windows');
    const overlay = session.map(81);
    assertEqual([menu.closed, session.activated], [1, [overlay]], 'handoff to the overlay');
    assertEqual(session.bus.subscriptions.size + session.mapHandlers, 0, 'handoff finished');
});

test('a second press in the same menu keeps the first launch', () => {
    const session = new Session();
    const path = session.custom('custom0', '<Shift><Super>s');
    const actions = session.startDaemon();
    session.enable();
    const menu = session.openMenu();
    session.press('s', SHIFT | MOD4);
    session.bus.launched(daemonOwner, 90);
    session.press('s', SHIFT | MOD4);
    session.bus.launched(daemonOwner, 91);
    const overlay = session.map(90);
    session.map(91);
    assertEqual(activations(session), [actions[path], actions[path]], 'two launches');
    assertEqual([menu.closed, session.activated], [1, [overlay]], 'the first overlay');
});

test('a launch without an overlay leaves no handoff behind', () => {
    // A missing executable reports no launch, and a full screen capture maps no window.
    for (const launch of [null, 100]) {
        const session = new Session();
        session.custom('custom0', '<Shift><Super>s');
        session.startDaemon();
        session.enable();
        const menu = session.openMenu();
        session.press('s', SHIFT | MOD4);
        if (launch)
            session.bus.launched(daemonOwner, launch);
        session.bus.launched(daemonOwner, 101);
        session.map(101, {name: 'org.gnome.Terminal', title: 'Terminal'});
        assertEqual([menu.closed, session.activated.length], [0, 0], 'an unrelated app');
        menu.close();
        session.map(102, {name: 'org.gnome.Nautilus', title: 'Files'});
        assertEqual(session.bus.subscriptions.size + session.mapHandlers, 0, 'handoff dropped');
        session.bus.launched(daemonOwner, 103);
        session.map(103);
        assertEqual(session.activated.length, 0, 'a later overlay');
    }
});

test('a Snag shortcut enabled on the lock screen runs once and hands over the menu', () => {
    const session = new Session();
    const path = session.custom('custom0', '<Shift><Super>s', 'snag', true);
    session.custom('custom1', '<Shift><Super>x', 'gnome-terminal', true);
    const actions = session.startDaemon();
    session.enable();
    const menu = session.openMenu();
    assertEqual(session.press('x', SHIFT | MOD4), 'native', 'another command');
    assertEqual(session.bus.subscriptions.size + session.mapHandlers, 0, 'no handoff for it');
    // A desktop-only binding that later takes the same keys is not registered for them.
    session.settings.set_strv('help', ['<Shift><Super>s']);
    session.display.onActivate = () => session.bus.launched(daemonOwner, 110);
    assertEqual(session.press('s', SHIFT | MOD4), 'native', 'GNOME runs it in the menu');
    const lockscreenActions = [actions[`${customRoot}/custom1/`], actions[path]];
    assertEqual(activations(session), lockscreenActions, 'one launch each');
    const overlay = session.map(110);
    assertEqual([menu.closed, session.activated], [1, [overlay]], 'handoff');
});

test('the lock screen keeps GNOME handling', () => {
    const session = new Session();
    session.custom('custom0', '<Shift><Super>s');
    const path = session.custom('custom1', '<Shift><Super>x', 'snag', true);
    const actions = session.startDaemon();
    session.enable();
    session.Main.sessionMode.isLocked = true;
    session.Main.actionMode = ActionMode.LOCK_SCREEN;
    const menu = session.openMenu();
    assertEqual(session.press('s', SHIFT | MOD4), 'propagated', 'desktop shortcut');
    assertEqual(session.press('x', SHIFT | MOD4), 'native', 'lock screen shortcut');
    assertEqual(activations(session), [actions[path]], 'only the native launch');
    assertEqual(session.bus.subscriptions.size + session.mapHandlers, 0, 'no handoff');

    const locking = new Session();
    locking.custom('custom0', '<Shift><Super>s');
    locking.startDaemon();
    locking.enable();
    const open = locking.openMenu();
    locking.press('s', SHIFT | MOD4);
    locking.bus.launched(daemonOwner, 120);
    locking.Main.sessionMode.isLocked = true;
    locking.map(120);
    assertEqual([menu.closed, open.closed, locking.activated.length], [0, 0, 0], 'no handoff');
});

test('app folders pop down and the screenshot UI closes instantly', () => {
    const session = new Session();
    session.custom('custom0', '<Shift><Super>s');
    session.startDaemon();
    session.enable();
    const folder = session.open(new session.FakeFolder());
    session.press('s', SHIFT | MOD4);
    session.bus.launched(daemonOwner, 10);
    session.map(10);
    session.open(session.Main.screenshotUI);
    session.press('s', SHIFT | MOD4);
    session.bus.launched(daemonOwner, 11);
    session.map(11);
    assertEqual([folder.poppedDown, session.Main.screenshotUI.closed], [1, [true]], 'dismissed');
    assertEqual(session.activated.map(window => window.pid), [10, 11], 'activated');
});

test('a replacement popup keeps its input', () => {
    const session = new Session();
    session.custom('custom0', '<Shift><Super>s');
    session.startDaemon();
    session.enable();
    const first = session.openMenu();
    session.press('s', SHIFT | MOD4);
    session.bus.launched(daemonOwner, 20);
    session.close(first.actor);
    const replacement = session.openMenu();
    session.map(20);
    assertEqual([replacement.closed, session.activated.length], [0, 0], 'replacement untouched');
    assertEqual(session.bus.subscriptions.size + session.mapHandlers, 0, 'handoff dropped');

    const nested = new Session();
    nested.custom('custom0', '<Shift><Super>s');
    nested.startDaemon();
    nested.enable();
    const below = nested.openMenu();
    nested.press('s', SHIFT | MOD4);
    nested.bus.launched(daemonOwner, 21);
    const above = nested.openMenu();
    nested.map(21);
    assertEqual([below.closed, above.closed, nested.activated.length], [0, 0, 0], 'popup on top');
});

test('a submenu over its parent menu closes with it for the overlay', () => {
    const session = new Session();
    session.custom('custom0', '<Shift><Super>s');
    session.startDaemon();
    session.enable();
    const parent = session.openMenu();
    const submenu = session.open(new session.FakeSubmenu().actor)._delegate;
    assertEqual(session.press('s', SHIFT | MOD4), 'stopped', 'press in the submenu');
    session.bus.launched(daemonOwner, 130);
    const overlay = session.map(130);
    assertEqual([submenu.closed, parent.closed, session.activated], [1, 1, [overlay]],
        'both closed');
    const {modalActorFocusStack, actionMode} = session.Main;
    assertEqual([modalActorFocusStack.length, actionMode], [0, ActionMode.NORMAL],
        'input released');
});

test('a menu over an app folder closes with the folder for the overlay', () => {
    const session = new Session();
    session.custom('custom0', '<Shift><Super>s');
    session.startDaemon();
    session.enable();
    session.grab(ActionMode.OVERVIEW);
    const folder = session.open(new session.FakeFolder());
    const menu = session.openMenu();
    assertEqual(session.press('s', SHIFT | MOD4), 'stopped', 'press in the menu');
    session.bus.launched(daemonOwner, 140);
    session.map(140);
    assertEqual([menu.closed, folder.poppedDown, session.activated.length], [1, 1, 1],
        'both closed');
    const {modalActorFocusStack, actionMode} = session.Main;
    assertEqual([modalActorFocusStack.length, actionMode], [1, ActionMode.OVERVIEW],
        'input back with the Overview');
});

test('popups opened while Shell starts up close for the overlay', () => {
    const session = new Session();
    session.custom('custom0', '<Shift><Super>s');
    session.startDaemon();
    session.enable();
    // Shell has no mode until startup completes, and the normal one once popups close.
    session.Main.actionMode = ActionMode.NONE;
    const parent = session.openMenu();
    const submenu = session.open(new session.FakeSubmenu().actor)._delegate;
    assertEqual(session.press('s', SHIFT | MOD4), 'stopped', 'press in the submenu');
    session.bus.launched(daemonOwner, 180);
    session.map(180);
    assertEqual([submenu.closed, parent.closed, session.activated.length], [1, 1, 1],
        'both closed');
    assertEqual(session.Main.actionMode, ActionMode.NORMAL, 'normal mode');
});

test('a menu over a popup the extension cannot dismiss stays with GNOME', () => {
    const session = new Session();
    session.custom('custom0', '<Shift><Super>s');
    session.startDaemon();
    session.enable();
    session.open({});
    session.openMenu();
    assertEqual(session.press('s', SHIFT | MOD4), 'propagated', 'press');
    assertEqual(session.display.activations, [], 'activations');
});

test('a menu over a system dialog keeps shortcuts GNOME blocks over the dialog', () => {
    const session = new Session();
    session.custom('custom0', '<Shift><Super>s');
    const path = session.custom('custom1', '<Shift><Super>x', 'snag', true);
    const actions = session.startDaemon();
    session.enable();
    // A system dialog holds input in its own mode, and a menu opens from it.
    session.grab(ActionMode.SYSTEM_MODAL);
    const menu = session.openMenu();
    assertEqual(session.press('s', SHIFT | MOD4), 'propagated', 'desktop shortcut');
    session.display.onActivate = () => session.bus.launched(daemonOwner, 160);
    assertEqual(session.press('x', SHIFT | MOD4), 'native', 'shortcut enabled on the lock screen');
    assertEqual(activations(session), [actions[path]], 'only the native launch');
    session.map(160);
    assertEqual([menu.closed, session.activated.length], [1, 1], 'menu closed');
    assertEqual(session.Main.modalActorFocusStack.length, 1, 'the dialog keeps its grab');
});

test('a popup that closes along with the one above it is skipped', () => {
    const session = new Session();
    session.custom('custom0', '<Shift><Super>s');
    session.startDaemon();
    session.enable();
    const folder = session.open(new session.FakeFolder());
    const parent = session.openMenu();
    const submenu = session.open(new session.FakeSubmenu().actor)._delegate;
    // Closing this submenu also closes its parent menu.
    submenu.close = () => {
        submenu.closed++;
        session.close(submenu.actor);
        session.close(parent.actor);
    };
    session.press('s', SHIFT | MOD4);
    session.bus.launched(daemonOwner, 170);
    session.map(170);
    const closed = [submenu.closed, parent.closed, folder.poppedDown];
    assertEqual(closed, [1, 0, 1], 'each popup closed once');
    assertEqual(session.Main.modalActorFocusStack.length, 0, 'input released');
});

test('closing the submenu before the overlay maps leaves its parent open', () => {
    const session = new Session();
    session.custom('custom0', '<Shift><Super>s');
    session.startDaemon();
    session.enable();
    const parent = session.openMenu();
    const submenu = session.open(new session.FakeSubmenu().actor)._delegate;
    session.press('s', SHIFT | MOD4);
    session.bus.launched(daemonOwner, 150);
    submenu.close();
    session.map(150);
    assertEqual([parent.closed, session.activated.length], [0, 0], 'parent untouched');
    assertEqual(session.Main.modalActorFocusStack.length, 1, 'parent keeps its input');
    assertEqual(session.bus.subscriptions.size + session.mapHandlers, 0, 'handoff dropped');
});

test('popups the extension cannot dismiss stay with GNOME', () => {
    const session = new Session();
    session.custom('custom0', '<Shift><Super>s');
    session.startDaemon();
    session.enable();
    session.open({});
    assertEqual(session.press('s', SHIFT | MOD4), 'propagated', 'unknown popup');

    const other = new Session();
    other.custom('custom0', '<Shift><Super>s');
    other.startDaemon();
    other.enable();
    const closeless = new other.FakeSubmenu();
    closeless.close = undefined;
    other.open(closeless.actor);
    assertEqual(other.press('s', SHIFT | MOD4), 'propagated', 'a menu without close');
    assertEqual(session.display.activations, [], 'activations');
});

test('disable removes the filter, hook and pending handoff', () => {
    const session = new Session();
    session.custom('custom0', '<Shift><Super>s');
    session.startDaemon();
    session.enable();
    const menu = session.openMenu();
    session.press('s', SHIFT | MOD4);
    session.shortcuts.destroy();
    const handlers = [session.filters.size, session.bus.subscriptions.size, session.mapHandlers];
    assertEqual(handlers, [0, 0, 0], 'handlers');
    session.bus.launched(daemonOwner, 30);
    session.map(30);
    // Releasing the modifiers first keeps any observation of the press.
    assertEqual(session.press('s', SHIFT | MOD4, {releaseState: 0}), 'propagated', 'later press');
    assertEqual(session.shortcuts._observed, null, 'no observation after disable');
    const after = [menu.closed, session.activated.length, session.display.activations.length];
    assertEqual(after, [0, 0, 1], 'no handoff after disable');
});

test('disable removes a pending Overview handoff', () => {
    const session = new Session();
    session.custom('custom0', '<Shift><Super>s');
    session.startDaemon();
    session.enable().grab(ActionMode.OVERVIEW);
    session.press('s', SHIFT | MOD4);
    session.shortcuts.destroy();
    assertEqual(session.bus.subscriptions.size + session.mapHandlers, 0, 'handlers');
    session.bus.launched(daemonOwner, 230);
    session.map(230);
    assertEqual(session.activated.length, 0, 'no handoff after disable');
});

let failed = 0;
for (const [name, body] of tests) {
    try {
        body();
        print(`ok - ${name}`);
    } catch (error) {
        failed++;
        print(`not ok - ${name}\n${error.stack ? `${error.message}\n${error.stack}` : error}`);
    }
}
print(`${tests.length - failed} of ${tests.length} passed`);
System.exit(failed ? 1 : 0);
