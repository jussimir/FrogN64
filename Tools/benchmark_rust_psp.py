#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
"""Medir o avanço do boot do núcleo Rust no PPSSPP local. FPS de gameplay indisponível."""
import argparse
import hashlib
from io import BytesIO
import json
import os
from pathlib import Path
import platform
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import time
from zipfile import BadZipFile, ZipFile
import zlib

import psp_run

ROOT = psp_run.ROOT
HEADLESS = ROOT.parent / 'pessoal-nfsu2-psp/.tools/ppsspp-1.20.4/build/PPSSPPHeadless'
MODELS = {'1000': '0', 'slim': '1'}
TIMEOUT = 360


def save_frame(folder, report):
    """Verify the EBOOT's final RGBA output before saving a lossless PNG."""
    width, height = map(int, report['video'].split('x'))
    raw = (folder / 'game/frog-frame.rgba').read_bytes()
    if len(raw) != width * height * 4:
        raise ValueError('Tamanho do framebuffer divergente.')
    fnv = 0x811c9dc5
    for byte in raw:
        fnv = ((fnv ^ byte) * 0x01000193) & 0xffffffff
    if f'{fnv:08x}' != report['frame_fnv1a']:
        raise ValueError('A captura diverge da assinatura do EBOOT.')

    def chunk(tag, data):
        return struct.pack('>I', len(data)) + tag + data + struct.pack('>I', zlib.crc32(tag + data))

    stride = width * 4
    scanlines = b''.join(b'\0' + raw[i:i + stride] for i in range(0, len(raw), stride))
    header = struct.pack('>IIBBBBB', width, height, 8, 6, 0, 0, 0)
    output = folder / 'frame.png'
    output.write_bytes(b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', header)
                       + chunk(b'IDAT', zlib.compress(scanlines)) + chunk(b'IEND', b''))
    return digest(output)


def digest(path):
    sha = hashlib.sha256()
    with path.open('rb') as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b''):
            sha.update(chunk)
    return sha.hexdigest()


def prepare(folder, args):
    game = folder / 'game'
    archive = (ROOT / 'dist/FrogN64Rust-PSP.zip').read_bytes()
    prefix = 'PSP/GAME/FrogN64Rust/'
    with ZipFile(BytesIO(archive)) as z:
        files = [item for item in z.infolist() if not item.is_dir()]
        if sorted(f.filename for f in files) != sorted(prefix + n for n in psp_run.RUST_FILES):
            raise ValueError('Conteúdo inesperado ou incompleto no ZIP Rust.')
        # Repeated local runs retain isolated copies and evidence. Include all previous runs.
        used = int(subprocess.check_output(['du', '-sk', ROOT]).split()[0]) * 1024
        needed = args.rom.stat().st_size + sum(f.file_size for f in files)
        if used + needed + 50_000_000 > 10_000_000_000:
            raise ValueError('O teste excederia a margem do limite de 10 GB do projeto.')
        for name in psp_run.RUST_FILES:
            target = game / name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(z.read(prefix + name))
    info = (game / 'BUILD-INFO.txt').read_text()
    title, revision, build = psp_run.rust_build_info(info)
    eboot_hash = digest(game / 'EBOOT.PBP')
    if f'{eboot_hash}  EBOOT.PBP' not in info.splitlines():
        raise ValueError('EBOOT.PBP não corresponde ao SHA-256 no BUILD-INFO.txt.')
    rom = game / 'Roms/benchmark.z64'
    shutil.copyfile(args.rom, rom)
    execution = 'scalar' if args.scalar else 'batch'
    script = ' dam' if args.dam else ''
    (game / 'frog-bench.cfg').write_text(f'{args.mode} {args.ram} {args.instructions} {execution}{script}\n')
    return {
        'title': title, 'revision': revision, 'source_sha256': build,
        'archive_sha256': psp_run.sha256(archive), 'eboot_sha256': eboot_hash,
        'rom_sha256': digest(rom), 'rom_bytes': rom.stat().st_size,
        'headless_sha256': digest(args.headless), 'platform': platform.platform(),
        'psp_hardware_used': False, 'psp_model': args.model, 'graphics': 'software',
        'mode': args.mode, 'ram_mib': args.ram, 'limit': args.instructions,
        'execution': execution, 'input': 'dam' if args.dam else 'none', 'gameplay_fps': None,
    }


