"""Writes src/vectors.mz: messages serialized by the Python protobuf library (4.21) and their JSON.

    protoc -I proto --python_out=OUT proto/*.proto
    PYTHONPATH=OUT python3 vectors.py > src/vectors.mz
"""
import json
import random
import struct

from google.protobuf import json_format
from google.protobuf.descriptor import FieldDescriptor as F

import common_pb2
import old_pb2
import shop_pb2

rng = random.Random(7)

INTS = {
    F.TYPE_INT32: 32, F.TYPE_SINT32: 32, F.TYPE_SFIXED32: 32,
    F.TYPE_INT64: 64, F.TYPE_SINT64: 64, F.TYPE_SFIXED64: 64,
}
UINTS = {F.TYPE_UINT32: 32, F.TYPE_FIXED32: 32, F.TYPE_UINT64: 64, F.TYPE_FIXED64: 64}


def number(bits, signed):
    low = -(1 << (bits - 1)) if signed else 0
    high = (1 << (bits - 1)) - 1 if signed else (1 << bits) - 1
    return rng.choice([0, 1, high, low, -1 if signed else 2, rng.randint(low, high),
                       rng.randint(0, 300)])


def text():
    return "".join(rng.choice(["a", "b", " ", "\"", "\\", "\n", "é", "水", "\U0001F600", "\0"])
                   for _ in range(rng.choice([0, 1, 3, 12])))


def float32(x):
    return struct.unpack("<f", struct.pack("<f", x))[0]


def scalar(field):
    t = field.type
    if t in INTS:
        return number(INTS[t], True)
    if t in UINTS:
        return number(UINTS[t], False)
    if t == F.TYPE_DOUBLE:
        return rng.choice([0.0, -0.0, 1.5, 1e300, -1e-300, float("inf"), float("-inf"),
                           rng.random() * 1000, 0.1])
    if t == F.TYPE_FLOAT:
        return float32(rng.choice([0.0, -0.0, 1.5, 3.4028234663852886e38, 1e-45, float("inf"),
                                   rng.random() * 1000, 0.1, 16777217.0, 1e10]))
    if t == F.TYPE_BOOL:
        return rng.random() < 0.5
    if t == F.TYPE_STRING:
        return text()
    if t == F.TYPE_BYTES:
        return bytes(rng.randrange(256) for _ in range(rng.choice([0, 1, 5, 200])))
    if t == F.TYPE_ENUM:
        return rng.choice(field.enum_type.values).number
    raise AssertionError(t)


def fill(message, depth=0):
    for field in message.DESCRIPTOR.fields:
        if field.type == F.TYPE_GROUP or rng.random() < 0.4:
            continue
        kind = field.message_type
        if kind is not None and kind.GetOptions().map_entry:
            key, value = kind.fields_by_name["key"], kind.fields_by_name["value"]
            for _ in range(rng.randrange(4)):
                k = scalar(key)
                if value.message_type is not None:
                    getattr(message, field.name)[k].SetInParent()
                    if depth < 3:
                        fill(getattr(message, field.name)[k], depth + 1)
                else:
                    getattr(message, field.name)[k] = scalar(value)
        elif field.label == F.LABEL_REPEATED:
            for _ in range(rng.randrange(4)):
                if kind is not None:
                    item = getattr(message, field.name).add()
                    if depth < 3:
                        fill(item, depth + 1)
                else:
                    getattr(message, field.name).append(scalar(field))
        elif kind is not None:
            if depth < 3:
                sub = getattr(message, field.name)
                sub.SetInParent()
                fill(sub, depth + 1)
        else:
            setattr(message, field.name, scalar(field))


def known():
    m = shop_pb2.Known()
    if rng.random() < 0.8:
        m.at.seconds = rng.choice([0, 1, -1, 1700000000, -62135596800, 253402300799])
        m.at.nanos = rng.choice([0, 5, 1000, 500000000, 999999999])
    if rng.random() < 0.8:
        sign = rng.choice([1, -1])
        m.took.seconds = sign * rng.choice([0, 1, 315576000000, 90])
        m.took.nanos = sign * rng.choice([0, 1, 1000000, 999999999])
    if rng.random() < 0.8:
        m.extra.update({"a": 1.5, "b": "x", "c": None, "d": [True, {"e": 2.0}], "": {}})
    if rng.random() < 0.8:
        choice = rng.randrange(5)
        if choice == 0:
            m.anything.null_value = 0
        elif choice == 1:
            m.anything.number_value = 3.25
        elif choice == 2:
            m.anything.string_value = text()
        elif choice == 3:
            m.anything.bool_value = True
        else:
            m.anything.struct_value.update({"k": [1.0, "two"]})
    if rng.random() < 0.5:
        m.list.extend([1.0, "a", None, False])
    if rng.random() < 0.8:
        m.mask.paths.extend(["a", "b_c.d_e", "lines.price"])
    if rng.random() < 0.8:
        if rng.random() < 0.5:
            inner = common_pb2.Money(currency="EUR", units=number(64, True), nanos=5)
        else:
            inner = shop_pb2.Known().took
            inner.seconds = 3
        m.any.Pack(inner)
    if rng.random() < 0.7:
        m.big.value = number(64, True)
    if rng.random() < 0.7:
        m.maybe.value = text()
    if rng.random() < 0.7:
        m.ok.value = rng.random() < 0.5
    if rng.random() < 0.7:
        m.raw.value = b"\x00\xff"
    if rng.random() < 0.7:
        m.ratio.value = 2.5
    for _ in range(rng.randrange(3)):
        m.times.add(seconds=rng.randrange(1 << 32), nanos=rng.randrange(10**9))
    return m


def plain(value):
    """Without the group and the extension of old.Item: pkg/proto keeps both as unknown fields."""
    if isinstance(value, dict):
        return {k: plain(v) for k, v in value.items() if k not in ("extra", "[old.weight]") or "id" not in value}
    if isinstance(value, list):
        return [plain(v) for v in value]
    return value


def vectors(name, make, count):
    print("pub fn %s() -> List[(String, String)] = [" % name)
    for _ in range(count):
        m = make()
        wire = m.SerializeToString(deterministic=True)
        text_form = json.dumps(plain(json_format.MessageToDict(m)), separators=(",", ":"))
        print('  ("%s", %s),' % (wire.hex(), mizan_string(text_form)))
    print("]\n")


def mizan_string(s):
    out = '"'
    for c in s:
        if c in '"\\':
            out += "\\" + c
        elif c == "$":
            out += "\\$"
        elif c < " ":
            raise AssertionError("JSON has no control characters")
        else:
            out += c
    return out + '"'


def filled(cls):
    def make():
        m = cls()
        fill(m)
        return m
    return make


def item():
    m = old_pb2.Item()
    fill(m)
    m.id = number(32, True)
    stack = [m]
    while stack:
        x = stack.pop()
        x.id = number(32, True)
        if x.HasField("next"):
            stack.append(x.next)
    if rng.random() < 0.5:
        m.Extensions[old_pb2.weight] = 12
    if rng.random() < 0.5:
        m.extra.a = 3
    return m


print("// Written by vectors.py from the Python protobuf library. Do not edit.")
print("module vectors\n")
vectors("scalars", filled(shop_pb2.Scalars), 40)
vectors("repeated", filled(shop_pb2.Repeated), 25)
vectors("orders", filled(shop_pb2.Order), 25)
vectors("knowns", known, 30)
vectors("items", item, 20)
