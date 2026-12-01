import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import {AppFolderDialog} from 'resource:///org/gnome/shell/ui/appDisplay.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import {PopupMenuBase} from 'resource:///org/gnome/shell/ui/popupMenu.js';

import {PopupShortcuts} from './popupShortcuts.js';

const windowBounds = `<node>
    <interface name="io.github.andreiilie.Snag.WindowBounds">
        <method name="GetWindowRects">
            <arg name="rectangles" type="a(iiii)" direction="out"/>
        </method>
    </interface>
</node>`;

const applicationTypes = new Set([
    Meta.WindowType.NORMAL, Meta.WindowType.DIALOG,
    Meta.WindowType.MODAL_DIALOG, Meta.WindowType.UTILITY,
]);

export default class WindowBoundsExtension extends Extension {
    enable() {
        this._service = Gio.DBusExportedObject.wrapJSObject(windowBounds, this);
        this._service.export(Gio.DBus.session, '/io/github/andreiilie/Snag/WindowBounds');
        this._popupShortcuts = new PopupShortcuts({
            Clutter, Meta, Shell, Main, global, PopupMenuBase, AppFolderDialog,
            bus: Gio.DBus.session,
        });
    }

    disable() {
        this._popupShortcuts.destroy();
        this._popupShortcuts = null;
        this._service.unexport();
        this._service = null;
    }

    GetWindowRects() {
        if (Main.overview.visible)
            return [];

        const workspace = global.workspace_manager.get_active_workspace();
        const windows = workspace.list_windows().filter(window =>
            applicationTypes.has(window.get_window_type()) &&
            window.showing_on_its_workspace() && window.get_compositor_private()?.is_mapped());
        return global.display.sort_windows_by_stacking(windows).map(window => {
            const {x, y, width, height} = window.get_frame_rect();
            return [x, y, width, height];
        });
    }
}
