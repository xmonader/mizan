# gdb support for programs built by `mizan build` (docs/debugging.md): prints Mizan values,
# shows parameters under their own names, and steps over the runtime.
#
#   (gdb) source tools/mizan_gdb.py
import re

import gdb
import gdb.printing
from gdb.FrameDecorator import FrameDecorator

# The tags of `struct V`, in the order of the enum in runtime.c.
(UNIT, BOOL, INT, FLOAT, DUR, CAP, STR, LIST, TUPLE, MAP, REC, VAR, RANGE, FUNC, ARGS, SCOPE,
 TASK, SEND, RECV, ACTOR, DYN, I8, I16, I32, I64, U8, U16, U32, U64, NET, BYTES, OS) = range(32)
OPAQUE = {FUNC: "<fn>", SCOPE: "<Scope>", TASK: "<Task>", SEND: "<Sender>", RECV: "<Receiver>",
          ACTOR: "<actor>", NET: "<socket>", OS: "<capability>", CAP: "<capability>"}

ITEMS = 100   # of a list or map
TEXT = 200    # characters of a string
DEPTH = 6


def pointer(value, name):
    return value["u"]["o"].cast(gdb.lookup_type(name).pointer())


def text(value):
    s = pointer(value, "MzStr").dereference()
    n = int(s["len"])
    if n < 0:
        raise ValueError("not a string")
    address = int(s["s"].address)
    data = bytes(gdb.selected_inferior().read_memory(address, min(n, TEXT))) if n else b""
    out = data.decode("utf-8", "replace").replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n")
    return '"' + out + ('"...' if n > TEXT else '"')


def several(count, item):
    parts = [item(i) for i in range(min(count, ITEMS))]
    if count > ITEMS:
        parts.append("... %d more" % (count - ITEMS))
    return ", ".join(parts)


def show_tagged(value, tag, depth):
    u = value["u"]
    if depth > DEPTH:
        return "..."
    if tag > 255 or tag in (REC, VAR):
        if tag > 255:
            index = tag >> 20 if tag >> 20 else tag >> 8
            d = gdb.parse_and_eval("mz_dtab")[index].dereference()
            inner = tag & 0xfffff if tag >> 20 else tag & 255
            fields = [lambda: show_tagged(value, inner, depth + 1)]
        else:
            agg = pointer(value, "MzAgg").dereference()
            d = agg["d"].dereference()
            fields = [lambda i=i: show(agg["f"][i], depth + 1) for i in range(int(d["n"]))]
        name = d["name"].string().rsplit("::", 1)[-1]
        if not fields:
            return name
        ename = d["ename"].string() if int(d["ename"]) else ""
        if ename.rsplit("::", 1)[-1] in ("Option", "Result"):
            return "%s(%s)" % (name, fields[0]())
        return "%s(%s)" % (name, ", ".join("%s: %s" % (d["fnames"][i].string(), f()) for i, f in enumerate(fields)))
    if tag == UNIT:
        return "()"
    if tag == BOOL:
        return "true" if int(u["i"]) else "false"
    if tag == INT or I8 <= tag <= U32:
        return str(int(u["i"]))
    if tag == U64:
        return str(int(u["i"]) % (1 << 64))
    if tag == FLOAT:
        return repr(float(u["f"]))
    if tag == DUR:
        ms = int(u["i"])
        return "%ds" % (ms // 1000) if ms % 1000 == 0 else "%dms" % ms
    if tag == STR:
        return text(value)
    if tag in (LIST, TUPLE, ARGS):
        vec = pointer(value, "MzVec").dereference()
        items = vec["a"]
        inside = several(int(vec["len"]), lambda i: show(items[i], depth + 1))
        return {LIST: "[%s]", TUPLE: "(%s)", ARGS: "Args(%s)"}[tag] % inside
    if tag == MAP:
        m = pointer(value, "MzMap").dereference()
        parts = []
        for n in range(int(m["nl"])):
            leaf = m["t"][n]["l"].dereference()
            a, cap = leaf["a"], int(leaf["cap"])
            for i in range(int(leaf["n"])):
                if len(parts) == ITEMS:
                    return "{%s, ...}" % ", ".join(parts)
                parts.append("%s: %s" % (show(a[i], depth + 1), show(a[cap + i], depth + 1)))
        return "{%s}" % ", ".join(parts)
    if tag == RANGE:
        r = pointer(value, "MzRange").dereference()
        return "%d..<%d" % (int(r["lo"]), int(r["hi"]))
    if tag == BYTES:
        b = pointer(value, "MzBytes").dereference()
        n = int(b["len"])
        data = bytes(gdb.selected_inferior().read_memory(int(b["p"]), min(n, ITEMS))) if n else b""
        return "Bytes(%s%s)" % (" ".join("%02x" % x for x in data), " ..." if n > ITEMS else "")
    if tag == DYN:
        return show(pointer(value, "MzDyn").dereference()["v"], depth + 1)
    return OPAQUE.get(tag, "<tag %d>" % tag)


def show(value, depth=0):
    try:
        return show_tagged(value, int(value["t"]), depth)
    except (gdb.error, ValueError, OverflowError):
        return "<unreadable>"  # a variable that is not set yet holds anything


class ValuePrinter:
    def __init__(self, value):
        self.value = value

    def to_string(self):
        return show(self.value)


def lookup(value):
    t = value.type.strip_typedefs()
    if t.code == gdb.TYPE_CODE_STRUCT and t.tag == "V":
        return ValuePrinter(value)
    return None


class Argument:
    def __init__(self, symbol, name, value):
        self._symbol, self._name, self._value = symbol, name, value

    def symbol(self):
        return self._name if self._name else self._symbol

    def value(self):
        return self._value


class MizanFrame(FrameDecorator):
    """Without the call site the runtime passes, and with `x_n` under the name `n`."""

    def frame_args(self):
        frame = self.inferior_frame()
        source = frame.find_sal().symtab
        if not source or not source.filename.endswith(".mz"):
            return super().frame_args()
        try:
            block = frame.block()
        except RuntimeError:
            return None
        while block and not block.function:
            block = block.superblock
        if not block:
            return super().frame_args()
        args = []
        for s in block:
            if not s.is_argument or s.name == "site":
                continue
            name = s.name[2:] if s.name.startswith("x_") else None
            args.append(Argument(s, name, s.value(frame)))
        return args


class MizanFrames:
    name, priority, enabled = "mizan", 50, True

    def filter(self, frames):
        return map(MizanFrame, frames)


class Locals(gdb.Command):
    """mz-locals: the Mizan variables of the selected frame."""

    def __init__(self):
        super().__init__("mz-locals", gdb.COMMAND_DATA)

    def invoke(self, argument, from_tty):
        frame = gdb.selected_frame()
        block, seen = frame.block(), set()
        while block:
            for s in block:
                # `mz_...` are the temporaries of the generated code.
                if (s.is_variable or s.is_argument) and s.name not in seen and not re.match(r"(mz_.*|ret|site|x_.*)$", s.name):
                    seen.add(s.name)
                    print("%s = %s" % (s.name, s.value(frame).format_string()))
            if block.function:
                break
            block = block.superblock


def register():
    gdb.pretty_printers.append(lookup)
    gdb.frame_filters[MizanFrames.name] = MizanFrames()
    Locals()
    gdb.execute("skip -rfunction ^mz")


register()
