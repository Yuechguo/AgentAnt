"""Small, closed JSON vocabulary shared by the offline rollout tools."""

from hashlib import sha256
import json
import os
import re
import stat


class Invalid(ValueError):
    """A constant diagnostic code, never user-supplied text."""


def require(ok, code):
    if not ok:
        raise Invalid(code)


def fields(obj, names):
    expected = names.split() if isinstance(names, str) else names
    require(type(obj) is dict and obj.keys() == set(expected), "missing_or_extra_fields")
    return obj


def rows(value, minimum=1, maximum=100_000):
    require(type(value) is list and minimum <= len(value) <= maximum, "invalid_list")
    return value


def number(value, minimum=0, maximum=2**53 - 1):
    require(type(value) is int and minimum <= value <= maximum, "invalid_integer")
    return value


def choice(value, options):
    require(type(value) is str and value in options, "invalid_choice")
    return value


def code(value, length=32):
    # Opaque pseudonyms; no URL, free text, argument, file path or command field.
    require(type(value) is str and len(value) == length
            and re.fullmatch("[0-9a-f]+", value) and int(value, 16), "invalid_id")
    return value


def sha(value):
    return code(value, 64)


def version(value):
    require(type(value) is str and re.fullmatch(r"[0-9]{1,6}(\.[0-9]{1,6}){1,3}", value),
            "invalid_version")
    return value


def unique(values):
    values = list(values)
    require(len(set(values)) == len(values), "duplicate")
    return values


def ids(values, minimum=1):
    return unique(code(v) for v in rows(values, minimum))


def encoded(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False).encode()


def digest(value):
    return sha256(encoded(value)).hexdigest()


def _object(pairs):
    obj = dict(pairs)
    require(len(obj) == len(pairs), "duplicate_field")
    return obj


def _not_integer(_):
    raise Invalid("non_integer")


def regular(path):
    """Avoid following a final symlink or blocking on a FIFO."""
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    info = os.fstat(fd)
    if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
        os.close(fd)
        raise Invalid("regular_file_required")
    return os.fdopen(fd, "rb")


def read(path):
    with regular(path) as stream:
        data = stream.read(16 * 1024 * 1024 + 1)
    require(len(data) <= 16 * 1024 * 1024, "oversized_json")
    return json.loads(data.decode("utf-8"), object_pairs_hook=_object,
                      parse_float=_not_integer, parse_constant=_not_integer)


def write_new(path, value):
    data = encoded(value) + b"\n"
    require(len(data) <= 16 * 1024 * 1024, "oversized_json")
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "wb") as stream:
        stream.write(data)
        stream.flush()
        os.fsync(stream.fileno())
