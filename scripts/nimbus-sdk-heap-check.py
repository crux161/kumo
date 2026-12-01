#!/usr/bin/env python3
#J968_r34_006
#J968_r34_007
"""T14: reject KumoHeap in std, including stripped links; boot the good System case."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--sdk", type=Path, required=True)
parser.add_argument("--out", type=Path, required=True)
args = parser.parse_args()
out = args.out.resolve()
out.mkdir(parents=True, exist_ok=True)
work = Path(tempfile.mkdtemp(prefix="nimbus-heap-"))
sdk = work / "SDK relocated"
shutil.copytree(args.sdk.resolve(), sdk, symlinks=True)
(out / "work.txt").write_text(str(work) + "\n")
for bad in (False, True):
    project = work / ("bad" if bad else "good")
    (project / "src").mkdir(parents=True)
    features = ',features=["global-allocator"]' if bad else ""
    (project / "Cargo.toml").write_text('[package]\nname="heap-check"\nversion="0.1.0"\nedition="2024"\n'
        '[workspace]\n[dependencies]\nkumo-rt={path=' + json.dumps(str(sdk / 'crates/kumo-rt')) +
        ',default-features=false' + features + '}\n')
    (project / "src/main.rs").write_text('fn main() { kumo_rt::init(); let v=vec![1u64,2,3]; '
        'assert_eq!(v.iter().sum::<u64>(),6); println!("heap-check: System -> OK"); }\n')
    (project / "keep-symbols.txt").write_text("main\n")
    modes = [("normal", ""), ("stripped", "-Cstrip=symbols"),
             ("discard", "-Clink-arg=-x"),
             ("retain", "-Clink-arg=--retain-symbols-file=keep-symbols.txt"),
             ("retain-separate", "-Clink-arg=--retain-symbols-file -Clink-arg=keep-symbols.txt")]
    for mode, flags in modes:
        label = ("bad" if bad else "good") + "-" + mode
        env = os.environ.copy()
        env.pop("CARGO_ENCODED_RUSTFLAGS", None)
        env["RUSTFLAGS"] = flags
        env["CARGO_TARGET_DIR"] = str(work / label)
        result = subprocess.run([str(sdk / "bin/nimbus-cargo"), "build", "--release", "--offline"],
                                cwd=project, env=env, capture_output=True, text=True)
        text = result.stdout + result.stderr
        (out / (label + ".log")).write_text(text)
        elf = Path(env["CARGO_TARGET_DIR"]) / "aarch64-unknown-kumo/release/heap-check"
        if bad:
            assert result.returncode and "refusing std ELF carrying kumo_rt::ALLOC" in text, label
            assert not elf.exists(), label
        else:
            assert result.returncode == 0 and elf.exists(), label
            result = subprocess.run([str(sdk / "bin/nimbus-run"), str(elf)], capture_output=True, text=True)
            (out / (label + "-qemu.log")).write_text(result.stdout + result.stderr)
            assert result.returncode == 0 and "heap-check: System -> OK" in result.stdout and "TOWER" not in result.stdout
        print(label + ": PASS", flush=True)
print("NIMBUS-SDK HEAP OK: bad allocator refused before strip/discard/retain; good System ELFs run", flush=True)
