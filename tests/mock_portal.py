#!/usr/bin/env python3
"""A stand-in GlobalShortcuts portal, to test NimbleClips' side of the conversation.

Run it on a private bus so the real desktop isn't touched:
    dbus-run-session -- sh -c 'python3 tests/mock_portal.py & sleep 1; target/release/nimbleclips'
It approves whatever is requested, then "presses" the first shortcut after PRESS_AFTER seconds.
"""
import os
import dbus, dbus.service, dbus.mainloop.glib
from gi.repository import GLib

PATH = "/org/freedesktop/portal/desktop"
SHORTCUTS = "org.freedesktop.portal.GlobalShortcuts"
PRESS_AFTER = int(os.environ.get("PRESS_AFTER", "8"))


class Request(dbus.service.Object):
    @dbus.service.signal("org.freedesktop.portal.Request", signature="ua{sv}")
    def Response(self, code, results):
        pass


class Session(dbus.service.Object):
    @dbus.service.method("org.freedesktop.portal.Session")
    def Close(self):
        print("mock: session closed", flush=True)


class Portal(dbus.service.Object):
    def __init__(self, bus):
        super().__init__(bus, PATH)
        self.bus = bus
        self.keep = []

    def reply(self, sender, options, results):
        owner = sender[1:].replace(".", "_")
        path = f"{PATH}/request/{owner}/{options['handle_token']}"
        request = Request(self.bus, path)
        self.keep.append(request)
        GLib.timeout_add(100, lambda: request.Response(0, results) or False)
        return dbus.ObjectPath(path)

    @dbus.service.method("org.freedesktop.host.portal.Registry", in_signature="sa{sv}")
    def Register(self, app_id, options):
        print("mock: registered", app_id, flush=True)

    @dbus.service.method(SHORTCUTS, in_signature="a{sv}", out_signature="o", sender_keyword="sender")
    def CreateSession(self, options, sender=None):
        owner = sender[1:].replace(".", "_")
        session = f"{PATH}/session/{owner}/{options['session_handle_token']}"
        self.keep.append(Session(self.bus, session))
        return self.reply(sender, options, {"session_handle": session})

    @dbus.service.method(SHORTCUTS, in_signature="oa(sa{sv})sa{sv}", out_signature="o", sender_keyword="sender")
    def BindShortcuts(self, session, shortcuts, parent, options, sender=None):
        assigned = []
        for name, props in shortcuts:
            print("mock: bind", name, str(props.get("preferred_trigger")), flush=True)
            info = {"description": props["description"], "trigger_description": props["preferred_trigger"]}
            assigned.append((name, dbus.Dictionary(info, signature="sv")))

        def press():
            print("mock: pressing", shortcuts[0][0], flush=True)
            self.Activated(session, shortcuts[0][0], 0, {})
            return False

        GLib.timeout_add_seconds(PRESS_AFTER, press)
        result = {"shortcuts": dbus.Array(assigned, signature="(sa{sv})")}
        return self.reply(sender, options, result)

    @dbus.service.signal(SHORTCUTS, signature="osta{sv}")
    def Activated(self, session, shortcut_id, timestamp, options):
        pass


dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
bus = dbus.SessionBus()
name = dbus.service.BusName("org.freedesktop.portal.Desktop", bus)
portal = Portal(bus)
GLib.MainLoop().run()
