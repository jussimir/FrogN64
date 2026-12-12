#!/usr/bin/env python3
"""Run this fork through the existing PSPLink server and shared hardware lock.

The NFSU2 controller supplies only the shared lock and pspsh executable. Its
game loader, volume pokes and assets are deliberately not used for FrogN64.
"""
import argparse
import hashlib
from io import BytesIO
import importlib.util
import json
from pathlib import Path
import re
import shutil
import socket
import struct
import subprocess
import tempfile
import threading
import time
from zipfile import ZipFile, BadZipFile

ROOT = Path(__file__).resolve().parent.parent
STATE = ROOT / 'dist/psplink/session.json'
OWNER = f'FrogN64: {ROOT}'
RUST_FILES = (
    'EBOOT.PBP', 'BUILD-INFO.txt', 'LEIA-ME.txt', 'Roms/Frog Pond.z64', 'Tests/Hardware.z64',
    'licenses/COPYING.txt', 'licenses/FrogGBA.txt', 'licenses/FrogN64Rust.txt', 'licenses/Rust-deps.txt',
)
# Reference frames in rust/diagnostic/checks.rs, independently checked on the host.
RUST_CHECKS = {
    'ipl3_pi_cop1_sp_tlb': 'PASS', 'updates': '32', 'retired': '524288',
    'frame_0': '7d0bfd14', 'frame_6': '5ad94ec8', 'frame_12': '7d0bfd14', 'frame_31': '7d0bfd14',
}


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def verify_prx(pbp, prx):
    if len(pbp) < 40 or pbp[:4] != b'\0PBP':
        raise ValueError('Cabeçalho de EBOOT inválido.')
    offsets = struct.unpack_from('<8I', pbp, 8)
    if (offsets[0] < 40 or offsets != tuple(sorted(offsets)) or offsets[-1] > len(pbp)
            or not prx or pbp[offsets[6]:offsets[7]] != prx):
        raise ValueError('O PRX não corresponde ao EBOOT empacotado.')


def mips_image(data, file_type):
    # prxgen rewrites program headers and relocation records. Compare the
    # entry point and every allocated section, including data and BSS layout.
    if (len(data) < 52 or data[:6] != b'\x7fELF\x01\x01'
            or struct.unpack_from('<HH', data, 16) != (file_type, 8)):
        raise ValueError('ELF ou PRX MIPS inválido.')
    entry, _, table = struct.unpack_from('<III', data, 24)
    stride, count = struct.unpack_from('<HH', data, 46)
    if stride != 40 or table + count * stride > len(data):
        raise ValueError('Tabela de seções inválida.')
    sections = []
    for i in range(count):
        kind, flags, address, start, size = struct.unpack_from('<5I', data, table + i * stride + 4)
        if not flags & 2:  # SHF_ALLOC
            continue
        if kind != 8 and start + size > len(data):  # SHT_NOBITS occupies no file bytes.
            raise ValueError('Seção MIPS truncada.')
        sections.append((kind, flags, address, size, b'' if kind == 8 else data[start:start + size]))
    if not any(flags & 4 and address <= entry < address + len(code)
               for _, flags, address, _, code in sections):
        raise ValueError('Entrada fora das seções executáveis.')
    return entry, sections


def rust_build_info(info):
    title = info.partition('\n')[0].rstrip('\r')
    revision = re.findall(r'^Revision: ([0-9a-f]{40})\r?$', info, re.MULTILINE)
    source = re.findall(r'^Source-SHA256: ([0-9a-f]{64})\r?$', info, re.MULTILINE)
    if (not re.fullmatch(r'FrogN64 Rust [0-9]+\.[0-9]+\.[0-9]+', title)
            or len(revision) != 1 or len(source) != 1):
        raise ValueError('O pacote Rust precisa de versão, Revision e Source-SHA256.')
    return title, revision[0], source[0]


