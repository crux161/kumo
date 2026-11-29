#!/usr/bin/env python3
#J965_r31_001
"""LLVM/LLD 22.1.8 reference links, with identical relative inputs and flags."""
from pathlib import Path
import hashlib
import runpy
import subprocess
TOOL = Path(__file__).resolve().parent
STATIC = ('-static', '--threads=1', '--build-id=none', '-T', 'LINK.LD', '-e', '_start', 'A.O', 'B.O', '-o', 'RUN.ELF')
RELOC = ('-r', '--threads=1', '--build-id=none', '-T', 'STRIP.LD', 'A.O', 'B.O', '-o', 'REL.O')

def generate(out, generated):
    api = runpy.run_path(str(TOOL / 'make-mc-fixtures.py'))
    mc, _ = api['find']('llvm-mc', '22.1.8')
    lld = Path('/opt/homebrew/opt/lld@22/bin/ld.lld').absolute()
    banner = subprocess.check_output([str(lld), '--version'], text=True).strip()
    if 'LLD 22.1.8 ' not in banner: raise RuntimeError('LLD 22.1.8 reference required: '+banner)
    out.mkdir(parents=True, exist_ok=True); generated.mkdir(parents=True, exist_ok=True)
    values = {'StartSource': (TOOL/'lld-start.s').read_bytes(), 'ValueSource': (TOOL/'lld-value.s').read_bytes(),
              'LinkScript': (TOOL.parent/'relibc/smoke/link.ld').read_bytes(),
              'StripScript': b'SECTIONS { /DISCARD/ : { *(.comment) } }\n'}
    for key, source, obj in [('StartObject','StartSource','A.O'),('ValueObject','ValueSource','B.O')]:
        subprocess.run([str(mc),'-triple=aarch64-unknown-none','-filetype=obj','-o',str((out/obj).resolve()),'-'],input=values[source],check=True)
        values[key]=(out/obj).read_bytes()
    (out/'LINK.LD').write_bytes(values['LinkScript']); (out/'STRIP.LD').write_bytes(values['StripScript'])
    for args, name, key in [(STATIC,'RUN.ELF','Executable'),(RELOC,'REL.O','Relocatable')]:
        subprocess.run([str(lld),*args],cwd=out,check=True);values[key]=(out/name).read_bytes()
    threaded = tuple('--threads=4' if arg=='--threads=1' else arg for arg in STATIC)
    subprocess.run([str(lld),*threaded],cwd=out,check=True)
    if (out/'RUN.ELF').read_bytes()!=values['Executable']: raise RuntimeError('reference threaded link differs')
    header='#pragma once\n'+''.join(api['emit'](key,value) for key,value in values.items())
    (generated/'lld-fixtures.h').write_text(header)
    return {'llvm_mc': str(mc), 'ld_lld': str(lld), 'version': banner, 'static_flags': STATIC, 'relocatable_flags': RELOC,
            'outputs_sha256': {key:hashlib.sha256(value).hexdigest() for key,value in values.items()},
            'comment_policy': 'both scripts discard .comment, including vendor-specific linker identification'}
