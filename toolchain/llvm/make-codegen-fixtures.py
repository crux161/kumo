#!/usr/bin/env python3
#J964_r30_001
"""Matching LLVM 22.1.8 llc/opt reference bytes, with input paths excluded."""
import hashlib
from pathlib import Path
import runpy
import subprocess
TOOL = Path(__file__).resolve().parent

def generate(out, generated):
    api = runpy.run_path(str(TOOL / 'make-mc-fixtures.py'))
    llc, banner = api['find']('llc', '22.1.8')
    opt, _ = api['find']('opt', '22.1.8')
    mc, _ = api['find']('llvm-mc', '22.1.8')
    out.mkdir(parents=True, exist_ok=True)
    header = '#pragma once\n'
    hashes = {}
    for i, name in enumerate(('ir-fixture.ll', 'codegen-fixture.ll')):
        data = (TOOL / name).read_bytes()
        values = {'Source': data}
        for kind in ('asm', 'obj'):
            values[kind.title()] = subprocess.run([str(llc), '-mtriple=aarch64-unknown-none', '-filetype='+kind, '-o', '-', '-'], input=data, capture_output=True, check=True).stdout
        values['McObj'] = subprocess.run([str(mc), '-triple=aarch64-unknown-none', '-filetype=obj', '-o', '-', '-'], input=values['Asm'], capture_output=True, check=True).stdout
        if i == 1 and values['McObj'] != values['Obj']:
            raise RuntimeError('loop fixture does not round-trip on the reference tools')
        values['Opt'] = subprocess.run([str(opt), '-S', '-passes=default<O2>', '-o', '-', '-'],input=data,capture_output=True,check=True).stdout
        for key, value in values.items():
            header += api['emit'](key+str(i), value)
            (out / (str(i)+'.'+key.lower())).write_bytes(value)
            hashes[str(i)+'.'+key] = hashlib.sha256(value).hexdigest()
    (generated / 'codegen-fixtures.h').write_text(header)
    return {'llc': str(llc), 'opt': str(opt), 'version': banner, 'outputs_sha256': hashes}
