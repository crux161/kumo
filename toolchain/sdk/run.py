#!/usr/bin/env python3
#J970_r36_001
#J971_r37_009
"""Boot the SDK launcher, reap the selected program, and report its actual wait status."""
import argparse, os, pathlib, shutil, subprocess, sys, tempfile, time

SDK = pathlib.Path(__file__).resolve().parent.parent
sys.path.insert(0, str(SDK / "libexec"))
import nimbus_stage as stage  # J970_r36_001: shared with nimbus-deploy

def main():
    parser = argparse.ArgumentParser(description="Run a program on QEMU and return its wait status")
    parser.add_argument("--fs", action="store_true", help="grant disposable scratch storage")
    parser.add_argument("--file", action="append", default=[], metavar="HOST:GUEST", help="stage a file and grant scratch storage")
    parser.add_argument("--timeout", type=float, default=90, help="boot + program timeout in seconds (exit 124)")
    parser.add_argument("program")
    options, arguments = stage.split_arguments(parser, sys.argv[1:])
    stage.positive_timeout(parser, options.timeout)
    elf, program = stage.read_program(parser, options.program)
    argv = [elf.name, *arguments]
    packed = stage.pack_argv(parser, argv)
    token = stage.new_token()
    staged = stage.read_staged(parser, options.file)
    grant_fs = options.fs or bool(staged)
    staged["/RUN.CFG"] = stage.run_config(token, grant_fs, argv, packed)
    qemu = shutil.which("qemu-system-aarch64")
    if not qemu:
        parser.error("qemu-system-aarch64 is required")
    firmware = pathlib.Path(os.environ.get("KUMO_QEMU_FIRMWARE",
        str(pathlib.Path(qemu).resolve().parent.parent / "share/qemu")))
    code, variables = firmware / "edk2-aarch64-code.fd", firmware / "edk2-arm-vars.fd"
    if not code.is_file() or not variables.is_file():
        parser.error(f"EDK2 firmware missing under {firmware}")
    if not (SDK / "libexec/nimbus-runner.elf").is_file():
        parser.error("SDK is missing libexec/nimbus-runner.elf")
    work = pathlib.Path(tempfile.mkdtemp(prefix="nimbus-run-"))
    process = None
    result = 125
    failure = "no valid program status record"
    try:
        shutil.copytree(SDK / "boot", work / "esp")
        stage.stage_initrd(SDK, work / "esp/EFI/KUMO/initrd.img", program, staged)
        shutil.copyfile(variables, work / "vars.fd")
        serial = work / "serial.log"
        command = [qemu, "-machine", "virt,gic-version=3", "-cpu", "cortex-a72", "-m", "2048",
                   "-display", "none", "-monitor", "none", "-serial", f"file:{serial}",
                   "-drive", f"if=pflash,format=raw,file={code},readonly=on",
                   "-drive", f"if=pflash,format=raw,file={work / 'vars.fd'}",
                   "-drive", f"file=fat:rw:{work / 'esp'},format=raw,if=virtio",
                   "-device", "virtio-rng-pci", "-net", "none"]
        with (work / "qemu.log").open("w") as error:
            process = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=error)
            deadline = time.monotonic() + options.timeout
            while time.monotonic() < deadline:
                text = serial.read_text(errors="replace") if serial.exists() else ""
                status = stage.find_status(text, token)
                if status is not None:
                    if status >= 0:
                        result = status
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
