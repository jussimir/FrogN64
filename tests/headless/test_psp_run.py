# SPDX-License-Identifier: GPL-2.0-or-later
"""No PSP, PSPLink, sibling checkout, compiler or network is needed."""
from contextlib import ExitStack, redirect_stderr, redirect_stdout
from io import StringIO
import json
from pathlib import Path
import struct
import sys
import tempfile
import unittest
from unittest.mock import patch
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'Tools'))
import psp_run as link

SOURCE = 'a1' * 32
REVISION = '0b' * 20
TITLE = 'FrogN64 Rust 0.2.0'


def report(build=SOURCE, result='PASS'):
    text = f'{TITLE}\nbuild={build}\nfirmware=06060010\ncpu_mhz=222\nbus_mhz=111\n'
    for mib in (4, 8):
        text += f'''
[ram_{mib}_mib]
ipl3_pi_cop1_sp_tlb=PASS
pond_boot_us=92000
frame_0=7d0bfd14
frame_6=5ad94ec8
frame_12=7d0bfd14
frame_31=7d0bfd14
updates=32
retired=524288
cpu_us=372537
video_us=395716
wait_us=272422
max_cpu_plus_video_us=27864
ram_{mib}=PASS
'''
    return text + f'\nresult={result}\n'


def mips(file_type, code=b'CODE'):
    # ELF32 MIPS, one allocated executable section and a null section.
    data = bytearray(144)
    struct.pack_into('<16sHHIIIIIHHHHHH', data, 0, b'\x7fELF\x01\x01\x01',
                     file_type, 8, 1, 0x1000, 0, 64, 0, 52, 32, 0, 40, 2, 0)
    struct.pack_into('<10I', data, 104, 0, 1, 6, 0x1000, 144, len(code), 0, 0, 4, 0)
    return bytes(data) + code


def package(prx):
    return struct.pack('<4sI8I', b'\0PBP', 0x10000, *([40] * 7), 40 + len(prx)) + prx


