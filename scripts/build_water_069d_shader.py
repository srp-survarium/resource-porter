#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""build_water_069d_shader.py: the content pack of 0.69d's water program for 0.26g
(shaders/forward_water_069d.ps, docs/porting-water.md "0.69d's water program").

    python3 scripts/build_water_069d_shader.py --target-db <0.26g resources.db> \\
        --fxc <dir with fxc.exe and D3DCompiler_43.dll> --porter <vostok-port binary> \\
        --out <packs>/water-069d-<version> --version <version>

0.26g cannot compile a program at run time: every program is a blob,
`shaders/sm_4_0/<family>.ps/<permutation>`, its dependency table and then the DXBC that
fxc 9.29.952.3111 (June 2010 DirectX SDK, D3DCompiler_43) makes with /Zpr /O3. The engine
names a family's permutation by the defines `shaders/masks` lists for it, `_` for each
other; a family the masks do not list is asked for as 67 `_` whatever the pass (as patch
130's twins, wet_surface_v021d.ps), so the pack ships that one blob: the program for
vertex input type 1 (the static meshes a water plane is) with the sun's cascaded shadow
(SHADOWS=1). Its dependency table is 0.26g's blob's of that permutation (vertex input
type 1, shadow map and shading quality 3 and 2), which only the shader cache's
bookkeeping reads. fxc runs under Wine (a prefix of its own beside the output).
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent.parent
SOURCE = HERE / 'shaders' / 'forward_water_069d.ps'
FAMILY = 'forward_water_069d.ps'
NATIVE = 'forward_water.ps'
BASE_DB_SHA256 = 'c74078be702d17113b9ca23f59aa2b0087238481e7f01fb793620d51d875492c'


def run(cmd, **kw):
    return subprocess.run(cmd, check=True, capture_output=True, text=True, **kw)


def compile_program(fxc: Path, shadows: int, out: Path, prefix: Path):
    env = dict(os.environ, WINEDEBUG='-all', WINEPREFIX=str(prefix))
    z = lambda p: 'Z:' + str(p.resolve()).replace('/', '\\')
    cmd = ['wine', str(fxc / 'fxc.exe'), '/nologo', '/Zpr', '/O3', '/T', 'ps_4_0', '/E', 'main',
           '/D', f'SHADOWS={shadows}', '/Fo', z(out), '/Fc', z(out.with_suffix('.txt')), z(SOURCE)]
    proc = subprocess.run(cmd, env=env, capture_output=True, text=True)
    if proc.returncode != 0 or not out.exists():
        raise SystemExit(f'fxc failed (SHADOWS={shadows}):\n{proc.stdout}\n{proc.stderr}')
    slots = re.search(r'Approximately (\d+) instruction slots', out.with_suffix('.txt').read_text())
    return out.read_bytes(), int(slots.group(1)) if slots else None


def main():
    ap = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    ap.add_argument('--target-db', type=Path, required=True)
    ap.add_argument('--fxc', type=Path, required=True)
    ap.add_argument('--porter', type=Path, required=True)
    ap.add_argument('--out', type=Path, required=True)
    ap.add_argument('--version', required=True)
    args = ap.parse_args()

    prefix = args.out.parent / '.wine-fxc'
    prefix.mkdir(parents=True, exist_ok=True)
    files = args.out / 'files'
    with tempfile.TemporaryDirectory(prefix='water069d-') as tmp:
        tmp = Path(tmp)
        programs = {s: compile_program(args.fxc, s, tmp / f'shadows{s}.dxbc', prefix) for s in (0, 1)}
        native_perm = '_3__2_1__________0____1________0_0_________________0_0_____________'
        native = extract(args, f'shaders/sm_4_0/{NATIVE}/{native_perm}', tmp / 'native.bin').read_bytes()
        blob = native[:native.index(b'DXBC')] + programs[1][0]
        rel = f'shaders/sm_4_0/{FAMILY}/' + '_' * 67
        (files / rel).parent.mkdir(parents=True, exist_ok=True)
        (files / rel).write_bytes(blob)
        operations = [{'op': 'add_file', 'path': rel}]
    source_sha = hashlib.sha256(SOURCE.read_bytes()).hexdigest()
    pack = {
        'format_version': 1,
        'id': 'water-069d',
        'version': args.version,
        'target_build': '0.26g',
        'description': (
            f'0.69d\'s water program for 0.26g: shaders/sm_4_0/{FAMILY} (resource-porter shaders/forward_water_069d.ps, '
            f'sha256 {source_sha}, fxc 9.29.952.3111 /Zpr /O3), drawn for a material whose srp_pixel_shader names it '
            f'(skhid-srp exe patch 221): one blob (the masks list no define for it: 67 underscores), vertex input '
            f'type 1 with the cascaded shadow, {programs[1][1]} instruction slots ({programs[0][1]} without the shadow; '
            f'0.26g\'s forward_water.ps 381 there)'
        ),
        'base_db_sha256': BASE_DB_SHA256,
        'operations': operations,
    }
    (args.out / 'pack.json').write_text(json.dumps(pack, indent=2) + '\n')
    print(f'{args.out}: slots {programs[1][1]} (without the shadow {programs[0][1]})')


def extract(args, path, out):
    run([str(args.porter), 'extract', '--db', str(args.target_db), '--path', path, '--output', str(out)])
    return out


if __name__ == '__main__':
    main()