def rust_metadata(folder, self_test):
    game = folder / 'game'
    prx = (game / 'run.prx').read_bytes()
    pbp = (game / 'EBOOT.PBP').read_bytes()
    elf = (folder / 'frogn64-psp.elf').read_bytes()
    verify_prx(pbp, prx)
    if mips_image(prx, 0xffa0) != mips_image(elf, 2):
        raise ValueError('O ELF Rust não corresponde ao PRX do EBOOT.')
    _, revision, source = rust_build_info((game / 'BUILD-INFO.txt').read_text())
    expected = {*RUST_FILES, 'run.prx'}
    if self_test:
        expected.add('frog-selftest.flag')
    if any(p.is_symlink() for p in folder.rglob('*')) or {
        p.relative_to(game).as_posix() for p in game.rglob('*') if p.is_file()
    } != expected:
        raise ValueError('Arquivos inesperados ou ausentes na cópia Rust.')
    return {'build': 'rust', 'self_test': self_test, 'revision': revision,
            'source_sha256': source, 'prx_sha256': sha256(prx), 'elf_sha256': sha256(elf),
            'eboot_sha256': sha256(pbp),
            'files': {name: sha256((game / name).read_bytes()) for name in sorted(expected)}}


def prepare_rust(folder, self_test):
    """Freeze precisely the shipping ZIP and matching debug files. No PSPLink access."""
    if folder.exists() or folder.is_symlink():
        raise FileExistsError(f'Tag já usada: {folder.name}.')
    archive = (ROOT / 'dist/FrogN64Rust-PSP.zip').read_bytes()
    release = ROOT / 'rust/psp/target/mipsel-sony-psp/release'
    temp = ROOT / 'dist/tmp'
    temp.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=temp) as work:
        staging = Path(work) / 'staging'
        game = staging / 'game'
        prefix = 'PSP/GAME/FrogN64Rust/'
        with ZipFile(BytesIO(archive)) as z:
            names = [p.filename for p in z.infolist() if not p.is_dir()]
            if sorted(names) != sorted(prefix + name for name in RUST_FILES):
                raise ValueError('Conteúdo inesperado ou incompleto no ZIP Rust.')
            for name in RUST_FILES:
                out = game / name
                out.parent.mkdir(parents=True, exist_ok=True)
                data = z.read(prefix + name)
                if not data:
                    raise ValueError(f'Arquivo vazio no ZIP Rust: {name}.')
                out.write_bytes(data)
        shutil.copy2(release / 'frogn64-psp.prx', game / 'run.prx')
        shutil.copy2(release / 'frogn64-psp', staging / 'frogn64-psp.elf')
        if self_test:
            (game / 'frog-selftest.flag').write_text('1\n')
        state = rust_metadata(staging, self_test)
        state.update({'owner': OWNER, 'folder': str(folder), 'archive_sha256': sha256(archive),
                      'prepared_at': time.time(), 'controller_sha256': sha256(Path(__file__).read_bytes())})
        (staging / 'session.json').write_text(json.dumps(state, indent=2))
        folder.parent.mkdir(parents=True, exist_ok=True)
        staging.rename(folder)
        return state


def frozen_rust(folder, self_test):
    if not folder.exists():
        return prepare_rust(folder, self_test)
    state = json.loads((folder / 'session.json').read_text())
    if (folder.is_symlink() or 'started_at' in state or state.get('owner') != OWNER
            or state.get('folder') != str(folder) or state.get('self_test') != self_test):
        raise ValueError('Tag já usada ou opção --self-test diferente da preparação.')
    if any(state.get(k) != v for k, v in rust_metadata(folder, self_test).items()):
        raise ValueError('A cópia congelada foi alterada.')
    return state


