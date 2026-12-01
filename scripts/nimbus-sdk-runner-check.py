#!/usr/bin/env python3
#J968_r34_007
"""T10: actual statuses, unambiguous argv, staged files, authority boundary and timeout."""
import argparse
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
work = Path(tempfile.mkdtemp(prefix="nimbus-runner-check-"))
sdk = work / "SDK relocated"
shutil.copytree(args.sdk.resolve(), sdk, symlinks=True)
(out / "work.txt").write_text(str(work) + "\n")
source = work / "runner-check.c"
source.write_text(r'''
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
int main(int argc, char **argv) {
    if (argc > 1 && !strcmp(argv[1], "verify")) {
        if (argc != 5 || strcmp(argv[2], "with spaces") || strcmp(argv[3], "") || strcmp(argv[4], "--literal")) return 91;
        FILE *f=fopen("/nested path/message with spaces.txt", "rb");
        char data[32]={0};
        if (!f || fread(data,1,sizeof(data),f)!=12 || memcmp(data,"staged\0bytes",12)) return 92;
        fclose(f);
        puts("runner-check: argv and staged long paths -> OK");
        return 0;
    }
    if (argc > 1 && !strcmp(argv[1], "nofs")) {
        FILE *f=fopen("/SMOKE.ELF", "rb");
        if (f) { fclose(f); return 93; }
        puts("runner-check: no ambient fs -> OK");
        return 0;
    }
    /* These old boot markers must never replace waitpid's actual result. */
    puts("autoexec: done\nINDRA login:");
    return argc > 1 ? atoi(argv[1]) : 0;
}
''')
elf = work / "program with spaces"
subprocess.run([str(sdk / "bin/nimbus-cc"), str(source), "-o", str(elf)], check=True)


def run(label, arguments, expected, marker=None):
    result = subprocess.run([str(sdk / "bin/nimbus-run"), *map(str, arguments)], capture_output=True, text=True)
    (out / (label + ".log")).write_text(result.stdout + "\nSTDERR:\n" + result.stderr)
    assert result.returncode == expected, (label, result.returncode)
    if marker:
        assert marker in result.stdout, label
    if expected in (0, 7, 42, 124, 125) and label.startswith("exit-"):
        assert "no valid program status" not in result.stderr and "nimbus-run: timeout" not in result.stderr, label
    print(label + ": PASS", flush=True)


for code in (0, 7, 42, 124, 125):
    run("exit-" + str(code), [elf, str(code)], code)
staged = work / "host file.txt"
staged.write_bytes(b"staged\0bytes")
run("argv-files", [elf, "--file", str(staged) + ":/nested path/message with spaces.txt", "--",
                   "verify", "with spaces", "", "--literal"], 0, "runner-check: argv and staged long paths -> OK")
run("no-fs", [elf, "nofs"], 0, "runner-check: no ambient fs -> OK")
run("timeout", ["--timeout", "0.1", elf], 124)
run("bad-guest-path", ["--file", str(staged) + ":../escape", elf], 2)
print("NIMBUS-SDK RUNNER OK: wait status 0/7/42/124/125, argv, files, fs boundary and timeout", flush=True)
