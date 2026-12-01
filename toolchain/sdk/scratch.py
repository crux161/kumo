#J968_r34_005
#J968_r34_007
"""Disposable FAT32/VFAT storage, with directories and long filenames."""
import math
from pathlib import PurePosixPath
import re
import struct


def make_image(program, files=None):
    contents = {"/SMOKE.ELF": program, **(files or {})}
    tree = {"children": {}, "parent": None}
    for path, data in sorted(contents.items()):
        parts = PurePosixPath(path).parts
        parts = parts[1:] if parts and parts[0] == "/" else parts
        if not parts or any(p in (".", "..") or not p or "\0" in p for p in parts):
            raise ValueError("invalid guest file path: " + path)
        current = tree
        for name in parts[:-1]:
            current = current["children"].setdefault(name, {"children": {}, "parent": current})
            if "children" not in current:
                raise ValueError("guest path is beneath a file: " + path)
        if parts[-1] in current["children"]:
            raise ValueError("duplicate guest file path: " + path)
        current["children"][parts[-1]] = {"data": bytes(data), "parent": current}
    nodes = []

    def prepare(node):
        nodes.append(node)
        if "children" not in node:
            node["clusters"] = math.ceil(len(node["data"]) / 512)
            return
        aliases = set()
        count = 0 if node is tree else 2
        for name, child in sorted(node["children"].items()):
            stem, dot, extension = name.rpartition(".")
            if not dot or not stem:
                stem, extension = name, ""
            base = re.sub(r"[^A-Z0-9_$~-]", "_", stem.upper()) or "FILE"
            ext = re.sub(r"[^A-Z0-9_$~-]", "_", extension.upper())[:3]
            short = (base[:8].ljust(8) + ext.ljust(3)).encode("ascii")
            simple = name == (base[:8] + ("." + ext if ext else "")) and len(base) <= 8 and len(extension) <= 3
            number = 1
            while short in aliases or not simple:
                suffix = "~" + str(number)
                short = ((base[:8-len(suffix)] + suffix).ljust(8) + ext.ljust(3)).encode("ascii")
                if short not in aliases:
                    break
                number += 1
            aliases.add(short)
            child["short"] = short
            child["lfn"] = []
            if not simple:
                raw = name.encode("utf-16le")
                if len(raw) > 510:
                    raise ValueError("guest filename too long")
                units = list(struct.unpack("<" + "H" * (len(raw)//2), raw)) + [0]
                units += [0xffff] * (-len(units) % 13)
                checksum = 0
                for byte in short:
                    checksum = (((checksum & 1) << 7) + (checksum >> 1) + byte) & 255
                positions = [1,3,5,7,9,14,16,18,20,22,24,28,30]
                for index in reversed(range(len(units)//13)):
                    entry = bytearray(32)
                    entry[0] = index + 1 | (0x40 if index == len(units)//13 - 1 else 0)
                    entry[11], entry[13] = 0x0f, checksum
                    for pos, unit in zip(positions, units[index*13:(index+1)*13]):
                        struct.pack_into("<H", entry, pos, unit)
                    child["lfn"].append(bytes(entry))
            count += len(child["lfn"]) + 1
            prepare(child)
        node["clusters"] = max(1, math.ceil((count + 1) * 32 / 512))

    prepare(tree)
    cluster = 2
    for node in nodes:
        node["first"] = cluster if node["clusters"] else 0
        cluster += node["clusters"]
    used = cluster - 2
    clusters = max(65525, used + 2048)
    fat_sectors = math.ceil((clusters + 2) * 4 / 512)
    data_sector = 32 + 2 * fat_sectors
    image = bytearray((data_sector + clusters) * 512)
    image[:11] = b"\xeb\x58\x90NIMBUS  "
    struct.pack_into("<HBHBHHBHHHII", image, 11, 512, 1, 32, 2, 0, 0, 0xf8, 0, 32, 64, 0, data_sector + clusters)
    struct.pack_into("<IHHIHH", image, 36, fat_sectors, 0, 0, 2, 1, 6)
    image[64], image[66] = 0x80, 0x29
    image[71:90] = b"NIMBUS     FAT32   "
    image[510:512] = b"\x55\xaa"
    struct.pack_into("<I", image, 512, 0x41615252)
    struct.pack_into("<III", image, 512 + 484, 0x61417272, clusters - used, cluster)
    struct.pack_into("<I", image, 512 + 508, 0xaa550000)
    image[6*512:7*512] = image[:512]
    image[7*512:8*512] = image[512:2*512]
    fat = bytearray(fat_sectors * 512)
    struct.pack_into("<II", fat, 0, 0x0ffffff8, 0x0fffffff)

    def entry(short, first, size, directory):
        result = bytearray(32)
        result[:11], result[11] = short, 0x10 if directory else 0x20
        struct.pack_into("<H", result, 20, first >> 16)
        struct.pack_into("<HI", result, 26, first & 0xffff, size)
        return result

    for node in nodes:
        for index in range(node["clusters"]):
            first = node["first"] + index
            struct.pack_into("<I", fat, first*4, first + 1 if index + 1 < node["clusters"] else 0x0fffffff)
        if not node["clusters"]:
            continue
        if "data" in node:
            data = node["data"]
        else:
            data = bytearray()
            if node is not tree:
                data += entry(b".          ", node["first"], 0, True)
                parent = node["parent"]
                data += entry(b"..         ", parent["first"] if parent is not tree else 0, 0, True)
            for _, child in sorted(node["children"].items()):
                data += b"".join(child["lfn"])
                data += entry(child["short"], child["first"], len(child.get("data", b"")), "children" in child)
        offset = (data_sector + node["first"] - 2) * 512
        image[offset:offset + len(data)] = data
    image[32*512:(32+fat_sectors)*512] = fat
    image[(32+fat_sectors)*512:data_sector*512] = fat
    return bytes(image)
