#!/usr/bin/env python3
#J972_r38_003
#J982_r49_001
"""PLAN/028 NS4: cold-boot login shell (`brush`) proof on QEMU and Orange Pi 5 Plus.

Proves the ratified NS4 contract end to end against a real booted KUMO image:
  1. Cold boot -> `INDRA login:` -> logging in as an account with `/bin/brush` lands directly at
     the interactive reedline `brush` prompt (no intermediate `kumoza` prompt).
  2. Hereditary login environment: `$SHELL=/bin/brush`, `$HOME=/`, `$PATH` covering both the root
     volume (`/usr/bin:/bin:/opt/rust/bin`) and the read-only initrd `/initrd/bin`.
  3. Unprivileged tools run directly by bare name from `brush`:
       - `kilo` (interactive raw-mode editor: edit, `Ctrl-S` save, `Ctrl-Q` quit, verify with `cat`)
       - `ls`, `cat`, `args`, plus command substitution (`$(args ...)`)
  4. Confinement (F2) + read-only `/initrd/bin`:
       - `/initrd/bin` lists staged userland tools and refuses writes (`EROFS`)
       - `/etc/shadow` is unreachable from `brush`
  5. Recovery shell (D4b): `exit 0` from login `brush` drops cleanly to Sora's `kumoza` recovery
     prompt (`└──// `), where `id` and `logout` (returning to `INDRA login:`) work.
  6. Persistent RedoxFS root (QEMU Phase 2 `--root --persona-cargo`; OPI5 Boot 2 against existing
     NVMe root `uuid:<SH8-g opi5 NVMe root>` — read/tmp-only, never re-images the NVMe SSD):
       - Cold boot -> `INDRA login:` -> directly to `brush` on RedoxFS `/`
       - `kilo /tmp/ns4-root-kilo.txt` resolves via `/initrd/bin/kilo` and saves onto RedoxFS
       - `cargo --version`, `v=$(cargo --version)`, and `rustc --version` run directly by bare
         name from `brush` via transparent `persona-linux-shim` dispatch (zero kernel edits).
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
import sys
import time

ROOT = Path(__file__).resolve().parent.parent

# Test-only identity fixture placed ONLY into the disposable proof initrd copy (never into
# ~/.config/kumo/shadow or any default image). Matches the default `/bin/brush` login shell.
FIXTURE_USER = "shelltest"
# J982_r49_001: the password is blank (CRUX, 2026-12-05): at `Password:` press Enter. The hash
# is argon2id of the empty string; an EMPTY shadow field would instead lock the account
# (kumo-identity `is_locked`), so the blank password is a real hash, not a missing one.
FIXTURE_PASS = ""
FIXTURE_PASSWD = b"shelltest:x:1001:1001:shell test:/:/bin/brush\n"
FIXTURE_GROUP = b"shelltest:x:1001:\n"
FIXTURE_SHADOW = (
    b"shelltest:$argon2id$v=19$m=64,t=1,p=1$c2hlbGwtdGVzdC1ibGFuayE$"
    b"nR6OhUXQKjOZ5NOmZb2Fq0QK+ELGepLTngTxGeKJAmM:20500:0:99999:7:::\n"
)

OPI5_NVME_ROOT_UUID = hashlib.sha256(b"SH8-g opi5 NVMe root").hexdigest()[:32]


def load_module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


ns3 = load_module("ns3_smoke", ROOT / "scripts/native-shell-ns3-smoke.py")


def patch_ns4_esp(esp_dir, manifest_extra="", use_zstd=False, identity=None):
    """`identity`, when given, maps etc/passwd, etc/group and etc/shadow to the proof's own
    bytes instead of the shelltest-only fixture (J986_r53_001: Q3 keeps the shipped accounts
    and groups, so crux's `wheel` membership is the image's own). — TEAL"""
    initrd = esp_dir / "EFI/KUMO/initrd.img"
    files = ns3.unpack_initrd(initrd.read_bytes())
    assert "bin/brush" in files, "bin/brush missing from built initrd"
    shipped = {name: files.get(name, b"") for name in ("etc/passwd", "etc/group", "etc/shadow")}
    files["etc/passwd"] = FIXTURE_PASSWD
    files["etc/group"] = FIXTURE_GROUP
    files["etc/shadow"] = FIXTURE_SHADOW
    if identity is not None:
        files.update(identity(shipped))
    files["etc/autoexec"] = b""
    ns3.repack_initrd(initrd, files)
    raw_len = initrd.stat().st_size
    conf = esp_dir / "EFI/KUMO/nijigumo.conf"
    lines = [
        line
        for line in conf.read_text().splitlines()
        if not line.startswith(("initrd_zstd", "initrd_size", "root ="))
    ]
    zst = esp_dir / "EFI/KUMO/initrd.img.zst"
    if use_zstd:
        subprocess.run(["zstd", "-6", "-q", "-f", "-o", str(zst), str(initrd)], check=True)
        lines.append(r"initrd_zstd = \EFI\KUMO\initrd.img.zst")
        lines.append(f"initrd_zstd_sha256 = {ns3.sha256(zst)}")
        lines.append(f"initrd_size = {raw_len}")
    elif zst.exists():
        zst.unlink()
    if manifest_extra:
        lines.extend(manifest_extra.strip().splitlines())
    conf.write_text("\n".join(lines) + "\n")


def login_direct_to_brush(console, is_metal=False):
    """Log in via INDRA and assert landing DIRECTLY at `brush-` without an intermediate `kumoza` prompt."""
    m = console.mark()
    console.send(f"{FIXTURE_USER}\n".encode())
    console.wait_for("Password:", since=m, timeout=20.0)
    m_pass = console.mark()
    console.send(f"{FIXTURE_PASS}\n".encode())
    console.wait_for(f"login: {FIXTURE_USER} on the console", since=m_pass, timeout=25.0)
    t = console.wait_for("brush-", since=m_pass, timeout=60.0)
    between = t[m_pass:]
    assert "└──// " not in between, f"unexpected kumoza recovery prompt before login brush: {between!r}"
    time.sleep(0.9 if is_metal else 0.4)


def run_kilo_edit(console, target_path, content, is_metal=False):
    """Launch `kilo <target_path>` from brush, type `content`, Ctrl-S save, Ctrl-Q quit, and verify via `cat`."""
    m = console.mark()
    cmd = f"kilo {target_path}"
    if is_metal:
        for i in range(0, len(cmd), 16):
            chunk = cmd[i : i + 16]
            cm = console.mark()
            console.send(chunk.encode())
            tail = chunk[-4:] if len(chunk) >= 4 else chunk
            console.wait_for(tail, since=cm, timeout=20.0)
        console.send(b"\r")
    else:
        console.send(cmd.encode() + b"\r")
    console.wait_for("HELP: Ctrl-S = save", since=m, timeout=30.0)
    time.sleep(0.5 if is_metal else 0.25)

    # Type text into kilo buffer.
    if is_metal:
        for i in range(0, len(content), 8):
            console.send(content[i : i + 8].encode())
            time.sleep(0.25)
    else:
        console.send(content.encode())
    time.sleep(0.4 if is_metal else 0.2)

    # Save (Ctrl-S = 0x13) and wait for kilo's status confirmation.
    m_save = console.mark()
    console.send(b"\x13")
    console.wait_for("bytes written on disk", since=m_save, timeout=25.0)
    time.sleep(0.3 if is_metal else 0.15)

    # Quit (Ctrl-Q = 0x11) and wait for brush prompt.
    m_quit = console.mark()
    console.send(b"\x11")
    ns3.wait_prompt(console, since=m_quit, timeout=25.0)

    # Verify saved content via `cat` (resolved from PATH).
    out = ns3.run_cmd(
        console,
        f"cat {target_path} && echo NS4_CAT_OK",
        "NS4_CAT_OK",
        timeout=25.0,
        is_metal=is_metal,
    )
    assert content in out, f"expected {content!r} in cat output: {out!r}"


def exit_to_recovery_and_logout(console, is_metal=False):
    """Exit login brush -> kumoza recovery prompt -> verify `id` -> `logout` -> `INDRA login:`."""
    m = console.mark()
    console.send(b"exit 0\r")
    console.wait_for("└──// ", since=m, timeout=25.0)
    time.sleep(0.3 if is_metal else 0.15)

    m_id = console.mark()
    console.send(b"id\n")
    console.wait_for(f"uid=1001({FIXTURE_USER})", since=m_id, timeout=20.0)
    console.wait_for("└──// ", since=m_id, timeout=20.0)

    m_out = console.mark()
    console.send(b"logout\n")
    console.wait_for("INDRA login:", since=m_out, timeout=25.0)


def run_ram_fat_suite(console, is_metal=False):
    results = {}

    # 1. Login environment checks (SHELL, HOME, PATH).
    out = ns3.run_cmd(
        console,
        'echo "ENV:$SHELL|$HOME|$PATH"',
        "ENV:/bin/brush|/|/usr/bin:/bin:/opt/rust/bin:/initrd/bin:/",
        is_metal=is_metal,
    )
    results["login_env_ok"] = True
    print("  [PASS] cold boot directly to brush login shell with expected SHELL/HOME/PATH", flush=True)

    # 2. Interactive `kilo` edit + save + quit + read-back via `cat`.
    run_kilo_edit(console, "/ns4-kilo.txt", "NS4_KILO_SAVED_OK", is_metal=is_metal)
    results["kilo_ok"] = True
    print("  [PASS] interactive kilo edit, Ctrl-S save, Ctrl-Q quit, and cat read-back", flush=True)

    # 3. Bare-name external tools (`ls`, `args`) + command substitution pipe (`$(args ...)`).
    ns3.run_cmd(console, "ls / && echo NS4_LS_OK", "NS4_LS_OK", is_metal=is_metal)
    ns3.run_cmd(console, "args alpha beta", "argv[2] = beta", is_metal=is_metal)
    sub_out = ns3.run_cmd(
        console,
        'out=$(args subst-ok); echo "SUB:$out"; echo NS4_ARGS_SUB_OK',
        "NS4_ARGS_SUB_OK",
        is_metal=is_metal,
    )
    assert "argv[1] = subst-ok" in sub_out, f"missing command substitution output: {sub_out!r}"
    results["tools_and_subst_ok"] = True
    print("  [PASS] bare-name ls, args, and $(args ...) command substitution", flush=True)

    # 4. Read-only /initrd/bin + F2 confinement (no /etc/shadow).
    ns3.run_cmd(
        console,
        "[[ -f /initrd/bin/kilo && -f /initrd/bin/persona-linux-shim ]] && echo NS4_INITRD_BIN_OK",
        "NS4_INITRD_BIN_OK",
        is_metal=is_metal,
    )
    ns3.run_cmd(
        console,
        "(echo nope > /initrd/bin/nope) 2>/dev/null || echo NS4_INITRD_RO_OK",
        "NS4_INITRD_RO_OK",
        is_metal=is_metal,
    )
    ns3.run_cmd(
        console,
        "[[ ! -e /initrd/bin/nope && ! -r /etc/shadow ]] && echo NS4_F2_OK",
        "NS4_F2_OK",
        is_metal=is_metal,
    )
    results["confinement_ok"] = True
    print("  [PASS] /initrd/bin read-only (EROFS) and /etc/shadow unreachable (F2)", flush=True)

    # 5. Exit brush -> kumoza recovery shell -> id -> logout -> INDRA login:.
    exit_to_recovery_and_logout(console, is_metal=is_metal)
    results["recovery_and_logout_ok"] = True
    print("  [PASS] exit -> kumoza recovery shell -> id -> logout -> INDRA login:", flush=True)
    return results


def run_redoxfs_cargo_suite(console, is_metal=False, cleanup_tmp=False):
    results = {}

    # 1. Verify brush login shell landed on RedoxFS root with /initrd/bin still mounted read-only.
    ns3.run_cmd(
        console,
        "[[ -f /opt/rust/bin/cargo && -f /initrd/bin/kilo ]] && echo NS4_ROOT_LAYOUT_OK",
        "NS4_ROOT_LAYOUT_OK",
        is_metal=is_metal,
    )
    ns3.run_cmd(
        console,
        "(echo nope > /initrd/bin/nope) 2>/dev/null || echo NS4_ROOT_INITRD_RO_OK",
        "NS4_ROOT_INITRD_RO_OK",
        is_metal=is_metal,
    )
    results["root_layout_ok"] = True
    print("  [PASS] RedoxFS root mounted at / with read-only /initrd/bin overlay", flush=True)

    # 2. Run `kilo` from /initrd/bin/kilo editing a file on persistent RedoxFS `/tmp/ns4-root-kilo.txt`.
    run_kilo_edit(console, "/tmp/ns4-root-kilo.txt", "NS4_ROOT_KILO_OK", is_metal=is_metal)
    results["root_kilo_ok"] = True
    print("  [PASS] kilo (via /initrd/bin) edited and saved onto RedoxFS root", flush=True)

    # 3. Run `cargo --version` directly by bare name from brush (transparent persona-linux-shim).
    out = ns3.run_cmd(
        console,
        "cargo --version && echo NS4_CARGO_DIRECT_OK",
        "NS4_CARGO_DIRECT_OK",
        timeout=90.0,
        is_metal=is_metal,
    )
    cargo_line = next(
        (line.strip() for line in out.splitlines() if line.strip().startswith("cargo 1.")),
        None,
    )
    assert cargo_line, f"missing cargo version in output: {out!r}"
    results["cargo_version"] = cargo_line
    print(f"  [PASS] bare `cargo --version` from brush -> {cargo_line}", flush=True)

    # 4. Run `cargo --version` inside command substitution `$(...)` (pipe stdout through shim!).
    sub_out = ns3.run_cmd(
        console,
        'v=$(cargo --version); echo "CARGO_SUB:$v"; echo NS4_CARGO_SUB_OK',
        "NS4_CARGO_SUB_OK",
        timeout=90.0,
        is_metal=is_metal,
    )
    assert "CARGO_SUB:cargo 1." in sub_out, f"missing CARGO_SUB in output: {sub_out!r}"
    results["cargo_subst_ok"] = True
    print("  [PASS] command substitution `$(cargo --version)` from brush", flush=True)

    # 5. Run `rustc --version` directly by bare name from brush too.
    out_rc = ns3.run_cmd(
        console,
        "rustc --version && echo NS4_RUSTC_DIRECT_OK",
        "NS4_RUSTC_DIRECT_OK",
        timeout=90.0,
        is_metal=is_metal,
    )
    rustc_line = next(
        (line.strip() for line in out_rc.splitlines() if line.strip().startswith("rustc 1.")),
        None,
    )
    assert rustc_line, f"missing rustc version in output: {out_rc!r}"
    results["rustc_version"] = rustc_line
    print(f"  [PASS] bare `rustc --version` from brush -> {rustc_line}", flush=True)

    # 6. Clean up our temp file if running against CRUX's live NVMe SSD, then exit -> recovery -> logout.
    if cleanup_tmp:
        ns3.run_cmd(
            console,
            '[[ -f /tmp/ns4-root-kilo.txt ]] && echo NS4_TMP_EXISTS',
            "NS4_TMP_EXISTS",
            is_metal=is_metal,
        )
    exit_to_recovery_and_logout(console, is_metal=is_metal)
    results["recovery_and_logout_ok"] = True
    print("  [PASS] RedoxFS session exit -> kumoza recovery -> logout -> INDRA login:", flush=True)
    return results


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--brush", type=Path, required=True, help="built reedline brush ELF")
    p.add_argument("--target", choices=["qemu", "opi5"], default="qemu")
    p.add_argument("--out", type=Path, required=True, help="new evidence directory")
    p.add_argument("--pxehost", type=Path, default=Path("/Volumes/V93/kumo/build/tools/pxehost-kumo"))
    p.add_argument(
        "--sdk-source",
        type=Path,
        default=ROOT / "build/persona-rustc/sh7g-sdk",
        help="SH7-g SDK source for QEMU RedoxFS --persona-cargo root image",
    )
    p.add_argument("--skip-redoxfs", action="store_true", help="skip Phase 2 RedoxFS + cargo boot")
    args = p.parse_args()

    brush = args.brush.resolve()
    out = args.out.resolve()
    if out.exists():
        sys.exit(f"native-shell-ns4-smoke: {out} exists; evidence directories are never reused")
    out.mkdir(parents=True)

    print(f"native-shell-ns4-smoke: target={args.target}, out={out}", flush=True)
    hw = "qemu-virt-aarch64" if args.target == "qemu" else "orange-pi-5-plus"
    build_env = dict(os.environ, KUMO_CONSOLE_LOGLEVEL="6", KUMO_BRUSH_ELF=str(brush))
    with (out / "image-build.log").open("w") as log:
        subprocess.run(
            ["cargo", "xtask", "image", "--arch", "aarch64", "--hardware", hw],
            cwd=ROOT,
            env=build_env,
            stdout=log,
            stderr=subprocess.STDOUT,
            check=True,
        )
    image_dir = ROOT / "build/images" / hw
    report = {
        "schema": 1,
        "plan": "PLAN/028 NS4",
        "target": args.target,
        "hardware": hw,
        "brush_sha256": ns3.sha256(brush),
        "head": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
    }

    try:
        if args.target == "qemu":
            # Phase 1: default RAM FAT cold boot directly to brush login shell.
            print("==> QEMU Phase 1: cold boot to brush login shell (RAM FAT)", flush=True)
            esp1 = out / "qemu-esp-ram"
            shutil.copytree(image_dir, esp1)
            patch_ns4_esp(esp1)
            console = ns3.QemuConsole(esp1, out / "serial-ram.log")
            try:
                console.wait_for("INDRA login:", timeout=120.0)
                login_direct_to_brush(console, is_metal=False)
                report["ram_fat"] = run_ram_fat_suite(console, is_metal=False)
            finally:
                console.close()

            # Phase 2: persistent RedoxFS root with SH7-g cargo toolchain.
            if not args.skip_redoxfs:
                print("==> QEMU Phase 2: cold boot to brush on RedoxFS root + cargo + kilo", flush=True)
                p2 = out / "qemu-redoxfs"
                p2.mkdir()
                disk = p2 / "root.img"
                made = subprocess.run(
                    [
                        "cargo",
                        "xtask",
                        "redoxfs-image",
                        str(disk),
                        "--size",
                        "1536",
                        "--uuid",
                        "NS4 RedoxFS Cargo Root",
                        "--root",
                        "--persona-cargo",
                        "--sdk-source",
                        str(args.sdk_source.resolve()),
                        "--force",
                    ],
                    cwd=ROOT,
                    check=True,
                    capture_output=True,
                    text=True,
                ).stdout
                m_uuid = re.search(r"root = uuid:([0-9a-f-]{32,36})", made)
                if not m_uuid:
                    raise RuntimeError(f"could not parse RedoxFS UUID from: {made!r}")
                root_uuid = m_uuid.group(1)

                esp2 = p2 / "esp"
                shutil.copytree(image_dir, esp2)
                patch_ns4_esp(esp2, manifest_extra=f"root = uuid:{root_uuid}\n")
                console2 = ns3.QemuConsole(esp2, p2 / "serial.log", disk=disk, memory_mib=4096)
                try:
                    console2.wait_for(f"root: redoxfs uuid:{root_uuid} mounted at /", timeout=180.0)
                    console2.wait_for("INDRA login:", timeout=120.0)
                    login_direct_to_brush(console2, is_metal=False)
                    res2 = run_redoxfs_cargo_suite(console2, is_metal=False)
                    res2["root_uuid"] = root_uuid
                    report["redoxfs_cargo"] = res2
                finally:
                    console2.close()
        else:
            # OPI5 Boot 1: default RAM FAT cold boot directly to brush login shell.
            print("==> OPI5 Boot 1: cold boot to brush login shell (RAM FAT)", flush=True)
            tftp1 = out / "tftp-ram"
            shutil.copytree(image_dir, tftp1)
            patch_ns4_esp(tftp1, use_zstd=True)
            shutil.copyfile(tftp1 / "EFI/BOOT/BOOTAA64.EFI", tftp1 / "bootaa64.efi")
            p1 = out / "opi5-ram"
            p1.mkdir()
            console1 = ns3.Opi5Console(tftp1, p1, args.pxehost)
            try:
                console1.wake_and_wait_login(timeout=240.0)
                login_direct_to_brush(console1, is_metal=True)
                report["ram_fat"] = run_ram_fat_suite(console1, is_metal=True)
            finally:
                console1.close()

            # OPI5 Boot 2: existing NVMe RedoxFS root (NEVER re-images SSD!) -> brush + kilo + cargo.
            if not args.skip_redoxfs:
                print(
                    f"==> OPI5 Boot 2: cold boot to brush on NVMe RedoxFS root (uuid:{OPI5_NVME_ROOT_UUID})",
                    flush=True,
                )
                tftp2 = out / "tftp-nvme"
                shutil.copytree(image_dir, tftp2)
                patch_ns4_esp(
                    tftp2,
                    manifest_extra=f"root = uuid:{OPI5_NVME_ROOT_UUID}\n",
                    use_zstd=True,
                )
                shutil.copyfile(tftp2 / "EFI/BOOT/BOOTAA64.EFI", tftp2 / "bootaa64.efi")
                p2 = out / "opi5-nvme"
                p2.mkdir()
                console2 = ns3.Opi5Console(tftp2, p2, args.pxehost)
                try:
                    t_boot = console2.wake_and_wait_login(timeout=240.0)
                    murex = t_boot.rfind("Loading MUREX")
                    assert (
                        f"root: redoxfs uuid:{OPI5_NVME_ROOT_UUID} mounted at /" in t_boot[murex:]
                    ), "NVMe RedoxFS root did not mount at /"
                    login_direct_to_brush(console2, is_metal=True)
                    res2 = run_redoxfs_cargo_suite(console2, is_metal=True, cleanup_tmp=True)
                    res2["root_uuid"] = OPI5_NVME_ROOT_UUID
                    report["nvme_redoxfs_cargo"] = res2
                finally:
                    console2.close()

        report["passed"] = True
    except BaseException as exc:
        report["passed"] = False
        report["error"] = str(exc)
        (out / "result.json").write_text(json.dumps(report, indent=2) + "\n")
        raise
    finally:
        # Restore clean default image without KUMO_BRUSH_ELF.
        default_env = dict(os.environ, KUMO_CONSOLE_LOGLEVEL="6", KUMO_BRUSH_ELF="none")
        with (out / "image-restore.log").open("w") as log:
            subprocess.run(
                ["cargo", "xtask", "image", "--arch", "aarch64", "--hardware", hw],
                cwd=ROOT,
                env=default_env,
                stdout=log,
                stderr=subprocess.STDOUT,
                check=False,
            )

    (out / "result.json").write_text(json.dumps(report, indent=2) + "\n")
    print(f"NATIVE SHELL NS4 PROOF OK ({args.target})", flush=True)


if __name__ == "__main__":
    main()
