#!/usr/bin/env python3
"""Throwaway, in-memory Secret Service (org.freedesktop.secrets) for the
desktop self-test.

Started by self-test.sh *inside* the private D-Bus session, so the app's
production Secret Service code path (keyring -> dbus-secret-service, DH
session encryption) can be exercised without going anywhere near the user's
real KWallet / GNOME Keyring. Nothing is written to disk; it implements just
what a client needs: sessions ("plain" and
"dh-ietf1024-sha256-aes128-cbc-pkcs7"), one always-unlocked "login"
collection aliased "default", item create / search / get / set / delete and
the D-Bus properties clients read.

Requires dbus-python, PyGObject (GLib main loop) and cryptography.
"""

import os
import sys
import time

import dbus
import dbus.mainloop.glib
import dbus.service
from cryptography.hazmat.primitives import hashes, padding
from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes
from cryptography.hazmat.primitives.kdf.hkdf import HKDF
from gi.repository import GLib

BUS_NAME = "org.freedesktop.secrets"
ROOT = "/org/freedesktop/secrets"
SERVICE_IF = "org.freedesktop.Secret.Service"
COLLECTION_IF = "org.freedesktop.Secret.Collection"
ITEM_IF = "org.freedesktop.Secret.Item"
SESSION_IF = "org.freedesktop.Secret.Session"
PROPS_IF = "org.freedesktop.DBus.Properties"
LABEL = "org.freedesktop.Secret.Item.Label"
ATTRIBUTES = "org.freedesktop.Secret.Item.Attributes"
DH_ALGORITHM = "dh-ietf1024-sha256-aes128-cbc-pkcs7"
# RFC 2409 second Oakley group (1024-bit MODP), generator 2.
DH_PRIME = int(
    "FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74020BBEA63B139B22514A08798E3404DD"
    "EF9519B3CD3A431B302B0A6DF25F14374FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7ED"
    "EE386BFB5A899FA5AE9F24117C4B1FE649286651ECE65381FFFFFFFFFFFFFFFF",
    16,
)


class NotSupported(dbus.DBusException):
    _dbus_error_name = "org.freedesktop.DBus.Error.NotSupported"


class NoSuchObject(dbus.DBusException):
    _dbus_error_name = "org.freedesktop.Secret.Error.NoSuchObject"


class PropertiesMixin:
    """org.freedesktop.DBus.Properties over a `props()` dict per interface."""

    def props(self):
        raise NotImplementedError

    @dbus.service.method(PROPS_IF, in_signature="ss", out_signature="v")
    def Get(self, interface, name):
        return self.props().get(str(interface), {})[str(name)]

    @dbus.service.method(PROPS_IF, in_signature="s", out_signature="a{sv}")
    def GetAll(self, interface):
        return dbus.Dictionary(self.props().get(str(interface), {}), signature="sv")

    @dbus.service.method(PROPS_IF, in_signature="ssv")
    def Set(self, interface, name, value):
        self.set_prop(str(interface), str(name), value)

    def set_prop(self, interface, name, value):
        raise NotSupported(f"{interface}.{name} is read-only")


class Session(dbus.service.Object):
    def __init__(self, conn, path, key):
        super().__init__(conn, path)
        self.path, self.key = path, key  # key: AES key (dh) or None (plain)

    def encrypt(self, value):
        if self.key is None:
            return b"", value
        iv = os.urandom(16)
        padder = padding.PKCS7(128).padder()
        data = padder.update(value) + padder.finalize()
        enc = Cipher(algorithms.AES(self.key), modes.CBC(iv)).encryptor()
        return iv, enc.update(data) + enc.finalize()

    def decrypt(self, iv, value):
        if self.key is None:
            return bytes(value)
        dec = Cipher(algorithms.AES(self.key), modes.CBC(bytes(iv))).decryptor()
        data = dec.update(bytes(value)) + dec.finalize()
        unpadder = padding.PKCS7(128).unpadder()
        return unpadder.update(data) + unpadder.finalize()

    @dbus.service.method(SESSION_IF)
    def Close(self):
        self.remove_from_connection()
        SERVICE.sessions.pop(self.path, None)


