#!/usr/bin/env python3
#J983_r50_001
"""PLAN/031 S1: SAGE's own `sage_gpu_test` in the Orange Pi GPU slot, on Mali through panvk.

  (default)     build SAGE out of tree with the published NIMBUS SDK, then link its
                sage_gpu_test object (main renamed sage_gpu_test_main) and SAGE's archives into
                a GPU client around toolchain/mesa/sage-vk.c.
  --present     S1b: the same client also holds SAGE's Vulkan pong frame in view 1 on HDMI
                (adds the etc/gpu-lane `view` marker when staged).
  --stage DIR   as scripts/mesa-device-metal.py --stage: a KUMO_CONSOLE_LOGLEVEL=6 image copy in
                DIR (which must not exist) with only bin/gpu-client (and the marker) replaced.
  --check LOG   check a tio log of the board's boot for the S1 lines, in order.
  --metal OUT   stage into OUT/stage, netboot it on the OPI5 (pxehost + tio, as the media proof
                does: the staged initrd is recompressed, since stage() keeps the built image's
                stale initrd.img.zst), wait for the green or FAILED line, then --check
                OUT/serial.log.

SAGE's repository is only read (PLAN/031 D6): its build goes to --sage-build, and the SAGE HEAD
and dirty-file count are recorded beside the client. No download, image installation or reset.
— TEAL
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import time

ROOT = Path(__file__).resolve().parent.parent
TOOL = ROOT / "toolchain/mesa"
SAGE = Path("/Volumes/V93/sage")
SDK = Path("/Volumes/V93/nimbus-sdk/current")
# CRUX's build-kumo-sdk cache options (r49 sage-rebuild-001).
CMAKE_OPTIONS = ["-DCMAKE_BUILD_TYPE=RelWithDebInfo", "-DSAGE_BUILD_TESTS=ON", "-DSAGE_CXX_NO_EXCEPTIONS_RTTI=ON",
                 "-DSAGE_ENABLE_PTHREADS=ON", "-DSAGE_MINIAUDIO_NO_DEVICE_IO=ON", "-DSAGE_PHYSICS_BACKEND=JOLT",
                 "-DSAGE_ESHI_RUNTIME_TRANSPILE=OFF", "-DSAGE_USE_OPENMP=OFF"]
TEST_OBJECT = "CMakeFiles/sage_gpu_test.dir/tests/sage_gpu_test.c.obj"
WRAPS = ["sage_gpu_device_create", "sage_gpu_texture_readback_rgba8",
         "printf", "fprintf", "vfprintf", "puts", "fputs", "fwrite",
         # Named only on refusal (sage-vk.c SAGE_TRACE).
         "sage_gpu_texture_create", "sage_gpu_shader_create", "sage_gpu_render_pass_create",
         "sage_gpu_graphics_pipeline_create", "sage_gpu_frame_begin", "sage_gpu_cmd_begin_render_pass",
         "sage_gpu_cmd_bind_pipeline", "sage_gpu_cmd_push_constants", "sage_gpu_cmd_draw",
         "sage_gpu_cmd_end_render_pass", "sage_gpu_frame_end"]

DRIVER_ANY = ["drv-gpu: client group 1 leases CSG0"]
S1 = ["SAGE-S1 device: the session's Mali offered to panvk; SAGE's sage_gpu_test runs unchanged",
      "sage_gpu_test: Vulkan device = Mali-G610",
      "sage_gpu_test: Vulkan vs Ink parity: max_diff=",
      # Once: a poisoned kmod closes the device a second time (sage-vk.c traced_device_close).
      "SAGE-S1 close: the kmod closed the session device after ",
      "sage_gpu_test: all checks passed",
      "SAGE-S1 result: sage_gpu_test returned 0; 1 Vulkan request(s) hooked, 1 Vulkan device(s) created, "
      "1 Vulkan frame(s) kept, 0 DRM call(s)"]
PROOFS = {
    "s1a": dict(
        defines=["-DSAGE_S1_MAIN=1"], out="sage-s1a-metal", marker=None,
        begin="SAGE-S1 metal begin", lines=S1,
        green=("SAGE-S1 metal green: SAGE's sage_gpu_test passed on Mali, its Vulkan pong frame within 1 LSB of "
               "its Ink render, and clean teardown"),
        driver=[], driver_any=DRIVER_ANY, absent=["drv-gpu: AS1 fault", "CHECK failed", "SAGE-S1 refusal"], after=None),
    "s1b": dict(
        defines=["-DSAGE_S1_PRESENT_MAIN=1"], out="sage-s1b-metal", marker=b"view\n",
        begin="SAGE-S1b metal present begin", boot=["sora: gpu-lane marker selects the view lane"],
        lines=["SAGE-S1b lane: view 1 channel and surface received over V, S, N; the native producer is not used",
               *S1,
               "SAGE-S1b frame: 160x90 Vulkan pong frame scaled to 224x126 at (16,1) in view 1; RGBA8 word sum 0x",
               "SAGE-S1b copy: 32768 RGBA8 pixels written to view 1's surface as top-down XRGB8888 in Vulkan's "
               "orientation in ",
               "SAGE-S1b present: 15 of 15 presents accepted with FULL damage; retired=",
               "SAGE-S1b release: view 1 channel and surface closed"],
        green=("SAGE-S1b metal present green: SAGE's Vulkan pong frame from Mali was held in view 1 on HDMI and "
               "every present was accepted"),
        tail=["gpu-client: client exited; view lane returns view 1 to Sora, no regrant"],
        driver=[], driver_any=DRIVER_ANY, absent=["drv-gpu: AS1 fault", "CHECK failed", "SAGE-S1 refusal"], after=None),
}


def module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    loaded = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(loaded)
    return loaded


def run(command, **kwargs):
    print("+", " ".join(str(part) for part in command), flush=True)
    return subprocess.run([str(part) for part in command], check=True, **kwargs)


def build_sage(build):
    """SAGE out of tree against the published SDK; returns its provenance."""
    head = subprocess.check_output(["git", "-C", SAGE, "rev-parse", "HEAD"], text=True).strip()
    dirty = subprocess.check_output(["git", "-C", SAGE, "status", "--porcelain", "--untracked-files=no"],
                                    text=True).splitlines()
    sdk = os.readlink(SDK)
    run(["cmake", "-S", SAGE, "-B", build, "-G", "Ninja",
         f"-DCMAKE_TOOLCHAIN_FILE={SDK}/share/cmake/nimbus.toolchain.cmake", *CMAKE_OPTIONS])
    run(["cmake", "--build", build, "--target", "sage_gpu_test"])
    return {"sage_head": head, "sage_dirty_files": len(dirty), "sdk": sdk}


def link_inputs(build, out):
    """sage_gpu_test's object with `main` renamed, and its archives in CMake's order."""
    ninja = (build / "build.ninja").read_text().splitlines()
    rule = next(i for i, line in enumerate(ninja) if line.startswith("build sage_gpu_test:"))
    libraries = next(line for line in ninja[rule:rule + 8] if line.strip().startswith("LINK_LIBRARIES ="))
    archives = [build / name for name in libraries.split("=", 1)[1].split()]
    assert archives and all(path.suffix == ".a" and path.exists() for path in archives), archives
    obj = out / "sage_gpu_test.o"
    out.mkdir(parents=True, exist_ok=True)
    run(["llvm-objcopy", "--redefine-sym", "main=sage_gpu_test_main", build / TEST_OBJECT, obj])
    # SAGE's renderer and Jolt are C++; the SDK's own C++ runtime is what they were built for.
    runtime = [SDK / "relibc/lib" / name for name in ("libc++.a", "libc++abi.a", "libunwind.a")]
    return obj, archives, runtime


def netboot(out, proof, metal_module):
    """Netboot OUT/stage on the OPI5 and capture its serial log in OUT/serial.log."""
    ns3 = module("ns3", ROOT / "scripts/native-shell-ns3-smoke.py")
    tftp = out / "tftp"
    shutil.copytree(out / "stage", tftp)
    initrd, zst = tftp / "EFI/KUMO/initrd.img", tftp / "EFI/KUMO/initrd.img.zst"
    run(["zstd", "-6", "-q", "-f", "-o", zst, initrd])
    conf = tftp / "EFI/KUMO/nijigumo.conf"
    lines = [line for line in conf.read_text().splitlines()
             if not line.startswith(("initrd_zstd", "initrd_size"))]
    lines += [r"initrd_zstd = \EFI\KUMO\initrd.img.zst", f"initrd_zstd_sha256 = {ns3.sha256(zst)}",
              f"initrd_size = {initrd.stat().st_size}"]
    conf.write_text("\n".join(lines) + "\n")
    shutil.copyfile(tftp / "EFI/BOOT/BOOTAA64.EFI", tftp / "bootaa64.efi")
    console = ns3.Opi5Console(tftp, out, Path("/Volumes/V93/kumo/build/tools/pxehost-kumo"))
    try:
        text = console.wake_and_wait_login(timeout=240.0)
        sizes = re.findall(r"initrd zstd\s*:\s*(\d+) ->", text)
        if not sizes or int(sizes[-1]) != zst.stat().st_size:
            raise RuntimeError(f"the board did not netboot this proof's image (initrd zstd "
                               f"{sizes[-1] if sizes else 'not seen'}, ours {zst.stat().st_size})")
        deadline = time.monotonic() + 300.0
        while time.monotonic() < deadline:
            text = console.text()
            if proof["green"] in text or "TOWER" in text or re.search(r"SAGE-S1b? metal (present )?FAILED", text):
                break
            time.sleep(1.0)
        # The client's tail (release, exit) follows the green line.
        time.sleep(20.0)
    finally:
        console.close()
    metal_module.check(out / "serial.log", proof)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--present", action="store_true", help="S1b: hold SAGE's Vulkan frame on HDMI")
    parser.add_argument("--sage-build", type=Path, default=ROOT / "build/proofs/sage-s1/sage")
    parser.add_argument("--stage", type=Path)
    parser.add_argument("--check", type=Path)
    parser.add_argument("--metal", type=Path)
    args = parser.parse_args()
    proof = PROOFS["s1b" if args.present else "s1a"]
    metal = module("mesa_device_metal", ROOT / "scripts/mesa-device-metal.py")
    if args.check:
        metal.check(args.check, proof)
        return
    smoke = module("mesa_device_smoke", ROOT / "scripts/mesa-device-smoke.py")
    build = args.sage_build.resolve()
    provenance = build_sage(build)
    out = ROOT / "build/proofs" / proof["out"]
    obj, archives, runtime = link_inputs(build, out)
    extra = dict(includes=[SAGE / "include"], objects=[obj], archives=[*archives, *runtime], wraps=WRAPS,
                 inputs=[obj, *archives, *runtime, Path(__file__)])
    elf = smoke.build("sage-vk", out, TOOL / "device-metal-crt0.S", defines=proof["defines"],
                      runtime="device-metal", vk=True, extra=extra)
    digest = hashlib.sha256(elf.read_bytes()).hexdigest()
    container = smoke.CONTAINER
    image = subprocess.check_output(["docker", "inspect", "--format", "{{.Image}}", container], text=True).strip()
    (out / "SAGE-PROVENANCE.json").write_text(json.dumps({**provenance, "gpu_client_sha256": digest,
                                                          "mesa_container": container, "mesa_image": image,
                                                          "archives": [str(path) for path in archives]},
                                                         indent=2) + "\n")
    print(f"SAGE-S1 client compile/link green: {elf} sha256 {digest}; SAGE {provenance['sage_head'][:12]} "
          f"({provenance['sage_dirty_files']} dirty files), SDK {provenance['sdk']}")
    if args.metal:
        assert not args.metal.exists(), f"refusing to reuse {args.metal}"
        args.metal.mkdir(parents=True)
        metal.stage(args.metal / "stage", elf, proof["marker"])
        netboot(args.metal, proof, metal)
    elif args.stage:
        metal.stage(args.stage, elf, proof["marker"])


if __name__ == "__main__":
    main()
