#J970_r36_001
"""Shared payload staging for nimbus-run (QEMU) and nimbus-deploy (boards).

One program is staged the same way everywhere: the board's initrd gains a disposable FAT32
image holding the program at /SMOKE.ELF, any staged files and /RUN.CFG (token, grant, argv),
the SDK's status runner as bin/std-smoke, and an autoexec that starts it. The runner reaps
the program and prints `NIMBUS-STATUS <token> <code>` on the console.
"""
import math
import pathlib
import re
import secrets
import struct

RESERVED = {"/run.cfg", "/smoke.elf"}
MAX_PAYLOAD = 64 * 1024 * 1024


def unpack(data):
    assert data[:8] == b"KUMORD01", "bad initrd"
    count = struct.unpack_from("<I", data, 12)[0]
    files = {}
    for i in range(count):
        at = 16 + i * 80
        name = data[at:at + 64].split(b"\0", 1)[0].decode()
        off, size = struct.unpack_from("<QQ", data, at + 64)
        files[name] = data[off:off + size]
    return files


def repack(initrd, files):
    names = list(files.keys())
    header = bytearray(16 + len(names) * 80)
    header[:8] = b"KUMORD01"
    struct.pack_into("<I", header, 8, 1)
    struct.pack_into("<I", header, 12, len(names))
    out = bytearray(header)
    for i, name in enumerate(names):
        encoded = name.encode()
        assert len(encoded) < 64
        out[16 + i * 80:16 + i * 80 + len(encoded)] = encoded
        data = files[name]
        struct.pack_into("<QQ", out, 16 + i * 80 + 64, len(out), len(data))
        out.extend(data)
    initrd.write_bytes(out)


def split_arguments(parser, given):
    """Options before `--`, program arguments after it (also unknown positionals)."""
    split = given.index("--") if "--" in given else len(given)
    options, arguments = parser.parse_known_args(given[:split])
    arguments += given[split + 1:] if split < len(given) else []
    return options, arguments


def read_program(parser, path):
    elf = pathlib.Path(path).resolve()
    if not elf.is_file():
        parser.error(f"no such program: {elf}")
    program = elf.read_bytes()
    if program[:6] != b"\x7fELF\x02\x01" or len(program) > MAX_PAYLOAD:
        parser.error("program must be an ELF64 little-endian image of at most 64 MiB")
    return elf, program


def pack_argv(parser, argv):
    packed = b"".join(arg.encode() + b"\0" for arg in argv)
    if len(argv) > 16 or len(packed) + 4 > 256 or any("\0" in arg for arg in argv):
        parser.error("target argv limit is 16 strings / 256 packed bytes")
    return packed


def read_staged(parser, specs):
    staged = {}
    reserved = set(RESERVED)
    for spec in specs:
        if ":" not in spec:
            parser.error("--file requires HOST:GUEST")
        host, guest = spec.rsplit(":", 1)
        path = pathlib.PurePosixPath(guest)
        if ".." in path.parts or not guest or "\0" in guest:
            parser.error("invalid guest path")
        destination = "/" + str(path).lstrip("/")
        if destination.casefold() in reserved or any(c in destination for c in ':*?<>|\\'):
            parser.error("reserved or invalid guest filename: " + destination)
        reserved.add(destination.casefold())
        source = pathlib.Path(host)
        if not source.is_file():
            parser.error("no such staged file: " + host)
        staged[destination] = source.read_bytes()
    if sum(map(len, staged.values())) > MAX_PAYLOAD:
        parser.error("staged files exceed 64 MiB")
    return staged


def new_token():
    return secrets.token_hex(16)


def run_config(token, grant_fs, argv, packed):
    return struct.pack("<8s32sII", b"NMBRUN01", token.encode(), int(grant_fs), len(argv)) + packed


def stage_initrd(sdk, initrd, program, staged):
    """Stage the program, its files and the runner into `initrd` (rewritten in place)."""
    runner = sdk / "libexec/nimbus-runner.elf"
    if not runner.is_file():
        raise FileNotFoundError("SDK is missing libexec/nimbus-runner.elf")
    from nimbus_scratch import make_image
    files = unpack(initrd.read_bytes())
    files["bin/fat32.img"] = make_image(program, staged)
    files["bin/std-smoke"] = runner.read_bytes()
    files["etc/autoexec"] = b"ruststd\n"
    repack(initrd, files)


def drop_compressed_initrd(kumo):
    """Nijigumo prefers initrd.img.zst when nijigumo.conf names it: a staged raw initrd
    would never be seen. Remove the compressed copy and its three manifest keys."""
    conf = kumo / "nijigumo.conf"
    if conf.is_file():
        keys = {"initrd_zstd", "initrd_zstd_sha256", "initrd_size"}
        conf.write_text("".join(line for line in conf.read_text().splitlines(keepends=True)
                                if line.partition("=")[0].strip() not in keys))
    (kumo / "initrd.img.zst").unlink(missing_ok=True)


def find_status(text, token):
    """The program's wait status from a console transcript: exactly one well-formed record."""
    matches = re.findall(r"NIMBUS-STATUS " + re.escape(token) + r" ([0-9]{1,3})(?=\r?\n|$)", text)
    if len(matches) == 1 and int(matches[0]) <= 255:
        return int(matches[0])
    return None if not matches else -1


def positive_timeout(parser, value):
    if not math.isfinite(value) or value <= 0:
        parser.error("--timeout must be a positive finite number")
