#!/usr/bin/env python3
"""kumo-run: boot one program ELF on QEMU from this SDK alone.

Repacks the SDK's base initrd with `bin/<name>` and a one-line autoexec, stages the ESP
with the SDK's Nijigumo loader and kernel, and streams the serial transcript. Exit 0
when the boot completes with no TOWER, 1 otherwise.
"""
import argparse, os, pathlib, shutil, struct, subprocess, sys, tempfile, time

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
    original = initrd.read_bytes()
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
    parser = argparse.ArgumentParser(description="Run an SDK program on QEMU")
    parser.add_argument("--fs", action="store_true", help="grant a disposable scratch filesystem")
    parser.add_argument("program")
    parser.add_argument("arguments", nargs=argparse.REMAINDER)
    options = parser.parse_args()
    grant_fs = options.fs
    elf = pathlib.Path(options.program).resolve()
    if not elf.is_file():
        print(f"kumo-run: no such program: {elf}", file=sys.stderr)
        return 2
    name = elf.name if not any(c.isspace() for c in elf.name) else "sdk-program"
    qemu = shutil.which("qemu-system-aarch64")
    if not qemu:
        print("kumo-run: qemu-system-aarch64 is required", file=sys.stderr)
        return 2
    firmware = pathlib.Path(os.environ.get("KUMO_QEMU_FIRMWARE",
        str(pathlib.Path(qemu).resolve().parent.parent / "share/qemu")))
    code = firmware / "edk2-aarch64-code.fd"
    vars_template = firmware / "edk2-arm-vars.fd"
    if not code.is_file() or not vars_template.is_file():
        print(f"kumo-run: EDK2 firmware missing under {firmware}", file=sys.stderr)
        return 2
    work = pathlib.Path(tempfile.mkdtemp(prefix="kumo-run-"))
    shutil.copytree(SDK / "boot", work / "esp")
    initrd = work / "esp/EFI/KUMO/initrd.img"
    files = unpack(initrd.read_bytes())
    arguments = options.arguments
    # Sora's existing launcher consumes whitespace-separated words, without shell quoting.
    if any(not arg or any(c.isspace() for c in arg) for arg in arguments):
        print("nimbus-run: empty arguments and whitespace in arguments are unsupported", file=sys.stderr)
        shutil.rmtree(work, ignore_errors=True)
        return 2
    if grant_fs:
        sys.path.insert(0, str(SDK / "libexec"))
        from nimbus_scratch import make_image
        files["bin/fat32.img"] = make_image(elf.read_bytes())
        files["bin/std-smoke"] = elf.read_bytes()
        command = ["ruststd", *arguments]
    else:
        files[f"bin/{name}"] = elf.read_bytes()
        command = ["run", name, *arguments]
    files["etc/autoexec"] = (" ".join(command) + "\n").encode()
    repack(initrd, files)
    shutil.copyfile(vars_template, work / "vars.fd")
    serial = work / "serial.log"
    command = [qemu, "-machine", "virt,gic-version=3", "-cpu", "cortex-a72",
               "-m", "2048", "-display", "none", "-monitor", "none",
               "-serial", f"file:{serial}",
               "-drive", f"if=pflash,format=raw,file={code},readonly=on",
               "-drive", f"if=pflash,format=raw,file={work / 'vars.fd'}",
               "-drive", f"file=fat:rw:{work / 'esp'},format=raw,if=virtio",
               "-net", "none"]
    process = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    started = time.monotonic()
    ok = False
    while time.monotonic() - started < 90:
        time.sleep(0.25)
        text = serial.read_text(errors="replace") if serial.exists() else ""
        if "TOWER" in text:
            break
        if "autoexec: done" in text or "INDRA login:" in text:
            ok = True
            break
    process.terminate()
    try:
        process.wait(timeout=5)
    except subprocess.TimeoutExpired:
        process.kill(); process.wait()
    text = serial.read_text(errors="replace") if serial.exists() else ""
    print(text)
    shutil.rmtree(work, ignore_errors=True)
    return 0 if ok and "TOWER" not in text else 1

if __name__ == "__main__":
    sys.exit(main())
