# gdb support for programs built by `mizan build` (docs/debugging.md): prints Mizan values, shows
# only Mizan frames, parameters and variables, and steps over the runtime. `mizan debug` loads it.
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


# What the generated C has of its own: temporaries, the frame of backtraces, the return value, the
# call site and the unboxed twin of a parameter.
HIDDEN = re.compile(r"(mz_.*|ret|site|x_.*|for__it.*|iter__\d.*)$")


def is_mizan(frame):
    source = frame.find_sal().symtab
    return bool(source) and source.filename.endswith(".mz")


def function_block(frame):
    try:
        block = frame.block()
    except RuntimeError:
        return None
    while block and not block.function:
        block = block.superblock
    return block


def arguments(frame):
    """The parameters of a Mizan frame as `(symbol, name, value)`, with Mizan names and values."""
    block = function_block(frame)
    if not block:
        return []
    symbols = [s for s in block if s.is_argument]
    # A closure gets itself and its arguments as an array, an actor handler its fields and
    # arguments: neither is a variable of the program.
    names = [s.name for s in symbols]
    if names[:2] in (["self", "a"], ["f", "a"]) and symbols[1].type.code == gdb.TYPE_CODE_PTR:
        symbols = symbols[2:]
    out = []
    for s in symbols:
        if s.name == "site" or s.name.startswith("mz_"):
            continue
        name, value = s.name, s.value(frame)
        if name.startswith("x_"):
            name = name[2:]
        elif value.type.code == gdb.TYPE_CODE_PTR and value.type.target().strip_typedefs().tag == "V":
            value = value.dereference()  # `inout`
        out.append((s, name, value))
    return out


def variables(frame):
    """The variables of a frame that are not parameters, as `(symbol, name, value)`."""
    taken = {name for _, name, _ in arguments(frame)}
    block, out = frame.block(), []
    while block:
        for s in block:
            if s.is_variable and s.name not in taken and not HIDDEN.match(s.name):
                taken.add(s.name)
                out.append((s, s.name, s.value(frame)))
        if block.function:
            break
        block = block.superblock
    return out


class Variable:
    def __init__(self, name, value):
        self._name, self._value = name, value

    def symbol(self):
        return self._name

    def value(self):
        return self._value


class MizanFrame(FrameDecorator):
    def frame_args(self):
        frame = self.inferior_frame()
        if not is_mizan(frame):
            return super().frame_args()
        return [Variable(n, v) for _, n, v in arguments(frame)]

    def frame_locals(self):
        frame = self.inferior_frame()
        if not is_mizan(frame):
            return super().frame_locals()
        return [Variable(n, v) for _, n, v in variables(frame)]


class MizanFrames:
    """Backtraces of the Mizan frames only; a stack without one is shown whole."""

    name, priority, enabled = "mizan", 50, True

    def filter(self, frames):
        frames = list(frames)
        ours = [f for f in frames if is_mizan(f.inferior_frame())]
        return (MizanFrame(f) for f in (ours or frames))


def show_all(pairs, none):
    for name, value in pairs:
        print("%s = %s" % (name, value.format_string()))
    if not pairs:
        print(none)


class Locals(gdb.Command):
    """The Mizan variables of the selected frame."""

    def __init__(self, name):
        super().__init__(name, gdb.COMMAND_STATUS)

    def invoke(self, argument, from_tty):
        frame = gdb.selected_frame()
        show_all([(n, v) for _, n, v in variables(frame)], "No variables.")


class Arguments(gdb.Command):
    """The Mizan parameters of the selected frame."""

    def __init__(self):
        super().__init__("info args", gdb.COMMAND_STATUS)

    def invoke(self, argument, from_tty):
        show_all([(n, v) for _, n, v in arguments(gdb.selected_frame())], "No arguments.")


def frame_info(value):
    def set_it(*event):
        gdb.execute("set print frame-info " + value)
    return set_it


def stopped(event):
    """Say where the program stopped: gdb itself has just shown only the line."""
    gdb.execute("set print frame-info auto")
    try:
        # In the runtime (a signal, say), the Mizan frame that led there.
        frame = gdb.newest_frame()
        while frame and not is_mizan(frame):
            frame = frame.older()
        if not frame or not frame.function():
            return
        at = frame.find_sal()
        values = ", ".join("%s=%s" % (n, v.format_string()) for _, n, v in arguments(frame))
        print("  in %s (%s) at %s:%d" % (frame.function().name, values, at.symtab.filename, at.line))
    except gdb.error:
        pass


def register():
    gdb.pretty_printers.append(lookup)
    gdb.frame_filters[MizanFrames.name] = MizanFrames()
    Locals("mz-locals")
    Locals("info locals")
    Arguments()
    gdb.events.stop.connect(stopped)
    # Where the program stops, gdb would show the C parameters, among them the call site the
    # runtime passes: it shows only the line then, and a backtrace keeps the whole frame.
    brief = frame_info("source-line")
    gdb.events.cont.connect(brief)
    gdb.events.new_objfile.connect(brief)
    gdb.execute("skip -rfunction ^mz", to_string=True)


register()
