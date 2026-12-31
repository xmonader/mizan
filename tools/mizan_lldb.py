# lldb support for programs built by `mizan build` (docs/debugging.md): prints Mizan values, shows
# only Mizan frames and variables, and steps over the runtime. `mizan debug` loads it.
#
#   (lldb) command script import tools/mizan_lldb.py
#
# Not tested: written against the documented API of lldb, with no lldb to run it.
import re
import struct

import lldb

# The tags of `struct V`, in the order of the enum in runtime.c.
(UNIT, BOOL, INT, FLOAT, DUR, CAP, STR, LIST, TUPLE, MAP, REC, VAR, RANGE, FUNC, ARGS, SCOPE,
 TASK, SEND, RECV, ACTOR, DYN, I8, I16, I32, I64, U8, U16, U32, U64, NET, BYTES, OS) = range(32)
OPAQUE = {FUNC: "<fn>", SCOPE: "<Scope>", TASK: "<Task>", SEND: "<Sender>", RECV: "<Receiver>",
          ACTOR: "<actor>", NET: "<socket>", OS: "<capability>", CAP: "<capability>"}

ITEMS = 100   # of a list or map
TEXT = 200    # characters of a string
DEPTH = 6
# What the generated C has of its own (see mizan_gdb.py).
HIDDEN = re.compile(r"(mz_.*|ret|site|x_.*|for__it.*|iter__\d.*)$")


def field(value, *names):
    for name in names:
        value = value.GetChildMemberWithName(name)
    return value


def at(target, address, type_):
    """The value of type `type_` at `address`."""
    return target.CreateValueFromAddress("v", lldb.SBAddress(address, target), type_)


def obj(value, name):
    target = value.GetTarget()
    return at(target, field(value, "u", "o").GetValueAsUnsigned(), target.FindFirstType(name))


def read(value, address, n):
    error = lldb.SBError()
    data = value.GetProcess().ReadMemory(address, n, error) if n else b""
    if not error.Success() and n:
        raise ValueError("unreadable")
    return data


def cstring(value, pointer):
    error = lldb.SBError()
    s = value.GetProcess().ReadCStringFromMemory(pointer, 1024, error)
    if not error.Success():
        raise ValueError("unreadable")
    return s


def several(count, item):
    parts = [item(i) for i in range(min(count, ITEMS))]
    if count > ITEMS:
        parts.append("... %d more" % (count - ITEMS))
    return ", ".join(parts)


def element(value, address, i, depth):
    """Show the `i`th `V` of the array at `address`."""
    t = value.GetTarget().FindFirstType("V")
    return show(at(value.GetTarget(), address + i * t.GetByteSize(), t), depth)


