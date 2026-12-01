#!/usr/bin/env python3
"""Boot the SDK launcher, reap the selected program, and report its actual wait status."""
import argparse, math, os, pathlib, re, secrets, shutil, struct, subprocess, sys, tempfile, time

SDK = pathlib.Path(__file__).resolve().parent.parent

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
    # Names came from the original table; a new entry appends its name here.
    for i, name in enumerate(names):
        encoded = name.encode()
        out[16 + i * 80:16 + i * 80 + len(encoded)] = encoded
    initrd.write_bytes(out)

def main():
    parser = argparse.ArgumentParser(description="Run a program on QEMU and return its wait status")
    parser.add_argument("--fs", action="store_true", help="grant disposable scratch storage")
    parser.add_argument("--file", action="append", default=[], metavar="HOST:GUEST", help="stage a file and grant scratch storage")
    parser.add_argument("--timeout", type=float, default=90, help="boot + program timeout in seconds (exit 124)")
    parser.add_argument("program")
    given = sys.argv[1:]
    split = given.index("--") if "--" in given else len(given)
    options, arguments = parser.parse_known_args(given[:split])
    arguments += given[split + 1:] if split < len(given) else []
    if not math.isfinite(options.timeout) or options.timeout <= 0:
        parser.error("--timeout must be a positive finite number")
    elf = pathlib.Path(options.program).resolve()
    if not elf.is_file():
        parser.error(f"no such program: {elf}")
    program = elf.read_bytes()
    if program[:6] != b"\x7fELF\x02\x01" or len(program) > 64 * 1024 * 1024:
        parser.error("program must be an ELF64 little-endian image of at most 64 MiB")
    argv = [elf.name, *arguments]
    packed = b"".join(arg.encode() + b"\0" for arg in argv)
    if len(argv) > 16 or len(packed) + 4 > 256 or any("\0" in arg for arg in argv):
        parser.error("target argv limit is 16 strings / 256 packed bytes")
    token = secrets.token_hex(16)
    staged = {}
    reserved = {"/run.cfg", "/smoke.elf"}
    for spec in options.file:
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
    if sum(map(len, staged.values())) > 64 * 1024 * 1024:
        parser.error("staged files exceed 64 MiB")
    grant_fs = options.fs or bool(staged)
    staged["/RUN.CFG"] = struct.pack("<8s32sII", b"NMBRUN01", token.encode(), int(grant_fs), len(argv)) + packed
    qemu = shutil.which("qemu-system-aarch64")
    if not qemu:
        parser.error("qemu-system-aarch64 is required")
    firmware = pathlib.Path(os.environ.get("KUMO_QEMU_FIRMWARE",
        str(pathlib.Path(qemu).resolve().parent.parent / "share/qemu")))
    code, variables = firmware / "edk2-aarch64-code.fd", firmware / "edk2-arm-vars.fd"
    if not code.is_file() or not variables.is_file():
        parser.error(f"EDK2 firmware missing under {firmware}")
    runner = SDK / "libexec/nimbus-runner.elf"
    if not runner.is_file():
        parser.error("SDK is missing libexec/nimbus-runner.elf")
    work = pathlib.Path(tempfile.mkdtemp(prefix="nimbus-run-"))
    process = None
    result = 125
    failure = "no valid program status record"
    try:
        shutil.copytree(SDK / "boot", work / "esp")
        initrd = work / "esp/EFI/KUMO/initrd.img"
        files = unpack(initrd.read_bytes())
        sys.path.insert(0, str(SDK / "libexec"))
        from nimbus_scratch import make_image
        files["bin/fat32.img"] = make_image(program, staged)
        files["bin/std-smoke"] = runner.read_bytes()
        files["etc/autoexec"] = b"ruststd\n"
        repack(initrd, files)
        shutil.copyfile(variables, work / "vars.fd")
        serial = work / "serial.log"
        command = [qemu, "-machine", "virt,gic-version=3", "-cpu", "cortex-a72", "-m", "2048",
                   "-display", "none", "-monitor", "none", "-serial", f"file:{serial}",
                   "-drive", f"if=pflash,format=raw,file={code},readonly=on",
                   "-drive", f"if=pflash,format=raw,file={work / 'vars.fd'}",
                   "-drive", f"file=fat:rw:{work / 'esp'},format=raw,if=virtio", "-net", "none"]
        with (work / "qemu.log").open("w") as error:
            process = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=error)
            deadline = time.monotonic() + options.timeout
            while time.monotonic() < deadline:
                text = serial.read_text(errors="replace") if serial.exists() else ""
                matches = re.findall(r"NIMBUS-STATUS " + token + r" ([0-9]{1,3})(?=\r?\n|$)", text)
                if matches:
                    if len(matches) == 1 and int(matches[0]) <= 255:
                        result = int(matches[0])
                        failure = None
                    break
                if process.poll() is not None:
                    break
                time.sleep(0.1)
            else:
                result = 124
                failure = "timeout"
        if serial.exists():
            print(serial.read_text(errors="replace"), end="")
        if failure:
            print("nimbus-run: " + failure, file=sys.stderr)
            print((work / "qemu.log").read_text(), file=sys.stderr)
        return result
    finally:
        if process is not None and process.poll() is None:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