def run(folder, args):
    game = folder / 'game'
    report = game / 'frog-bench.txt'
    # Ignore persistent dump/frameskip options from other PPSSPP projects.
    env = {key: value for key, value in os.environ.items() if not key.startswith('PPSSPP_')}
    env.update(HOME=str(folder), TMPDIR=str(folder),
               PPSSPP_MEMSTICK=str(folder), PPSSPP_PSP_MODEL=MODELS[args.model])
    timeout = 1200 if args.instructions > 500_000_000 else TIMEOUT
    command = [args.headless, '--root', game, f'--timeout={timeout}',
               '--graphics=software', game / 'EBOOT.PBP']
    with (folder / 'ppsspp.log').open('wb') as log:
        with subprocess.Popen(command, cwd=folder, env=env, stdout=log, stderr=log) as app:
            try:
                deadline = time.monotonic() + timeout
                while app.poll() is None and time.monotonic() < deadline:
                    if report.is_file() and report.read_bytes().rstrip().endswith(
                            (b'result=STOP', b'result=LIMIT', b'result=ERROR')):
                        break
                    time.sleep(0.05)
            finally:
                if app.poll() is None:
                    app.terminate()
                    try:
                        app.wait(timeout=3)
                    except subprocess.TimeoutExpired:
                        app.kill()
    if not report.is_file():
        raise ValueError('PPSSPP terminou sem frog-bench.txt. Confira o log e a versão do EBOOT.')
    return report.read_text(encoding='utf-8')


def parse_report(text, session):
    fields = {}
    lines = text.strip().splitlines()
    for line in lines:
        key, sep, value = line.partition('=')
        if not sep or not key or key in fields:
            raise ValueError(f'Campo inválido ou duplicado em frog-bench.txt ({key}).')
        fields[key] = value
    status = fields.get('result')
    if status == 'ERROR':
        raise ValueError(fields.get('error') or fields.get('fault') or 'Falha no diagnóstico do EBOOT.')
    if status not in ('STOP', 'LIMIT') or lines[-1] != 'result=' + status:
        raise ValueError('Relatório incompleto ou tempo esgotado no PPSSPP.')
    expected = {'build': session['source_sha256'], 'mode': session['mode'], 'execution': session['execution'],
                'ram_mib': str(session['ram_mib']), 'limit': str(session['limit'])}
    for key, value in expected.items():
        if fields.get(key) != value:
            raise ValueError(f'{key} divergente da configuração do teste.')
    hle = session.get('title') != 'FrogN64 Rust 0.2.0'
    if hle and fields.get('input') != session.get('input', 'none'):
        raise ValueError('Entrada do controle divergente.')
    counters = ('rsp_audio_tasks', 'rsp_audio_commands', 'rsp_graphics_tasks',
                'rsp_triangles', 'dp_syncs') if hle else ()
    for key in (*counters, 'retired', 'elapsed_us', 'vi_fields', 'ram_mib', 'limit', 'idle_batched',
                'cpu_mhz', 'boot_us', 'rsp_task_type', 'rsp_data_bytes', 'non_black_pixels'):
        if key in ('rsp_task_type', 'rsp_data_bytes', 'non_black_pixels') and key not in fields:
            continue
        if not re.fullmatch(r'[0-9]+', fields.get(key, '')):
            raise ValueError(f'Contador ausente ou inválido em {key}.')
        fields[key] = int(fields[key])
    if fields['retired'] > fields['limit'] or (status == 'LIMIT' and fields['retired'] != fields['limit']):
        raise ValueError('Contagem de instruções incompatível com o limite.')
    if fields['idle_batched'] > fields['retired'] or (fields['execution'] == 'scalar' and fields['idle_batched']):
        raise ValueError('Número de instruções agrupadas inconsistente.')
    if not re.fullmatch('[0-9a-f]{8}', fields.get('ram_fnv1a', '')):
        raise ValueError('Assinatura da RAM inválida.')
    if (status == 'STOP') != bool(fields.get('fault')):
        raise ValueError('Motivo da parada inconsistente.')
    if not re.fullmatch(r'(?:0x)?[0-9a-fA-F]{8}', fields.get('pc', '')):
        raise ValueError('PC ausente ou inválido.')
    if not re.fullmatch(r'none|[1-9][0-9]*x[1-9][0-9]*', fields.get('video', '')):
        raise ValueError('Dimensões de vídeo ausentes ou inválidas.')
    if fields['video'] == 'none':
        if 'non_black_pixels' in fields or 'frame_fnv1a' in fields:
            raise ValueError('Dados de imagem com vídeo desativado.')
    else:
        width, height = map(int, fields['video'].split('x'))
        if not 0 <= fields.get('non_black_pixels', -1) <= width * height:
            raise ValueError('Quantidade de pixels inválida.')
        if hle and not re.fullmatch('[0-9a-f]{8}', fields.get('frame_fnv1a', '')):
            raise ValueError('Assinatura da imagem inválida.')
    return fields