def show_tagged(value, tag, depth):
    target = value.GetTarget()
    i = field(value, "u", "i").GetValueAsSigned()
    if depth > DEPTH:
        return "..."
    if tag > 255 or tag in (REC, VAR):
        if tag > 255:
            index = tag >> 20 if tag >> 20 else tag >> 8
            table = target.FindFirstGlobalVariable("mz_dtab")
            size = target.GetAddressByteSize()
            error = lldb.SBError()
            address = value.GetProcess().ReadPointerFromMemory(table.GetLoadAddress() + index * size, error)
            d = at(target, address, target.FindFirstType("MzDesc"))
            inner = tag & 0xfffff if tag >> 20 else tag & 255
            fields = [lambda: show_tagged(value, inner, depth + 1)]
        else:
            agg = obj(value, "MzAgg")
            d = field(agg, "d").Dereference()
            base = field(agg, "f").GetLoadAddress()
            fields = [lambda k=k: element(value, base, k, depth + 1) for k in range(field(d, "n").GetValueAsSigned())]
        name = cstring(value, field(d, "name").GetValueAsUnsigned()).rsplit("::", 1)[-1]
        if not fields:
            return name
        ename = field(d, "ename").GetValueAsUnsigned()
        if ename and cstring(value, ename).rsplit("::", 1)[-1] in ("Option", "Result"):
            return "%s(%s)" % (name, fields[0]())
        names = field(d, "fnames").GetValueAsUnsigned()
        error = lldb.SBError()
        size = target.GetAddressByteSize()
        labels = [cstring(value, value.GetProcess().ReadPointerFromMemory(names + k * size, error)) for k in range(len(fields))]
        return "%s(%s)" % (name, ", ".join("%s: %s" % (n, f()) for n, f in zip(labels, fields)))
    if tag == UNIT:
        return "()"
    if tag == BOOL:
        return "true" if i else "false"
    if tag == INT or I8 <= tag <= U32:
        return str(i)
    if tag == U64:
        return str(i % (1 << 64))
    if tag == FLOAT:
        return repr(struct.unpack("d", struct.pack("q", i))[0])
    if tag == DUR:
        return "%ds" % (i // 1000) if i % 1000 == 0 else "%dms" % i
    if tag == STR:
        s = obj(value, "MzStr")
        n = field(s, "len").GetValueAsSigned()
        if n < 0:
            raise ValueError("not a string")
        text = read(value, field(s, "s").GetLoadAddress(), min(n, TEXT)).decode("utf-8", "replace")
        text = text.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n")
        return '"' + text + ('"...' if n > TEXT else '"')
    if tag in (LIST, TUPLE, ARGS):
        vec = obj(value, "MzVec")
        items = field(vec, "a").GetValueAsUnsigned()
        inside = several(field(vec, "len").GetValueAsSigned(), lambda k: element(value, items, k, depth + 1))
        return {LIST: "[%s]", TUPLE: "(%s)", ARGS: "Args(%s)"}[tag] % inside
    if tag == MAP:
        m = obj(value, "MzMap")
        leaves = field(m, "t")
        slot = leaves.GetType().GetPointeeType()
        parts = []
        for n in range(field(m, "nl").GetValueAsSigned()):
            entry = at(target, leaves.GetValueAsUnsigned() + n * slot.GetByteSize(), slot)
            leaf = field(entry, "l").Dereference()
            a, cap = field(leaf, "a").GetLoadAddress(), field(leaf, "cap").GetValueAsSigned()
            for k in range(field(leaf, "n").GetValueAsSigned()):
                if len(parts) == ITEMS:
                    return "{%s, ...}" % ", ".join(parts)
                parts.append("%s: %s" % (element(value, a, k, depth + 1), element(value, a, cap + k, depth + 1)))
        return "{%s}" % ", ".join(parts)
    if tag == RANGE:
        r = obj(value, "MzRange")
        return "%d..<%d" % (field(r, "lo").GetValueAsSigned(), field(r, "hi").GetValueAsSigned())
    if tag == BYTES:
        b = obj(value, "MzBytes")
        n = field(b, "len").GetValueAsSigned()
        data = read(value, field(b, "p").GetValueAsUnsigned(), min(n, ITEMS))
        return "Bytes(%s%s)" % (" ".join("%02x" % x for x in data), " ..." if n > ITEMS else "")
    if tag == DYN:
        return show(field(obj(value, "MzDyn"), "v"), depth + 1)
    return OPAQUE.get(tag, "<tag %d>" % tag)


def show(value, depth=0):
    try:
        return show_tagged(value, field(value, "t").GetValueAsSigned(), depth)
    except Exception:  # a variable that is not set yet holds anything
        return "<unreadable>"


def summary(value, internal_dict):
    return show(value.GetNonSyntheticValue())


def is_mizan(frame):
    name = frame.GetLineEntry().GetFileSpec().GetFilename()
    return bool(name) and name.endswith(".mz")


def variables(frame):
    """`(name, text)` of the Mizan parameters and variables of a frame."""
    out, seen = [], set()
    for value in frame.GetVariables(True, True, False, True):
        name = value.GetName()
        if name.startswith("x_"):
            name = name[2:]
            text = value.GetValue()
        elif HIDDEN.match(name) or value.GetType().GetName() in ("MzFn *", "V *") and name in ("self", "a", "f"):
            continue
        else:
            if value.GetType().GetName() == "V *":
                value = value.Dereference()  # `inout`
            text = show(value) if value.GetType().GetName() == "V" else value.GetValue()
        if name not in seen:
            seen.add(name)
            out.append((name, text))
    return out


def mizan_locals(debugger, command, result, internal_dict):
    """The Mizan variables of the selected frame."""
    frame = debugger.GetSelectedTarget().GetProcess().GetSelectedThread().GetSelectedFrame()
    for name, text in variables(frame):
        result.AppendMessage("%s = %s" % (name, text))


def backtrace(debugger, command, result, internal_dict):
    """The Mizan frames of the selected thread; `thread backtrace` shows all."""
    thread = debugger.GetSelectedTarget().GetProcess().GetSelectedThread()
    frames = list(thread)
    for frame in [f for f in frames if is_mizan(f)] or frames:
        line = frame.GetLineEntry()
        result.AppendMessage("frame #%d: %s at %s:%d" % (
            frame.GetFrameID(), frame.GetFunctionName(), line.GetFileSpec().GetFilename(), line.GetLine()))


def __lldb_init_module(debugger, internal_dict):
    for command in (
        "type summary add --python-function %s.summary V" % __name__,
        "command script add --overwrite -f %s.mizan_locals mz-locals" % __name__,
        "command unalias bt",
        "command script add --overwrite -f %s.backtrace bt" % __name__,
        "settings set target.process.thread.step-avoid-regexp ^mz",
    ):
        debugger.HandleCommand(command)