class Item(PropertiesMixin, dbus.service.Object):
    def __init__(self, conn, path, label, attributes, secret, content_type):
        super().__init__(conn, path)
        self.path = path
        self.label, self.attributes = label, dict(attributes)
        self.secret, self.content_type = secret, content_type
        self.created = self.modified = int(time.time())

    def props(self):
        return {
            ITEM_IF: {
                "Locked": dbus.Boolean(False),
                "Attributes": dbus.Dictionary(self.attributes, signature="ss"),
                "Label": dbus.String(self.label),
                "Created": dbus.UInt64(self.created),
                "Modified": dbus.UInt64(self.modified),
            }
        }

    def set_prop(self, interface, name, value):
        if name == "Label":
            self.label = str(value)
        elif name == "Attributes":
            self.attributes = {str(k): str(v) for k, v in value.items()}
        else:
            super().set_prop(interface, name, value)
        self.modified = int(time.time())

    def secret_for(self, session_path):
        session = SERVICE.sessions.get(str(session_path))
        if session is None:
            raise NoSuchObject("no such session")
        iv, value = session.encrypt(self.secret)
        return dbus.Struct(
            (dbus.ObjectPath(session.path), dbus.ByteArray(iv), dbus.ByteArray(value), dbus.String(self.content_type)),
            signature="oayays",
        )

    @dbus.service.method(ITEM_IF, in_signature="o", out_signature="(oayays)")
    def GetSecret(self, session):
        return self.secret_for(session)

    @dbus.service.method(ITEM_IF, in_signature="(oayays)", byte_arrays=True)
    def SetSecret(self, secret):
        self.secret, self.content_type = SERVICE.decode(secret)
        self.modified = int(time.time())

    @dbus.service.method(ITEM_IF, out_signature="o")
    def Delete(self):
        COLLECTION.items.pop(self.path, None)
        self.remove_from_connection()
        return dbus.ObjectPath("/")


class Collection(PropertiesMixin, dbus.service.Object):
    def __init__(self, conn, path, label):
        super().__init__(conn, path)
        self.conn, self.path, self.label = conn, path, label
        self.items = {}
        self.counter = 0
        self.created = int(time.time())

    def props(self):
        return {
            COLLECTION_IF: {
                "Items": dbus.Array([dbus.ObjectPath(p) for p in self.items], signature="o"),
                "Label": dbus.String(self.label),
                "Locked": dbus.Boolean(False),
                "Created": dbus.UInt64(self.created),
                "Modified": dbus.UInt64(self.created),
            }
        }

    def search(self, attributes):
        want = {str(k): str(v) for k, v in attributes.items()}
        return [p for p, it in self.items.items() if all(it.attributes.get(k) == v for k, v in want.items())]

    @dbus.service.method(COLLECTION_IF, in_signature="a{ss}", out_signature="ao")
    def SearchItems(self, attributes):
        return dbus.Array([dbus.ObjectPath(p) for p in self.search(attributes)], signature="o")

    @dbus.service.method(COLLECTION_IF, in_signature="a{sv}(oayays)b", out_signature="oo", byte_arrays=True)
    def CreateItem(self, properties, secret, replace):
        label = str(properties.get(LABEL, ""))
        attributes = {str(k): str(v) for k, v in properties.get(ATTRIBUTES, {}).items()}
        value, content_type = SERVICE.decode(secret)
        if replace:
            for p, it in self.items.items():
                if it.attributes == attributes:
                    it.label, it.secret, it.content_type = label, value, content_type
                    it.modified = int(time.time())
                    return dbus.ObjectPath(p), dbus.ObjectPath("/")
        self.counter += 1
        path = f"{self.path}/{self.counter}"
        self.items[path] = Item(self.conn, path, label, attributes, value, content_type)
        return dbus.ObjectPath(path), dbus.ObjectPath("/")

    @dbus.service.method(COLLECTION_IF, out_signature="o")
    def Delete(self):
        raise NotSupported("the test collection cannot be deleted")