def compare(batch, scalar):
    """Reject a timing comparison if the cartridge, emulator or observed result changed."""
    for key in ('archive_sha256', 'rom_sha256', 'headless_sha256', 'psp_model', 'graphics'):
        if batch[key] != scalar[key]:
            raise ValueError(f'Execuções incompatíveis em {key}.')
    fast, reference = batch['report'], scalar['report']
    for key in (fast.keys() | reference.keys()) - {'execution', 'boot_us', 'elapsed_us', 'idle_batched'}:
        if fast.get(key) != reference.get(key):
            raise ValueError(f'Divergência em {key}. Agrupado {fast.get(key)}, referência {reference.get(key)}.')
    if not fast['elapsed_us'] or not reference['elapsed_us']:
        raise ValueError('Intervalo menor que a resolução do relógio.')
    return reference['elapsed_us'] / fast['elapsed_us']


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('rom', type=Path)
    parser.add_argument('--mode', choices=('ipl3', 'direct'), default='ipl3')
    parser.add_argument('--instructions', type=int)
    parser.add_argument('--dam', action='store_true', help='Enviar START até a missão Dam da ROM USA.')
    execution = parser.add_mutually_exclusive_group()
    execution.add_argument('--scalar', action='store_true', help='Executar cada volta dos laços de espera.')
    execution.add_argument('--compare', action='store_true', help='Comparar com execução instrução a instrução.')
    parser.add_argument('--model', choices=MODELS, default='slim')
    parser.add_argument('--ram', type=int, choices=(4, 8), default=4)
    parser.add_argument('--headless', type=Path, default=HEADLESS)
    args = parser.parse_args()
    if args.instructions is None:
        args.instructions = 1_960_000_000 if args.dam else 120_000_000
    if not 1 <= args.instructions <= 2_000_000_000:
        parser.error('Use entre 1 e 2000000000 instruções.')
    if not args.rom.is_file():
        parser.error('Informe uma ROM local.')
    args.headless = args.headless.resolve()
    if sys.platform != 'darwin' or not args.headless.is_file() or not os.access(args.headless, os.X_OK):
        parser.error('Use o PPSSPPHeadless local no Mac com suporte a PPSSPP_PSP_MODEL.')
    parent = ROOT / 'dist/benchmarks'
    parent.mkdir(parents=True, exist_ok=True)
    folder, session = measure(parent, args)
    if args.compare:
        args.scalar = True
        other, reference = measure(parent, args)
        ratio = compare(session, reference)
        summary = {'batch': session, 'scalar': reference, 'scalar_folder': other.name,
                   'speedup': ratio, 'gameplay_fps': None}
        path = folder / 'comparison.json'
        path.write_text(json.dumps(summary, indent=2, ensure_ascii=False) + '\n')
        print(f'Os resultados conferem. Razão de tempos do boot {ratio:.2f}x. Relatório em {path}')


def measure(parent, args):
    folder = Path(tempfile.mkdtemp(prefix=f'{args.mode}-{args.model}-', dir=parent))
    print(f'Evidências em {folder}', flush=True)
    session = prepare(folder, args)
    start = time.monotonic()
    elapsed = None
    try:
        text = run(folder, args)
        elapsed = time.monotonic() - start
        session['report'] = report = parse_report(text, session)
        if 'frame_fnv1a' in report:
            session['frame_png_sha256'] = save_frame(folder, report)
    except (OSError, ValueError) as exc:
        session['error'] = str(exc)
        raise
    finally:
        session['mac_elapsed_s'] = elapsed if elapsed is not None else time.monotonic() - start
        (folder / 'result.json').write_text(json.dumps(session, indent=2, ensure_ascii=False) + '\n')
    print(f"{report['result']}  PC {report['pc']}  {report['retired']} instruções  "
          f"{report['elapsed_us']} µs no PSP emulado  {report['vi_fields']} campos VI  "
          f"vídeo {report['video']}  FPS de gameplay indisponível")
    if 'rsp_audio_tasks' in report:
        print(f"RSP  {report['rsp_audio_tasks']} tarefas de áudio  "
              f"{report['rsp_graphics_tasks']} gráficas  {report['rsp_triangles']} triângulos  "
              f"{report['dp_syncs']} sincronizações do DP")
    if report.get('fault'):
        print(report['fault'])
    return folder, session


if __name__ == '__main__':
    try:
        main()
    except (OSError, ValueError, BadZipFile, subprocess.CalledProcessError) as error:
        raise SystemExit(str(error))
