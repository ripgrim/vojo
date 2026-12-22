"""Generate the embedded contract from the already-validated Studio build."""
import argparse
import hashlib
import json
import struct
from pathlib import Path

REFERENCE = "59f6b2e0d5d153eb15e959ff89a707585294c67f8ab9c943b011ddb2231c9ffd"
TARGETS = {
    "editor_frame": 0x1EEA90,
    "read_source": 0x303310,
    "write_source": 0x1EE580,
    "drop_string": 0x43B170,
    "read_tree": 0x2FBF40,
    "drop_result": 0x326970,
    "create_instance": 0x3321D0,
    "allocate": 0x5B664E0,
    "set_property": 0x334750,
    "drop_property": 0x323110,
    "resolve_instance": 0x3C52E0,
    "drop_resolved": 0x323A70,
    "get_property": 0x6E019C0,
    "tree_inner": 0x1F4530,
    "append_output": 0x46A010,
    "output_frame": 0x26B1B0,
    "empty_collapsed_set": 0x961D8D0,
}
HELPERS = [
    ("abi_value_drop", 0x326A30),
    ("abi_saved_value", 0x3B7A10),
    ("abi_resolve_inner", 0x6E08910),
    ("abi_rc_drop_body", 0x6E04590),
    ("abi_rc_release", 0x6C470B0),
    ("abi_source_set", 0x309A80),
    ("abi_source_dispatch", 0x76B3230),
    ("abi_source_write", 0x7600DB0),
    ("abi_source_read", 0x7601730),
    ("abi_tree_walk", 0x6C34EB0),
    ("abi_tree_row", 0x1F5D30),
    ("abi_tree_name", 0x3A9670),
    ("abi_create_inner", 0x642F070),
    ("abi_class_lookup", 0x66A1440),
    ("abi_construct", 0x6E31970),
    ("abi_construct_context", 0x62B5690),
    ("abi_factory_dispatch", 0x642EA50),
    ("abi_property_set", 0x6E01A80),
    ("abi_parent_wrapper", 0x3B2D00),
    ("abi_parent", 0x6E25B30),
    ("abi_getter_dispatch", 0x6E14CC0),
    ("abi_setter_dispatch", 0x6E15190),
    ("abi_output_reserve", 0x42B970),
    ("abi_output_evict", 0x4224C0),
    ("abi_output_grow", 0x42ADD0),
]
TABLES = [("abi_saved_value", 16), ("abi_value_drop", 16)]

def generate(file):
    data = file.read_bytes()
    assert hashlib.sha256(data).hexdigest() == REFERENCE, "Only the validated reference may generate this ABI profile"
    u16 = lambda o: struct.unpack_from('<H', data, o)[0]
    u32 = lambda o: struct.unpack_from('<I', data, o)[0]
    u64 = lambda o: struct.unpack_from('<Q', data, o)[0]
    pe = u32(0x3C)
    opt = pe + 24
    table = opt + u16(pe + 20)
    image_base = u64(opt + 24)
    sections = []
    for i in range(u16(pe + 6)):
        at = table + i * 40
        name = data[at:at+8]
        vs, rva, size, raw = struct.unpack_from('<IIII', data, at+8)
        sections.append(dict(name=name, rva=rva, size=vs, raw=raw, raw_size=size, flags=u32(at+36)))
    sections.sort(key=lambda s: s['rva'])
    def raw(rva):
        s = next(s for s in sections if s['rva'] <= rva < s['rva'] + min(s['size'], s['raw_size']))
        return s['raw'] + rva - s['rva']
    dirs = [struct.unpack_from('<II', data, opt+112+i*8) for i in range(16)]
    relocations = []
    at, length = dirs[5]
    end = at + length
    while at < end:
        page, size = struct.unpack_from('<II', data, raw(at))
        assert size >= 8 and size % 2 == 0
        for entry in range(at+8, at+size, 2):
            value = u16(raw(entry))
            assert value >> 12 in (0, 10)
            if value >> 12 == 10:
                relocations.append(page + (value & 4095))
        at += size
    relocations.sort()
    contract = hashlib.sha256(b'vojo-contract-v1\0')
    contract.update(struct.pack('<HHIIHHQQQQ', u16(pe+4), u16(opt), u32(opt+16), u32(opt+32), u16(opt+68), u16(opt+70), u64(opt+72), u64(opt+80), u64(opt+88), u64(opt+96)))
    for i, (rva, size) in enumerate(dirs):
        if i not in (2, 4):
            contract.update(struct.pack('<III', i, rva, size))
    for section in sections:
        if section['name'].rstrip(b'\0') == b'.rsrc':
            continue
        contract.update(section['name'])
        contract.update(struct.pack('<III', section['rva'], section['size'], section['flags']))
        body = bytearray(data[section['raw']:section['raw']+min(section['raw_size'], section['size'])])
        body.extend(b'\0' * (section['size'] - len(body)))
        for rva in relocations:
            if section['rva'] <= rva < section['rva']+section['size']:
                offset = rva-section['rva']
                value = struct.unpack_from('<Q', body, offset)[0]
                struct.pack_into('<Q', body, offset, (value-image_base) % (1 << 64))
        contract.update(body)
    targets = []
    for name, rva in TARGETS.items():
        section = next(s for s in sections if s['rva'] <= rva < s['rva']+s['size'])
        body = bytearray(data[raw(rva):raw(rva)+128])
        reloc = []
        for address in relocations:
            if rva <= address < rva + len(body):
                offset = address-rva
                assert offset+8 <= len(body)
                reloc.append(dict(offset=offset, target_rva=u64(raw(address))-image_base))
                body[offset:offset+8] = b'\0'*8
        targets.append(dict(name=name, section=section['name'].rstrip(b'\0').decode(), pattern=body.hex(), relocations=reloc))
    return dict(schema=1, abi='vortex-0.11.1-win64', reference_sha256=REFERENCE,
                contract_sha256=contract.hexdigest(), targets=targets, helpers=HELPERS, tables=TABLES)

if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('studio', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--macos-arm64', action='store_true', help='Generate arm64 static evidence only')
    args = parser.parse_args()
    if args.macos_arm64:
        from macos_profile import generate as macos_profile
        profile = macos_profile(args.studio)
        profile['contract_sha256'] = hashlib.sha256(json.dumps(profile, sort_keys=True, separators=(',', ':')).encode()).hexdigest()
    else:
        profile = generate(args.studio)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(profile, indent=2)+'\n', encoding='utf8')
    print(json.dumps({'abi': profile['abi'], 'targets': len(profile['targets']), 'contract_sha256': profile['contract_sha256']}))
