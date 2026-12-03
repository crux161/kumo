#!/usr/bin/env python3
#J974_r41_001
"""Account for every public declaration, assembly export and cfg in the pinned runtime.

This is a source inventory, not a Rust type checker or a behavioral conformance test.
Unrecognized public syntax fails the scan instead of quietly reducing the parity target.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent


def mask_source(text):
    """Mask nested comments and Rust strings/chars, retaining offsets and newlines."""
    out = list(text)
    i = 0
    while i < len(text):
        start = i
        if text.startswith("//", i):
            end = text.find("\n", i)
            i = len(text) if end < 0 else end
        elif text.startswith("/*", i):
            depth = 1
            i += 2
            while depth and i < len(text):
                if text.startswith("/*", i):
                    depth += 1
                    i += 2
                elif text.startswith("*/", i):
                    depth -= 1
                    i += 2
                else:
                    i += 1
            if depth:
                raise ValueError("unterminated block comment")
        else:
            raw = re.match(r'(?:b|c)?r(\#*)"', text[i:]) if i == 0 or not text[i - 1].isalnum() else None
            if raw:
                end = text.find('"' + raw[1], i + len(raw[0]))
                if end < 0:
                    raise ValueError("unterminated raw string")
                i = end + 1 + len(raw[1])
            elif text[i] == '"':
                i += 1
                while i < len(text):
                    if text[i] == "\\":
                        i += 2
                    elif text[i] == '"':
                        i += 1
                        break
                    else:
                        i += 1
            elif text[i] == "'" and re.match(r"'(?:[^'\\\n]|\\(?:u\{[0-9a-fA-F_]+\}|x[0-9a-fA-F]{2}|.))'", text[i:]):
                i += len(re.match(r"'(?:[^'\\\n]|\\(?:u\{[0-9a-fA-F_]+\}|x[0-9a-fA-F]{2}|.))'", text[i:])[0])
            else:
                i += 1
                continue
        for j in range(start, i):
            if out[j] != "\n":
                out[j] = " "
    return "".join(out)


def scope_ranges(masked):
    ranges = []
    for match in re.finditer(r"\b(?:impl|struct|enum|trait)\b", masked):
        opening = masked.find("{", match.end())
        semicolon = masked.find(";", match.end())
        if opening < 0 or (semicolon >= 0 and semicolon < opening):
            continue
        depth = 1
        closing = opening + 1
        while depth and closing < len(masked):
            depth += (masked[closing] == "{") - (masked[closing] == "}")
            closing += 1
        header = " ".join(masked[match.start():opening].split())
        ranges.append((opening, closing, header))
    return ranges


def family(path, name, context):
    key = (name + " " + context).lower()
    if "generic-rt/" in path or path.endswith("redox-rt/src/lib.rs"):
        return "startup_tls"
    if "/arch/" in path:
        return "architecture"
    if path.endswith("/signal.rs"):
        return "signals"
    if path.endswith("/thread.rs"):
        return "threads"
    if path.endswith("/sync.rs"):
        return "synchronization"
    if path.endswith("/proc.rs"):
        if any(word in key for word in ("mmap", "mprotect", "munmap")):
            return "memory"
        if any(word in key for word in ("fork", "new_child", "newchild")):
            return "fork"
        if any(word in key for word in ("fdguard", "as_raw_fd", "into_raw_fd")):
            return "descriptors"
        if any(word in key for word in ("exec", "interp", "extrainfo", "filebufreader")):
            return "exec"
        return "process"
    if any(word in key for word in ("sig", "kill_thread")):
        return "signals"
    if any(word in key for word in ("getpgid", "setpgid", "getsid", "setsid")):
        return "groups_sessions"
    if any(word in key for word in ("priority", "nanosleep")):
        return "time_priority"
    if "futex" in key:
        return "synchronization"
    if any(word in key for word in ("umask", "resugid", "credential", "namespace", "mkns", "getns", "setns", "getens", "scheme")):
        return "namespace_credentials"
    if any(word in key for word in ("fd", "open", "dup", "close", "unlink", "fstat", "fcntl", "posix_read", "posix_write", "redoxpath")):
        return "descriptors"
    if any(word in key for word in ("pid", "posix_kill", "posix_exit")):
        return "process"
    return "service_calls"


def discover(sources, groups):
    items, configurations = [], []
    declaration = re.compile(
        r"pub(?:\s*\([^)]*\))?\s+"
        r"(?:(?:unsafe|async|extern)\s+|const\s+(?=fn\b))*"
        r"(?:(fn|struct|enum|union|type|const|static|mod|trait|use)\s+([\w$:]+)|([A-Za-z_]\w*)\s*:)")
    for relative in sorted(sources):
        if not relative.endswith(".rs"):
            continue
        text = (ROOT / relative).read_text()
        masked = mask_source(text)
        scopes = scope_ranges(masked)
        for public in re.finditer(r"\bpub\b", masked):
            match = declaration.match(masked, public.start())
            if not match:
                line = text.count("\n", 0, public.start()) + 1
                raise ValueError(f"unclassified public syntax: {relative}:{line}")
            kind, name = (match[1], match[2]) if match[1] else ("field", match[3])
            if kind == "static" and name == "mut":
                name = re.match(r"\s+(\w+)", masked[match.end():])[1]
            if kind == "use":
                name = " ".join(masked[match.end(1):masked.index(";", match.end(1))].split())
            context = next((header for start, end, header in sorted(scopes, reverse=True)
                            if start < public.start() < end), "")
            line = text.count("\n", 0, public.start()) + 1
            group = "architecture" if "$" in name else family(relative, name, context)
            assert group in groups, f"missing parity family {group} for {relative}:{line}"
            items.append({"path": relative, "line": line, "column": public.start() - text.rfind("\n", 0, public.start()),
                          "kind": "macro-template" if "$" in name else kind, "name": name,
                          "context": context, "family": group})
        for match in re.finditer(r"#\[macro_export\]\s*macro_rules!\s*(\w+)", masked):
            items.append({"path": relative, "line": text.count("\n", 0, match.start()) + 1,
                          "kind": "macro-export", "name": match[1], "context": "",
                          "family": "architecture"})
        # asmfunction emits externally visible entry points not represented by literal pub fn.
        for match in re.finditer(r"\basmfunction!\s*\(\s*([A-Za-z_]\w*)", masked):
            items.append({"path": relative, "line": text.count("\n", 0, match.start()) + 1,
                          "kind": "assembly-export", "name": match[1], "context": "asmfunction",
                          "family": "architecture"})
        for match in re.finditer(r"#\[\s*(?:cfg|cfg_attr)\b", masked):
            depth, end = 1, match.end()
            while depth and end < len(masked):
                depth += (masked[end] == "[") - (masked[end] == "]")
                end += 1
            configurations.append({"path": relative, "line": text.count("\n", 0, match.start()) + 1,
                                   "attribute": text[match.start():end]})
    return {"schema": 1, "items": items, "configurations": configurations}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--write-inventory", action="store_true", help="write the source inventory for the already-pinned inputs")
    args = parser.parse_args()
    lock = json.loads((HERE / "SOURCE.lock").read_text())
    policy = json.loads((HERE / "parity.json").read_text())
    actual = subprocess.check_output(["git", "-C", str(ROOT / "vendor/relibc"), "rev-parse", "HEAD"], text=True).strip()
    assert actual == lock["revision"], "reference checkout disagrees with SOURCE.lock"
    paths = sorted(p.relative_to(ROOT).as_posix() for name in ("redox-rt", "generic-rt")
                   for p in (ROOT / "vendor/relibc" / name).rglob("*")
                   if p.is_file() and (p.suffix == ".rs" or p.name == "Cargo.toml"))
    assert paths == sorted(lock["files"]), "reference file set changed"
    for relative, expected in lock["files"].items():
        assert hashlib.sha256((ROOT / relative).read_bytes()).hexdigest() == expected, relative
    assert {"proc enabled", "proc disabled"} <= set(policy["reference_configurations"])
    assert {"aarch64", "x86", "x86_64", "riscv64"} == set(policy["reference_architectures"])
    for name, group in policy["families"].items():
        assert group["owner"] and group["gaps"] and group["acceptance"] and group["status"], name
        assert group["status"] in ("open", "partial", "implemented"), name
    result = discover(lock["files"], policy["families"])
    output = HERE / "reference-inventory.json"
    if args.write_inventory:
        output.write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")
    else:
        assert json.loads(output.read_text()) == result, "source inventory or its parity mapping is stale"
    assert any(item["name"] == "fork_impl" for item in result["items"])
    assert any(item["name"] == "fexec_impl" for item in result["items"])
    assert any(item["kind"] == "assembly-export" for item in result["items"])
    print(f"NR0 SOURCE INVENTORY OK: {len(paths)} files, {len(result['items'])} declarations/exports, "
          f"{len(result['configurations'])} cfg attributes, {len(policy['families'])} owned parity families")


if __name__ == "__main__":
    try:
        main()
    except (AssertionError, OSError, ValueError) as error:
        sys.exit("runtime-inventory: " + str(error))