def validate_report(raw, title, source):
    """Check the final PSP output against either the ZIP or a frozen session."""
    lines = raw.decode('utf-8').splitlines()
    if not lines or lines[-1] not in ('result=PASS', 'result=FAIL'):
        raise ValueError('Relatório incompleto. Aguarde o fim do autoteste e copie frog-test.txt de novo.')
    if lines[0] != title:
        raise ValueError(f'Versão diferente da esperada ({title}).')
    if [line for line in lines if line.startswith('build=')] != ['build=' + source]:
        raise ValueError(f'O campo build precisa corresponder ao Source-SHA256 {source}.')
    if any(line.startswith('result=') for line in lines[:-1]):
        raise ValueError('Campo result duplicado.')
    if lines[-1] == 'result=FAIL':
        errors = [line[6:] for line in lines if line.startswith('error=')]
        return 'FAIL', ' / '.join(errors) or 'O PSP registrou uma falha no autoteste.'

    sections = {'header': {}}
    fields = sections['header']
    for line in lines[1:-1]:
        if not line:
            continue
        if line.startswith('['):
            if line not in ('[ram_4_mib]', '[ram_8_mib]') or line in sections:
                raise ValueError(f'Seção inesperada ou duplicada {line}.')
            fields = sections[line] = {}
            continue
        key, sep, value = line.partition('=')
        if not sep or not key or key in fields or key in ('error', 'testing_mib') or value == 'FAIL':
            raise ValueError(f'Campo inválido ou duplicado em frog-test.txt ({key}).')
        fields[key] = value
    if sections['header'].get('build') != source:
        raise ValueError('Campo build ausente no cabeçalho.')

    summary = []
    for mib in (4, 8):
        name = f'[ram_{mib}_mib]'
        if name not in sections:
            raise ValueError(f'Falta a seção {name}.')
        fields = sections[name]
        checks = {**RUST_CHECKS, f'ram_{mib}': 'PASS'}
        # Existing 0.2 sessions predate the audio, graphics and IRQ probes.
        if title != 'FrogN64 Rust 0.2.0':
            checks.update(rsp_mix='PASS', rsp_display_list='PASS', sp_dp_irq='PASS')
        for key, expected in checks.items():
            if fields.get(key) != expected:
                raise ValueError(f'{name} precisa de {key}={expected}.')
        for key in ('pond_boot_us', 'cpu_us', 'video_us', 'wait_us', 'max_cpu_plus_video_us'):
            value = fields.get(key, '')
            if not re.fullmatch(r'[0-9]{1,10}', value) or not 0 < int(value) <= 0xffffffff:
                raise ValueError(f'{name} tem tempo inválido em {key}.')
        cpu, video = int(fields['cpu_us']), int(fields['video_us'])
        peak = int(fields['max_cpu_plus_video_us'])
        updates = int(fields['updates'])
        if not peak <= cpu + video <= updates * peak:
            raise ValueError(f'{name} tem max_cpu_plus_video_us incompatível com os totais.')
        summary.append(f'{mib} MiB com CPU {cpu // updates} µs e vídeo {video // updates} µs por atualização')
    return 'PASS', '. '.join(summary) + '.'


def verify_report(path):
    with ZipFile(ROOT / 'dist/FrogN64Rust-PSP.zip') as archive:
        name = 'PSP/GAME/FrogN64Rust/BUILD-INFO.txt'
        if archive.namelist().count(name) != 1:
            raise ValueError('BUILD-INFO.txt ausente ou duplicado no ZIP Rust.')
        title, _, source = rust_build_info(archive.read(name).decode('utf-8'))
    status, detail = validate_report(path.read_bytes(), title, source)
    if status != 'PASS':
        raise ValueError(f'Autoteste Rust {status}. {detail}')
    print(f'{title} build {source}\nAutoteste Rust PASS. {detail}')


def wait_for_report(folder, source, timeout=90):
    """Wait locally on the isolated host0 file while the PSP runs its test."""
    deadline = time.monotonic() + timeout
    path = folder / 'game/frog-test.txt'
    status = 'TIMEOUT'
    detail = 'O PSP não gravou um resultado final a tempo.'
    raw = b''
    while True:
        try:
            raw = path.read_bytes()
        except FileNotFoundError:
            pass
        lines = raw.splitlines()
        if lines and lines[-1] in (b'result=PASS', b'result=FAIL'):
            try:
                title, _, _ = rust_build_info((folder / 'game/BUILD-INFO.txt').read_text())
                status, detail = validate_report(raw, title, source)
            except ValueError as error:
                status, detail = 'INVALID', str(error)
            break
        if time.monotonic() >= deadline:
            break
        time.sleep(0.25)
    if raw:
        (folder / 'frog-test.txt').write_bytes(raw)
    summary = {'result': status, 'detail': detail, 'source_sha256': source,
               'report_sha256': sha256(raw) if raw else None, 'checked_at': time.time()}
    (folder / 'self-test.json').write_text(json.dumps(summary, indent=2))
    print(f'Autoteste Rust {status}. {detail} Evidências em {folder}.', flush=True)
    return status


