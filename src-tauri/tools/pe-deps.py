"""Static loader-dependency check for a Windows PE executable.

Parses the import table of the executable and, recursively, of every DLL it
resolves to through the Windows search order (application dir -> System32 ->
Windows -> PATH), then verifies each imported name/ordinal is actually exported
by the bound DLL. This is what the loader does at process start; the first
mismatch it hits surfaces as STATUS_ENTRYPOINT_NOT_FOUND (0xC0000139) or
STATUS_DLL_NOT_FOUND (0xC0000135).

Usage:
    python tools/pe-deps.py <path-to.exe> [extra search dir ...]

Pure standard library: no objdump / pefile needed.
"""
import os
import struct
import sys


def _u16(b, o):
    return struct.unpack_from("<H", b, o)[0]


def _u32(b, o):
    return struct.unpack_from("<I", b, o)[0]


def _u64(b, o):
    return struct.unpack_from("<Q", b, o)[0]


def _cstr(b, o):
    end = b.index(b"\x00", o)
    return b[o:end].decode("latin-1")


def _rva_to_off(rva, sections):
    for va, vsize, raw_off, raw_size in sections:
        if va <= rva < va + max(vsize, raw_size):
            return raw_off + (rva - va)
    return None


def parse(path):
    """Return (imports, exports, is_pe32plus)."""
    with open(path, "rb") as fh:
        b = fh.read()
    e_lfanew = _u32(b, 0x3C)
    assert b[e_lfanew:e_lfanew + 4] == b"PE\0\0", f"{path}: not a PE file"
    coff = e_lfanew + 4
    n_sections = _u16(b, coff + 2)
    opt_size = _u16(b, coff + 16)
    opt = coff + 20
    magic = _u16(b, opt)
    plus = magic == 0x20B
    data_dir = opt + (112 if plus else 96)
    sec_table = opt + opt_size
    sections = []
    for i in range(n_sections):
        s = sec_table + i * 40
        vsize, va, raw_size, raw_off = struct.unpack_from("<IIII", b, s + 8)
        sections.append((va, vsize, raw_off, raw_size))

    imports = {}
    exports = {}
    dirs = {}
    for i in range(16):
        dirs[i] = (_u32(b, data_dir + i * 8), _u32(b, data_dir + i * 8 + 4))

    # Import directory (index 1).
    imp_rva, imp_size = dirs[1]
    if imp_rva:
        off = _rva_to_off(imp_rva, sections)
        while True:
            ilt, _ts, _fwd, name_rva, iat = struct.unpack_from("<IIIII", b, off)
            if not name_rva:
                break
            dll = _cstr(b, _rva_to_off(name_rva, sections))
            names = []
            t = _rva_to_off(ilt or iat, sections)
            step = 8 if plus else 4
            ordinal_flag = 1 << (63 if plus else 31)
            while True:
                v = _u64(b, t) if plus else _u32(b, t)
                if not v:
                    break
                if v & ordinal_flag:
                    names.append(("ord", v & 0xFFFF))
                else:
                    names.append(("name", _cstr(b, _rva_to_off(v & 0x7FFFFFFF, sections) + 2)))
                t += step
            imports.setdefault(dll.lower(), []).extend(names)
            off += 20

    # Export directory (index 0).
    exp_rva, _ = dirs[0]
    if exp_rva:
        off = _rva_to_off(exp_rva, sections)
        ordinal_base, _nfunc, nnames, _addr_rva, name_rva, _ord_rva = struct.unpack_from("<IIIIII", b, off + 16)
        names = set()
        t = _rva_to_off(name_rva, sections)
        for i in range(nnames):
            names.add(_cstr(b, _rva_to_off(_u32(b, t + i * 4), sections)))
        exports = {"names": names, "ordinal_base": ordinal_base, "nfunc": _nfunc}
    return imports, exports, plus


def resolve(dll, search_dirs):
    for d in search_dirs:
        cand = os.path.join(d, dll)
        if os.path.isfile(cand):
            return cand
    return None


def main():
    exe = os.path.abspath(sys.argv[1])
    search_dirs = [os.path.dirname(exe), r"C:\Windows\System32", r"C:\Windows", r"C:\Windows\System32\downlevel"]
    search_dirs += [os.path.abspath(p) for p in sys.argv[2:]]
    search_dirs += [p for p in os.environ["PATH"].split(os.pathsep) if p]
    queue = [exe]
    seen = set()
    problems = 0
    while queue:
        path = queue.pop(0)
        key = os.path.basename(path).lower()
        if key in seen:
            continue
        seen.add(key)
        imports, _, _ = parse(path)
        for dll, names in sorted(imports.items()):
            # API-set DLLs (api-ms-win-*, ext-ms-*) are resolved virtually by the
            # loader against the system's ApiSetSchema; they have no file to open.
            if dll.startswith(("api-ms-", "ext-ms-")):
                continue
            resolved = resolve(dll, search_dirs)
            if not resolved:
                print(f"  [DLL_NOT_FOUND]      {os.path.basename(path)} -> {dll}")
                problems += 1
                continue
            tag = "system" if resolved.lower().startswith(r"c:\windows") else "USER"
            print(f"  {os.path.basename(path)} -> {dll} @ {resolved}  [{tag}] {len(names)} imports")
            try:
                _, exp, _ = parse(resolved)
            except Exception as e:  # noqa: BLE001
                print(f"      ! cannot parse: {e}")
                continue
            exp_names = exp.get("names", set())
            missing = []
            for kind, value in names:
                if kind == "name":
                    if value not in exp_names:
                        missing.append(value)
                else:
                    if not (exp.get("ordinal_base", 1) <= value < exp.get("ordinal_base", 1) + exp.get("nfunc", 0)):
                        missing.append(f"#{value}")
            if missing:
                print(f"      [ENTRYPOINT_NOT_FOUND] {dll} does not export: {missing[:8]}")
                problems += 1
            queue.append(resolved)
    print(f"\nproblems: {problems}")


if __name__ == "__main__":
    main()
