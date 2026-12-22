"""Generate static discovery evidence for the pinned universal Studio image.

Never authorizes an attachment. Values are RVAs from the arm64 __TEXT base.
Use the whole executable hash, matching the platform manifest and cache.
"""
import hashlib
import json
import struct
import re
from pathlib import Path

MANIFEST = Path(__file__).resolve().parents[1] / "native-build-macos-arm64.json"
# The editor calls read_source and write_source. The Explorer search handler
# calls read_tree. The undo/redo dispatcher calls create_instance and
# set_property. Output drains the message queue through append_output.
FUNCTIONS = {
    "editor_frame": 0x2AFDE0, "read_source": 0x136AD0, "write_source": 0x2AF920,
    "drop_string": 0x11F1B8, "read_tree": 0x1243CC, "drop_result": 0x11F730,
    "create_instance": 0x13498C, "allocate": 0xF80, "set_property": 0x137874,
    "drop_property": 0x11C8C0, "resolve_instance": 0x1749E8, "drop_resolved": 0x11E008,
    "get_property": 0x50AE560, "tree_inner": 0x2A8B80,
    "append_output": 0xA9DB0, "output_frame": 0x241418,
    "abi_value_drop": 0x11F7F0, "abi_saved_value": 0x16D228,
    "abi_resolve_inner": 0x5B835D0, "abi_rc_drop_body": 0x5D58E40,
    "abi_rc_release": 0x5E6DD4C, "abi_source_set": 0x1424A8,
    "abi_source_dispatch": 0x6126788, "abi_source_write": 0x60E6F8C,
    "abi_source_read": 0x60E7870, "abi_tree_walk": 0x5B76988,
    "abi_tree_row": 0x2AA06C, "abi_create_inner": 0x5D913D0,
    "abi_construct": 0x50F1B6C, "abi_construct_context": 0x4E998B4,
    "abi_construct_dispatch": 0x5D9126C, "abi_factory_dispatch": 0x5D90D18,
    "abi_property_set": 0x50AE634, "abi_parent_wrapper": 0x144EE0,
    "abi_parent": 0x50E7C34, "abi_getter_dispatch": 0x50D08D4,
    "abi_setter_dispatch": 0x50D0DF0, "abi_output_reserve": 0x664EA3C,
    "abi_output_evict": 0xE6924, "abi_output_grow": 0x664E694,
}
# In this build these are internal blocks, not callable entry points.
BLOCKS = {
    "abi_value_clone": ("abi_saved_value", 0x16D2B8),
    "abi_class_lookup": ("abi_create_inner", 0x5D9147C),
    "abi_tree_name": ("abi_tree_row", 0x2AA128),
}
DATA = {
    "empty_collapsed_set": (0xB3E0148, 32),
    "data/empty_controls": (0x6D3F278, 8),
    "data/string_vtable": (0xB3CD5D8, 24),
}