def shared_controller(path):
    spec = importlib.util.spec_from_file_location('shared_psp_run', path / 'tools/psp_run.py')
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def command(shared, text, folder=None, timeout=12):
    try:
        result = subprocess.run([str(shared.p.BIN / 'pspsh'), '-n', '-e', text],
                                capture_output=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        if folder:
            with (folder / 'commands.log').open('a') as log:
                log.write(f'\n[{time.strftime("%Y-%m-%dT%H:%M:%S%z")}] {text}\nTIMEOUT: execução não confirmada.\n')
        raise
    answer = (result.stdout + result.stderr).decode('utf-8', errors='replace')
    if folder:
        with (folder / 'commands.log').open('a') as log:
            log.write(f'\n[{time.strftime("%Y-%m-%dT%H:%M:%S%z")}] {text}\n{answer}\n')
    print(f'$ {text}\n{answer}', flush=True)
    if result.returncode:
        raise RuntimeError(f'pspsh retornou {result.returncode}: {text}')
    return answer


def quote_path(path):
    if any(ch in path for ch in ['"', '\\', '\n', '\r', '\0']):
        raise ValueError('Caminho PSP contém caracteres não suportados.')
    return '"' + path + '"'


def read_state(shared):
    state = json.loads(STATE.read_text())
    lock = shared.lock_read()
    if not lock or lock.get('owner') != OWNER:
        raise RuntimeError('Esta sessão não possui a trava compartilhada do PSP.')
    return state, Path(state['folder'])


def capture_tty(port, path, ready, stop, errors):
    try:
        with socket.create_connection(('127.0.0.1', port), timeout=4) as sock, path.open('wb') as log:
            sock.settimeout(0.25)
            ready.set()
            while not stop.is_set():
                try:
                    data = sock.recv(65536)
                except socket.timeout:
                    continue
                if not data:
                    break
                log.write(data)
                log.flush()
    except OSError as error:
        errors.append(str(error))
    finally:
        ready.set()


def screenshot(shared, state, folder):
    filename = f'screen-{time.strftime("%H%M%S")}.bmp'
    command(shared, f'scrshot {state["remote"]}/{filename}', folder, timeout=30)
    source = folder / 'game' / filename
    if not source.is_file():
        raise RuntimeError('PSPLink não produziu o screenshot.')
    target = folder / (source.stem + '.png')
    subprocess.run(['sips', '-s', 'format', 'png', str(source), '--out', str(target)],
                   check=True, capture_output=True)
    print(target)


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('action', choices=['prepare', 'verify-report', 'inspect', 'start', 'status', 'probe',
                                       'shot', 'volume', 'stop', 'recover-directory'])
    ap.add_argument('report', type=Path, nargs='?', help='verify-report: check frog-test.txt against the Rust ZIP offline')
    ap.add_argument('--rust', action='store_true', help='start: use the Rust ZIP (default for offline prepare)')
    ap.add_argument('--self-test', action='store_true', help='prepare/start: request the Rust hardware test')
    ap.add_argument('--shared-root', type=Path, default=ROOT.parent / 'pessoal-nfsu2-psp')
    ap.add_argument('--host-root', type=Path)
    ap.add_argument('--tag', default=time.strftime('%Y%m%d-%H%M%S'))
    ap.add_argument('--list-path', help='probe/inspect: list one PSP directory')
    ap.add_argument('--level', type=int, choices=range(31), metavar='0..30', help='volume: firmware volume level')
    ap.add_argument('--rom-directory', help='start: initial ROM browser folder (no ROMs copied)')
    ap.add_argument('--rom', help='start: load a ROM directly from a PSP path')
    a = ap.parse_args()
    if a.action == 'prepare':
        a.rust = True
    if (a.rust and a.action not in ('prepare', 'start')) or (a.self_test and not a.rust):
        ap.error('Use prepare --rust ou start --rust para ativar o autoteste.')
    if a.action == 'verify-report':
        if not a.report:
            ap.error('Informe o caminho de frog-test.txt.')
        verify_report(a.report)
        return
    if a.report:
        ap.error('Informe o caminho de frog-test.txt somente com verify-report.')
    if a.rust and (a.rom or a.rom_directory):
        ap.error('--rom e --rom-directory estão disponíveis no carregador antigo.')
    if a.action in ('prepare', 'start'):
        if not re.fullmatch(r'[A-Za-z0-9_-]{1,64}', a.tag):
            ap.error('Tag inválida.')
        folder = ROOT / 'dist/psplink' / a.tag
        if a.action == 'prepare':
            print(json.dumps(prepare_rust(folder, a.self_test), indent=2))
            return
        if not a.host_root or not a.host_root.is_dir():
            ap.error('Informe --host-root com a raiz já servida pelo usbhostfs_pc.')
        if a.rust:
            state = frozen_rust(folder, a.self_test)

    shared = shared_controller(a.shared_root)

    if a.action == 'recover-directory':
        shared.lock_take('hardware-info', OWNER)
        try:
            command(shared, 'cd host0:/')
            command(shared, 'pwd')
            command(shared, 'modlist')
        finally:
            shared.lock_free()
        return

    if a.action == 'status':
        info = shared.lock_read()
        print(json.dumps(info, indent=2))
        if not shared.lock_alive(info) or info.get('owner') == OWNER:
            command(shared, 'modlist')
        return

    if a.action == 'inspect':
        shared.lock_take('hardware-info', OWNER)
        try:
            for text in ['pspver', 'ver', 'meminfo', 'modlist', 'pwd', 'ls ms0:/PSP/GAME']:
                command(shared, text)
            if a.list_path:
                command(shared, 'ls ' + quote_path(a.list_path))
        finally:
            shared.lock_free()
        return

    if a.action == 'start':
        if a.rom:
            quote_path(a.rom)
        shared.lock_take('start', OWNER)
        launched = False
        try:
            modules = command(shared, 'modlist')
            if 'UID' not in modules or 'NFSU2 PSP Viewer' in modules or 'DaedalusX64' in modules or 'FrogN64' in modules:
                raise RuntimeError('PSPLink não está livre para carregar o FrogN64.')
            game = folder / 'game'
            if not a.rust:
                folder.mkdir(parents=True, exist_ok=False)
                shutil.copytree(ROOT / 'dist/package/PSP/GAME/FrogN64', game)
                if a.rom_directory:
                    quote_path(a.rom_directory)
                    (game / 'frogn64-directory.txt').write_text(a.rom_directory + '\n')
                prx = (ROOT / 'build/Source/daedalus.prx').read_bytes()
                verify_prx((game / 'EBOOT.PBP').read_bytes(), prx)
                (game / 'run.prx').write_bytes(prx)
                shutil.copy2(ROOT / 'build/Source/daedalus', folder / 'daedalus.elf')
                build_info = (game / 'BUILD-INFO.txt').read_text()
                match = re.search(r'^Revision: ([0-9a-f]{40})$', build_info, re.MULTILINE)
                if not match:
                    raise RuntimeError('O pacote não informa sua revisão de build.')
                state = {'revision': match.group(1), 'prx_sha256': sha256(prx),
                         'rom': a.rom, 'audio': 'upstream default (disabled on PSP)'}
            link = a.host_root / ('pspn64-' + a.tag)
            link.symlink_to(game.resolve())
            state.update({'owner': OWNER, 'folder': str(folder), 'host_link': str(link),
                          'remote': 'host0:/' + link.name, 'started_at': time.time(),
                          'controller_sha256': sha256(Path(__file__).read_bytes())})
            STATE.parent.mkdir(parents=True, exist_ok=True)
            STATE.write_text(json.dumps(state, indent=2))
            (folder / 'session.json').write_text(json.dumps(state, indent=2))
            for text in ['pspver', 'ver', 'meminfo', 'pwd']:
                command(shared, text, folder)
            command(shared, 'cd ' + state['remote'], folder)
            if state['remote'] not in command(shared, 'pwd', folder):
                raise RuntimeError('PSPLink não confirmou o diretório isolado.')
            stop = threading.Event()
            threads = []
            errors = []
            try:
                for port, name in [(10002, 'stdout.log'), (10003, 'stderr.log')]:
                    ready = threading.Event()
                    thread = threading.Thread(target=capture_tty, args=(port, folder / name, ready, stop, errors))
                    thread.start()
                    threads.append(thread)
                    if not ready.wait(5) or errors:
                        raise RuntimeError(f'Não foi possível conectar a captura de logs: {errors}')
                launched = True
                load = state['remote'] + '/run.prx'
                if a.rom:
                    load += ' ' + quote_path(a.rom)
                command(shared, load, folder, timeout=30)
                if a.self_test:
                    result = wait_for_report(folder, state['source_sha256'])
                    if result in ('INVALID', 'TIMEOUT'):
                        raise RuntimeError(f'Autoteste sem confirmação ({result}). '
                                           'Trava preservada. Confira o relatório antes de usar stop.')
                else:
                    time.sleep(8)
                for text in ['modlist', 'meminfo', 'exprint', 'power', 'thlist']:
                    command(shared, text, folder)
                screenshot(shared, state, folder)
                if a.self_test and result == 'FAIL':
                    raise RuntimeError('Autoteste Rust falhou. Consulte frog-test.txt e use stop para liberar o PSP.')
            finally:
                stop.set()
                for thread in threads:
                    thread.join(timeout=2)
            print(f'Sessão ativa; evidências: {folder}. Use stop para liberar o PSP.')
        except BaseException:
            # Once load was attempted, keep ownership until an explicit reset.
            if not launched:
                shared.lock_free()
            raise
        return

    state, folder = read_state(shared)
    if a.action == 'shot':
        screenshot(shared, state, folder)
    elif a.action == 'volume':
        if a.level is None:
            raise ValueError('Informe --level 0..30.')
        helper = ROOT / 'Tools/psp-volume/volume.prx'
        if not helper.is_file():
            raise RuntimeError('Compile Tools/psp-volume antes de usar volume.')
        target = folder / 'game/psplink-volume.prx'
        shutil.copy2(helper, target)
        report_name = f'volume-{time.time_ns()}.txt'
        report = folder / 'game' / report_name
        result = command(shared, state['remote'] + '/psplink-volume.prx' +
                         f' {a.level} ' + quote_path(state['remote'] + '/' + report_name), folder)
        uid = re.search(r'UID: (0x[0-9A-Fa-f]+) Name: FrogN64Volume', result)
        deadline = time.monotonic() + 5
        while uid and time.monotonic() < deadline:
            if report.is_file() and 'mute_after=' in report.read_text():
                break
            time.sleep(0.1)
        if not uid or not report.is_file() or 'mute_after=' not in report.read_text():
            raise RuntimeError('O utilitário de volume não produziu confirmação; confira commands.log.')
        values = dict(line.split('=', 1) for line in report.read_text().splitlines())
        print(report.read_text())
        stopped = command(shared, 'modstop ' + uid.group(1), folder)
        if 'Status 0x00000000' not in stopped:
            raise RuntimeError('O utilitário não confirmou parada; não será descarregado.')
        command(shared, 'modunld ' + uid.group(1), folder)
        if (int(values['set_result']) < 0 or int(values['unmute_result']) < 0 or
                int(values['after']) != a.level or int(values['mute_after']) != 0):
            raise RuntimeError('O firmware não confirmou o volume solicitado.')
        print(f'Volume do sistema confirmado: {a.level}/30, mute desativado.')
    elif a.action == 'probe':
        for text in ['modlist', 'meminfo', 'exprint', 'power', 'thlist']:
            command(shared, text, folder)
        if a.list_path:
            command(shared, 'ls ' + quote_path(a.list_path), folder)
    elif a.action == 'stop':
        try:
            command(shared, 'reset', folder, timeout=6)
        except (subprocess.TimeoutExpired, RuntimeError):
            print('Tentativa de reset sem resposta; aguardando reconexão sem reenviar reset.')
        # Wait for the USB reconnect once; never resend reset during recovery.
        time.sleep(5)
        deadline = time.monotonic() + 90
        while time.monotonic() < deadline:
            try:
                answer = command(shared, 'modlist', folder, timeout=3)
                if 'UID' in answer and 'DaedalusX64' not in answer and 'FrogN64' not in answer:
                    command(shared, 'cd host0:/', folder)
                    if 'host0:/' not in command(shared, 'pwd', folder):
                        raise RuntimeError('O diretório do shell não foi restaurado.')
                    Path(state['host_link']).unlink(missing_ok=True)
                    (folder / 'stop.json').write_text(json.dumps({'stopped_at': time.time(), 'psplink_reconnected': True}, indent=2))
                    shared.lock_free()
                    STATE.unlink(missing_ok=True)
                    print('PSPLink pronto, sessão liberada.')
                    return
            except (subprocess.TimeoutExpired, RuntimeError):
                pass
            time.sleep(5)
        raise RuntimeError('PSPLink não reconectou. Trava preservada para recuperação.')


if __name__ == '__main__':
    try:
        main()
    except subprocess.TimeoutExpired:
        raise SystemExit('PSPLink sem resposta. Deixe o jogo pausado antes de consultar ou ajustar o volume; um timeout não confirma cancelamento.')
    except (OSError, RuntimeError, ValueError, BadZipFile) as exc:
        raise SystemExit(str(exc))