class RustSession(unittest.TestCase):
    def setUp(self):
        temp = ROOT / 'dist/tmp'
        temp.mkdir(parents=True, exist_ok=True)
        stack = ExitStack()
        self.addCleanup(stack.close)
        self.root = Path(stack.enter_context(tempfile.TemporaryDirectory(dir=temp))).resolve()
        self.release = self.root / 'rust/psp/target/mipsel-sony-psp/release'
        self.release.mkdir(parents=True)
        self.elf = self.release / 'frogn64-psp'
        self.elf.write_bytes(mips(2))
        self.prx = self.release / 'frogn64-psp.prx'
        self.prx.write_bytes(mips(0xffa0))
        self.host = self.root / 'host0'
        self.host.mkdir()
        self.folder = self.root / 'dist/psplink/hw'
        (self.root / 'dist').mkdir()
        self.zip = self.root / 'dist/FrogN64Rust-PSP.zip'
        self.files = dict.fromkeys(link.RUST_FILES, b'fixture')
        self.files['BUILD-INFO.txt'] = f'{TITLE}\nRevision: {REVISION}\nSource-SHA256: {SOURCE}\n'.encode()
        self.files['EBOOT.PBP'] = package(self.prx.read_bytes())
        self.pack()
        stack.enter_context(patch.object(link, 'ROOT', self.root))
        stack.enter_context(patch.object(link, 'STATE', self.folder.parent / 'session.json'))
        self.controller = stack.enter_context(patch.object(link, 'shared_controller'))
        self.shared = self.controller.return_value
        self.shared.lock_read.return_value = {'owner': link.OWNER}
        self.shell = stack.enter_context(patch.object(link, 'command', side_effect=self.pspsh))
        self.screenshot = stack.enter_context(patch.object(link, 'screenshot'))
        stack.enter_context(patch.object(link, 'capture_tty', side_effect=self.capture))
        stack.enter_context(patch.object(link.time, 'sleep'))
        self.outcome = 'PASS'
        self.build = SOURCE

    def pack(self):
        with ZipFile(self.zip, 'w') as archive:
            for name, data in self.files.items():
                archive.writestr('PSP/GAME/FrogN64Rust/' + name, data)

    def cli(self, *args):
        with patch.object(sys, 'argv', ['psp_run.py', *args]), redirect_stdout(StringIO()) as out, redirect_stderr(StringIO()):
            link.main()
        return out.getvalue()

    def prepare(self):
        self.cli('prepare', '--rust', '--self-test', '--tag', 'hw')

    def start(self):
        self.cli('start', '--rust', '--self-test', '--tag', 'hw', '--host-root', str(self.host))

    def pspsh(self, shared, command, folder=None, timeout=12):
        if command == 'modlist':
            return 'UID: 0000 Name: PSPLink'
        if command == 'pwd':
            return 'host0:/pspn64-hw'
        if command.endswith('/run.prx') and (folder / 'game/frog-selftest.flag').exists():
            (folder / 'game/frog-test.txt').write_text(report(self.build, self.outcome))
        return ''

    @staticmethod
    def capture(port, path, ready, stop, errors):
        path.write_text('sample log')
        ready.set()

    def test_prepare_is_local_and_immutable(self):
        self.prepare()
        self.controller.assert_not_called()
        self.shell.assert_not_called()
        self.assertFalse(link.STATE.exists())
        self.assertFalse(any(self.host.iterdir()))
        state = json.loads((self.folder / 'session.json').read_text())
        self.assertEqual((state['source_sha256'], state['revision']), (SOURCE, REVISION))
        self.assertEqual(state['archive_sha256'], link.sha256(self.zip.read_bytes()))
        self.assertEqual(state['prx_sha256'], link.sha256(self.prx.read_bytes()))
        self.assertTrue((self.folder / 'game/frog-selftest.flag').is_file())
        with self.assertRaises(FileExistsError):
            self.prepare()
        self.zip.write_bytes(b'new build')
        self.prx.write_bytes(b'changed')
        self.start()
        self.shared.lock_take.assert_called_once_with('start', link.OWNER)
        self.assertEqual((self.folder / 'game/run.prx').read_bytes(), mips(0xffa0))
        self.assertEqual(json.loads((self.folder / 'self-test.json').read_text())['result'], 'PASS')
        self.assertEqual((self.folder / 'stdout.log').read_text(), 'sample log')
        self.assertTrue(link.STATE.is_file())
        self.shared.lock_free.assert_not_called()
        self.cli('stop')
        self.shared.lock_free.assert_called_once()
        self.assertFalse(link.STATE.exists())
        self.assertFalse(any(self.host.iterdir()))
        with self.assertRaises(ValueError):
            self.start()

    def test_missing_metadata_or_unexpected_files_rejected(self):
        for name, value in [('BUILD-INFO.txt', b'Revision: bad'), ('frog-test.txt', b'result=PASS'),
                            ('../foreign', b'not in the archive'), ('Tests/Hardware.z64', b'')]:
            with self.subTest(name=name), patch.dict(self.files, {name: value}):
                self.pack()
                with self.assertRaises(ValueError):
                    self.prepare()
                self.assertFalse(self.folder.exists())
        self.controller.assert_not_called()

    def test_prx_pbp_and_elf_must_match(self):
        for path, data in [(self.prx, mips(0xffa0, b'PRX!')), (self.elf, mips(2, b'ELF!')),
                           (self.elf, b'truncated')]:
            with self.subTest(path=path):
                original = path.read_bytes()
                path.write_bytes(data)
                with self.assertRaises(ValueError):
                    self.start()
                path.write_bytes(original)
                self.assertFalse(self.folder.exists())
        self.controller.assert_not_called()

    def test_changed_prepared_session_cannot_start(self):
        self.prepare()
        (self.folder / 'game/Tests/Hardware.z64').write_bytes(b'changed')
        with self.assertRaises(ValueError):
            self.start()
        self.controller.assert_not_called()

    def test_menu_only_disallows_stale_test_results(self):
        self.cli('prepare', '--rust', '--tag', 'hw')
        self.assertFalse((self.folder / 'game/frog-selftest.flag').exists())
        with self.assertRaises(ValueError):
            self.start()
        (self.folder / 'game/frog-test.txt').write_text(f'build={SOURCE}\nresult=PASS\n')
        with self.assertRaises(ValueError):
            self.cli('start', '--rust', '--tag', 'hw', '--host-root', str(self.host))
        self.controller.assert_not_called()

    def test_busy_hardware_releases_only_the_new_lock_without_launching(self):
        self.shell.side_effect = None
        self.shell.return_value = 'UID: 1234 Name: FrogN64 Rust'
        with self.assertRaisesRegex(RuntimeError, 'livre'):
            self.start()
        self.shared.lock_take.assert_called_once_with('start', link.OWNER)
        self.shared.lock_free.assert_called_once()
        self.shell.assert_called_once_with(self.shared, 'modlist')
        self.assertFalse(link.STATE.exists())
        self.assertFalse(any(self.host.iterdir()))

    def test_failure_keeps_lock_and_collects_evidence(self):
        self.outcome = 'FAIL'
        with self.assertRaisesRegex(RuntimeError, 'falhou'):
            self.start()
        self.assertIn('result=FAIL', (self.folder / 'frog-test.txt').read_text())
        self.screenshot.assert_called_once()
        self.shared.lock_free.assert_not_called()
        self.assertTrue(link.STATE.is_file())

    def test_wrong_build_cannot_pass(self):
        self.build = 'bad'
        with self.assertRaisesRegex(RuntimeError, 'INVALID'):
            self.start()
        self.screenshot.assert_not_called()
        self.shared.lock_free.assert_not_called()

    def test_running_is_never_success_and_timeout_preserves_partial_report(self):
        self.prepare()
        report = self.folder / 'game/frog-test.txt'
        report.write_text('result=RUNNING\n')
        with redirect_stdout(StringIO()):
            self.assertEqual(link.wait_for_report(self.folder, SOURCE, timeout=0), 'TIMEOUT')
        self.assertEqual((self.folder / 'frog-test.txt').read_bytes(), report.read_bytes())

    def test_running_to_pass_only_polls_the_local_file(self):
        self.prepare()
        path = self.folder / 'game/frog-test.txt'
        path.write_text(f'build={SOURCE}\nresult=RUNNING\n')
        link.time.sleep.side_effect = lambda _: path.write_text(report())
        with redirect_stdout(StringIO()):
            self.assertEqual(link.wait_for_report(self.folder, SOURCE), 'PASS')
        self.shell.assert_not_called()
        self.assertEqual((self.folder / 'frog-test.txt').read_bytes(), path.read_bytes())

    def test_manual_report_only_needs_the_zip(self):
        self.elf.unlink()
        self.prx.unlink()
        self.host.rmdir()
        path = self.root / 'frog-test.txt'
        path.write_bytes(report().replace('\n', '\r\n').encode())
        output = self.cli('verify-report', str(path))
        for field in ('PASS', SOURCE, TITLE, '4 MiB', '8 MiB'):
            self.assertIn(field, output)
        self.assertFalse(self.folder.parent.exists())
        self.controller.assert_not_called()
        self.shell.assert_not_called()

    def test_hle_requires_all_rsp_checks_in_both_memory_sizes(self):
        title = 'FrogN64 Rust 0.3.0'
        keys = ('rsp_mix', 'rsp_display_list', 'sp_dp_irq')
        data = report().replace(TITLE, title).replace(
            'updates=', ''.join(f'{key}=PASS\n' for key in keys) + 'updates=')
        self.assertEqual(link.validate_report(data.encode(), title, SOURCE)[0], 'PASS')
        for key in keys:
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, key):
                link.validate_report(data.replace(key, 'missing', 1).encode(), title, SOURCE)

    def test_manual_report_must_identify_packaged_version_and_build(self):
        path = self.root / 'frog-test.txt'
        path.write_text(report())
        info = self.files['BUILD-INFO.txt']
        for old, new, reason in [(TITLE, 'FrogN64 Rust 0.2.1', 'Versão'),
                                 (SOURCE, 'b' * 64, 'Source-SHA256')]:
            with self.subTest(field=old), patch.dict(self.files, {'BUILD-INFO.txt': info.replace(old.encode(), new.encode())}):
                self.pack()
                with self.assertRaisesRegex(ValueError, reason):
                    self.cli('verify-report', str(path))
        self.files.pop('BUILD-INFO.txt')
        self.pack()
        with self.assertRaisesRegex(ValueError, 'BUILD-INFO'):
            self.cli('verify-report', str(path))
        self.controller.assert_not_called()

    def test_failed_or_incomplete_report_has_a_diagnostic(self):
        path = self.root / 'frog-test.txt'
        for content, reason in [
            (report(result='FAIL').replace('ram_8=PASS', 'ram_8=FAIL\nerror=TLB translated read'), 'TLB translated read'),
            (report(result='RUNNING'), 'incompleto'), (report().split('result=')[0], 'incompleto'),
            (report() + 'result=PASS\n', 'duplicado'), ('', 'incompleto'),
        ]:
            with self.subTest(reason=reason), self.assertRaisesRegex(ValueError, reason):
                path.write_text(content)
                self.cli('verify-report', str(path))
        self.controller.assert_not_called()

    def test_manual_and_psplink_refuse_bad_measurements_even_with_final_pass(self):
        self.prepare()
        path = self.folder / 'game/frog-test.txt'
        changes = [
            ('[ram_8_mib]', '[ram_4_mib]'), ('ram_4=PASS', ''), ('ram_8=PASS', 'ram_8=FAIL'),
            ('ipl3_pi_cop1_sp_tlb=PASS', 'ipl3_pi_cop1_sp=PASS'),
            ('updates=32', 'updates=31'), ('retired=524288', 'retired=0'),
            ('cpu_us=372537', 'cpu_us=0'), ('wait_us=272422', 'wait_us=-1'),
            ('video_us=395716', 'video_us=4294967296'), ('pond_boot_us=92000', ''),
            ('max_cpu_plus_video_us=27864', 'max_cpu_plus_video_us=1300'),
            ('updates=32', 'updates=31\nupdates=32'),
            *[(f'frame_{i}=', f'frame_{i}=0') for i in (0, 6, 12, 31)],
        ]
        for old, new in changes:
            with self.subTest(field=old):
                path.write_text(report().replace(old, new, 1))
                with self.assertRaises(ValueError):
                    self.cli('verify-report', str(path))
                with redirect_stdout(StringIO()):
                    self.assertEqual(link.wait_for_report(self.folder, SOURCE, timeout=0), 'INVALID')
                self.assertEqual((self.folder / 'frog-test.txt').read_bytes(), path.read_bytes())
                self.assertTrue(json.loads((self.folder / 'self-test.json').read_text())['detail'])
        self.controller.assert_not_called()

    def test_legacy_start_still_uses_legacy_package(self):
        game = self.root / 'dist/package/PSP/GAME/FrogN64'
        game.mkdir(parents=True)
        (game / 'BUILD-INFO.txt').write_text(f'Revision: {REVISION}\n')
        (game / 'EBOOT.PBP').write_bytes(package(b'old'))
        build = self.root / 'build/Source'
        build.mkdir(parents=True)
        (build / 'daedalus.prx').write_bytes(b'old')
        (build / 'daedalus').write_bytes(b'legacy ELF')
        self.cli('start', '--tag', 'hw', '--host-root', str(self.host))
        self.assertEqual((self.folder / 'game/run.prx').read_bytes(), b'old')
        self.assertFalse((self.folder / 'game/frog-selftest.flag').exists())
        self.assertTrue((self.folder / 'daedalus.elf').exists())
        self.shared.lock_take.assert_called_once_with('start', link.OWNER)
        self.shared.lock_free.assert_not_called()


if __name__ == '__main__':
    unittest.main()