def generate(path):
    file = path.read_bytes()
    digest = hashlib.sha256(file).hexdigest()
    if digest != json.loads(MANIFEST.read_text())["studio_sha256"]:
        raise ValueError("Expected the pinned universal Studio 0.11.1 executable")
    magic, count = struct.unpack_from(">II", file)
    if magic != 0xCAFEBABE:
        raise ValueError("Expected a universal Mach-O")
    arches = struct.iter_unpack(">5I", file[8:8 + count * 20])
    [(offset, size)] = [(o, n) for cpu, _, o, n, _ in arches if cpu == 0x100000C]
    image = memoryview(file)[offset:offset + size]
    u32 = lambda at: struct.unpack_from("<I", image, at)[0]
    cmd = 32
    segments = []
    for _ in range(u32(16)):
        if u32(cmd) == 0x19:
            vm, _, raw, length = struct.unpack_from("<4Q", image, cmd + 24)
            if length:
                segments.append((vm, raw, length))
            if bytes(image[cmd + 8:cmd + 24]).rstrip(b"\0") == b"__TEXT":
                base = vm
        if u32(cmd) == 0x26:
            start, length = struct.unpack_from("<II", image, cmd + 8)
            deltas = image[start:start + length]
        cmd += u32(cmd + 4)

    def read(rva, length):
        [(at, end)] = [(raw + base + rva - vm, raw + n) for vm, raw, n in segments
                       if vm <= base + rva < vm + n]
        if at + length > end:
            raise ValueError("Not a file-backed range")
        return image[at:at + length]

    starts = []
    pc = shift = 0
    for byte in deltas:
        if byte == 0:
            break
        pc += (byte & 127) << shift
        if byte < 128:
            starts.append(pc)
            shift = 0
        else:
            shift += 7
    ends = dict(zip(starts, starts[1:]))
    if len(set(FUNCTIONS.values())) != len(FUNCTIONS):
        raise ValueError("Duplicate function binding")
    targets = {}
    for name, rva in {**FUNCTIONS, **{k: v[0] for k, v in DATA.items()}}.items():
        length = ends[rva] - rva if name in FUNCTIONS else DATA[name][1]
        body = read(rva, length)
        # LC_FUNCTION_STARTS includes alignment gaps. The verifier independently
        # requires the exact end from the unwind records for these five bodies.
        if name in FUNCTIONS:
            while len(body) >= 4 and body[-4:] == b"\0" * 4:
                body = body[:-4]
        targets[name] = dict(rva=rva, length=len(body), sha256=hashlib.sha256(body).hexdigest(),
                             executable=name in FUNCTIONS)
    for source, target in [("empty_collapsed_set", "data/empty_controls"),
                           ("data/string_vtable", "drop_string")]:
        if struct.unpack_from("<Q", read(DATA[source][0], 8))[0] != base + targets[target]["rva"]:
            raise ValueError(f"Wrong pointer in {source}")
    by_rva = {addr: name for name, addr in FUNCTIONS.items()}
    graph = {}
    for name, rva in FUNCTIONS.items():
        length = targets[name]["length"]
        calls = set()
        for i, (word,) in enumerate(struct.iter_unpack("<I", read(rva, length))):
            if word & 0x7c000000 == 0x14000000:
                dest = rva + i * 4 + (((word & 0x3ffffff) ^ 0x2000000) - 0x2000000) * 4
                if dest in by_rva and dest != rva:
                    calls.add(by_rva[dest])
        if calls:
            graph[name] = sorted(calls)

    # Descriptor.name and its property array are statically relocated pointers.
    # A class must expose a Name selector. Reject ambiguous descriptors.
    classes = {}
    u64 = lambda at: struct.unpack_from("<Q", image, at)[0]
    vm, raw, n = next(s for s in segments if s[0] - base == 0xb3bc000)
    for at in range(raw, raw + n - 152, 8):
        if not (base < u64(at) < vm and 1 <= u64(at + 8) <= 64
                and vm <= u64(at + 48) < vm + n and 1 <= u64(at + 56) <= 512
                and (not u64(at + 64) or u64(at + 64) - base in ends)):
            continue
        name = bytes(read(u64(at) - base, u64(at + 8)))
        if not re.fullmatch(rb"[A-Za-z_][A-Za-z0-9_]+", name):
            continue
        rows = u64(at + 48) - vm + raw
        count = u64(at + 56)
        if rows + count * 136 > raw + n:
            continue
        selectors = range(rows, rows + count * 136, 136)
        if not all(base < u64(r + 72) < vm and 1 <= u64(r + 80) <= 128 for r in selectors):
            continue
        if not any(read(u64(r + 72) - base, u64(r + 80)) == b"Name" for r in selectors):
            continue
        key = name.decode("ascii")
        if key in classes:
            raise ValueError(f"Duplicate descriptor for {key}")
        classes[key] = at - raw + vm - base
    if len(classes) != 143:
        raise ValueError("Incomplete class table")
    return dict(schema=1, abi="vortex-0.11.1-macos-arm64", reference_sha256=digest,
                targets=targets, direct_dependencies=graph, classes=classes,
                blocks={k: dict(owner=owner, rva=addr)
                                         for k, (owner, addr) in BLOCKS.items()})
