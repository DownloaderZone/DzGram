"""Telegram TL constructors for the schema embedded in the native client."""
from __future__ import annotations

import base64
import json
import keyword
import sys
from types import ModuleType

from .. import _native

_LIMIT = 1 << 20
_classes = {}


def _attr(name):
    return name + "_" if keyword.iskeyword(name) else name


class TLObject:
    """A schema object. Its repr deliberately omits fields that can contain secrets."""
    __slots__ = ()

    def __init__(__obj, **kwargs):
        for name, _, optional in __obj._fields:
            key = _attr(name)
            if key not in kwargs and not optional:
                raise TypeError(f"missing required argument: {key}")
            setattr(__obj, key, kwargs.pop(key, None))
        if kwargs:
            raise TypeError(f"unexpected argument: {next(iter(kwargs))}")

    def __repr__(self):
        return f"<{self.QUALNAME}>"

    def write(self) -> bytes:
        return _native._tl_write(_encode(self))


def _encode(obj, function=False):
    if not isinstance(obj, TLObject) or (function and not obj._function):
        raise TypeError("expected a raw Telegram function" if function else "expected a TL object")
    remaining = _LIMIT

    def convert(item, kind, depth):
        nonlocal remaining
        if depth > 60 or remaining < 0:
            raise ValueError("TL request exceeds limits")
        if kind.startswith("Vector<"):
            if not isinstance(item, (list, tuple)) or len(item) > 100_000:
                raise ValueError("invalid TL vector")
            remaining -= 8
            return [convert(x, kind[7:-1], depth + 1) for x in item]
        if kind in ("bytes", "int128", "int256", "!X"):
            if kind == "!X":
                if not isinstance(item, TLObject) or not item._function:
                    raise TypeError("expected nested function")
                item = _native._tl_write(json.dumps(convert(item, "", depth + 1)))
            if not isinstance(item, bytes) or len(item) > _LIMIT:
                raise ValueError("expected bounded bytes")
            if kind != "!X":
                remaining -= len(item)
            return base64.b64encode(item).decode("ascii")
        remaining -= 4
        if kind == "string":
            if not isinstance(item, str) or len(item) > _LIMIT:
                raise ValueError("expected bounded string")
            remaining -= len(item.encode())
            return item
        if kind in ("int", "long", "double", "Bool", "true"):
            if kind in ("Bool", "true"):
                if type(item) is not bool:
                    raise TypeError("expected bool")
            elif type(item) is not int and not (kind == "double" and type(item) is float):
                raise TypeError(f"expected {kind}")
            return item
        if not isinstance(item, TLObject) or (kind and item._result != kind):
            raise TypeError(f"expected {kind or 'TL object'}")
        fields = {"_": item._name}
        for name, ty, optional in item._fields:
            val = getattr(item, _attr(name))
            if val is None and optional:
                continue
            fields[name] = convert(val, ty, depth + 1)
        return fields

    value = convert(obj, "", 0)
    if remaining < 0:
        raise ValueError("TL request exceeds limits")
    return json.dumps(value, ensure_ascii=False, allow_nan=False, separators=(",", ":"))


def _decode(data):
    def restore(value, kind):
        if kind.startswith("Vector<"):
            return [restore(x, kind[7:-1]) for x in value]
        if kind in ("bytes", "int128", "int256"):
            return base64.b64decode(value, validate=True)
        return value

    def construct(values):
        cls = _classes[values["_"]]
        # Catch-up updates synthesized by Rust can omit wire-only fields.
        item = cls.__new__(cls)
        for name, ty, _ in cls._fields:
            setattr(item, _attr(name), restore(values[name], ty) if name in values else None)
        return item
    return json.loads(data, object_hook=construct)


def _module(name):
    module = ModuleType(name)
    module.__path__ = []
    sys.modules[name] = module
    return module


types = _module(__name__ + ".types")
functions = _module(__name__ + ".functions")


def _populate():
    section = types
    for line in _native._tl_schema().splitlines():
        if line == "---functions---":
            section = functions
        if " = " not in line or line.startswith(("//", "vector#")):
            continue
        left, result = line.rstrip(";").split(" = ", 1)
        head, *args = left.split()
        name, ident = head.split("#", 1)
        group, _, local = name.rpartition(".")
        module = section
        if group:
            if not hasattr(section, group):
                setattr(section, group, _module(section.__name__ + "." + group))
            module = getattr(section, group)
        fields = []
        for arg in args:
            if arg.startswith("{") or arg.endswith(":#"):
                continue
            field, ty = arg.split(":", 1)
            fields.append((field, ty.split("?")[-1], "?" in ty))
        cls_name = local[0].upper() + local[1:]
        cls = type(cls_name, (TLObject,), {
            "__module__": module.__name__, "__slots__": tuple(_attr(f[0]) for f in fields),
            "_name": name, "_fields": tuple(fields), "_function": section is functions,
            "_result": result, "ID": int(ident, 16), "QUALNAME": module.__name__ + "." + cls_name,
        })
        setattr(module, cls_name, cls)
        _classes[name] = cls


_populate()
__all__ = ["types", "functions", "TLObject"]