class Service(PropertiesMixin, dbus.service.Object):
    def __init__(self, conn):
        super().__init__(conn, ROOT)
        self.conn = conn
        self.sessions = {}
        self.counter = 0

    def props(self):
        return {SERVICE_IF: {"Collections": dbus.Array([dbus.ObjectPath(COLLECTION.path)], signature="o")}}

    def decode(self, secret):
        session_path, params, value, content_type = secret
        session = self.sessions.get(str(session_path))
        if session is None:
            raise NoSuchObject("no such session")
        return session.decrypt(params, value), str(content_type)

    @dbus.service.method(SERVICE_IF, in_signature="sv", out_signature="vo", byte_arrays=True)
    def OpenSession(self, algorithm, payload):
        self.counter += 1
        path = f"{ROOT}/session/{self.counter}"
        if algorithm == "plain":
            self.sessions[path] = Session(self.conn, path, None)
            return dbus.String("", variant_level=1), dbus.ObjectPath(path)
        if algorithm != DH_ALGORITHM:
            raise NotSupported(f"algorithm {algorithm} not supported")
        private = int.from_bytes(os.urandom(128), "big")
        public = pow(2, private, DH_PRIME)
        shared = pow(int.from_bytes(bytes(payload), "big"), private, DH_PRIME).to_bytes(128, "big")
        key = HKDF(algorithm=hashes.SHA256(), length=16, salt=None, info=b"").derive(shared)
        self.sessions[path] = Session(self.conn, path, key)
        out = dbus.ByteArray(public.to_bytes((public.bit_length() + 7) // 8, "big"))
        return dbus.ByteArray(out, variant_level=1), dbus.ObjectPath(path)

    @dbus.service.method(SERVICE_IF, in_signature="a{ss}", out_signature="aoao")
    def SearchItems(self, attributes):
        found = dbus.Array([dbus.ObjectPath(p) for p in COLLECTION.search(attributes)], signature="o")
        return found, dbus.Array([], signature="o")

    @dbus.service.method(SERVICE_IF, in_signature="ao", out_signature="aoo")
    def Unlock(self, objects):
        return dbus.Array(objects, signature="o"), dbus.ObjectPath("/")

    @dbus.service.method(SERVICE_IF, in_signature="ao", out_signature="aoo")
    def Lock(self, objects):
        return dbus.Array([], signature="o"), dbus.ObjectPath("/")

    @dbus.service.method(SERVICE_IF, in_signature="aoo", out_signature="a{o(oayays)}")
    def GetSecrets(self, items, session):
        out = {}
        for p in items:
            it = COLLECTION.items.get(str(p))
            if it is not None:
                out[dbus.ObjectPath(p)] = it.secret_for(session)
        return dbus.Dictionary(out, signature="o(oayays)")

    @dbus.service.method(SERVICE_IF, in_signature="s", out_signature="o")
    def ReadAlias(self, name):
        return dbus.ObjectPath(COLLECTION.path if name in ("default", "login") else "/")

    @dbus.service.method(SERVICE_IF, in_signature="so")
    def SetAlias(self, name, collection):
        raise NotSupported("aliases are fixed")

    @dbus.service.method(SERVICE_IF, in_signature="a{sv}s", out_signature="oo")
    def CreateCollection(self, properties, alias):
        return dbus.ObjectPath(COLLECTION.path), dbus.ObjectPath("/")


def main():
    global SERVICE, COLLECTION
    if "DBUS_SESSION_BUS_ADDRESS" not in os.environ:
        sys.exit("mock-secret-service: no session bus")
    dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
    conn = dbus.SessionBus()
    SERVICE = Service(conn)
    COLLECTION = Collection(conn, f"{ROOT}/collection/login", "Login")
    # Claim the name last, once every object exists.
    _name = dbus.service.BusName(BUS_NAME, conn, do_not_queue=True)  # noqa: F841
    print("mock-secret-service: ready", file=sys.stderr, flush=True)
    GLib.MainLoop().run()


SERVICE = None
COLLECTION = None

if __name__ == "__main__":
    main()
