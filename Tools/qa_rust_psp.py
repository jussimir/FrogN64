#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
"""Exercise both entry points locally, without a PSP, USBHostFS or a debugger."""
import argparse
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

import psp_run


def check(exe, folder, model, binary):
    state = psp_run.prepare_rust(folder, self_test=True)
    game = folder / 'game'
    env = dict(os.environ, HOME=str(folder), TMPDIR=str(folder),
               PPSSPP_MEMSTICK=str(folder), PPSSPP_PSP_MODEL=str(model))
    args = [exe, '--root', game, '--timeout=90', '--graphics=software', game / binary]
    report = game / 'frog-test.txt'
    with (folder / 'ppsspp.log').open('wb') as log:
        with subprocess.Popen(args, cwd=folder, env=env, stdout=log, stderr=log) as app:
            try:
                deadline = time.monotonic() + 90
                while app.poll() is None and time.monotonic() < deadline:
                    if report.is_file() and report.read_bytes().rstrip().endswith(
                            (b'\nresult=PASS', b'\nresult=FAIL')):
                        break
                    time.sleep(0.1)
            finally:
                if app.poll() is None:
                    app.terminate()
                    try:
                        app.wait(timeout=3)
                    except subprocess.TimeoutExpired:
                        app.kill()
    status = psp_run.wait_for_report(folder, state['source_sha256'], timeout=0)
    if status != 'PASS':
        raise SystemExit(f'Falha ao testar {binary}. Consulte {folder}/ppsspp.log')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('headless', type=Path, help='PPSSPPHeadless local com PPSSPP_PSP_MODEL')
    exe = parser.parse_args().headless.resolve(strict=True)
    if sys.platform != 'darwin' or not exe.is_file() or not os.access(exe, os.X_OK):
        parser.error('Use o executável local do PPSSPPHeadless no Mac.')
    root = psp_run.ROOT / 'dist'
    out = Path(tempfile.mkdtemp(prefix='qa-rust-', dir=root))
    check(exe, out / '1000', 0, 'EBOOT.PBP')
    check(exe, out / 'slim', 1, 'run.prx')


if __name__ == '__main__':
    main()
