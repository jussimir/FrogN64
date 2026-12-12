# SPDX-License-Identifier: GPL-2.0-or-later
"""Offline fixtures for the PPSSPP launcher. No emulator or game files needed."""
from contextlib import redirect_stdout
from io import StringIO
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'Tools'))
import benchmark_rust_psp as bench

BUILD = 'ab' * 32
SESSION = dict(source_sha256=BUILD, mode='ipl3', ram_mib=4, limit=30_000_000, execution='batch')
STOP = f"""build={BUILD}
mode=ipl3
ram_mib=4
limit=30000000
execution=batch
input=none
idle_batched=0
ram_fnv1a=abcddcba
retired=8192
pc=80000400
elapsed_us=1234
cpu_mhz=222
boot_us=100
vi_fields=0
rsp_audio_tasks=0
rsp_audio_commands=0
rsp_graphics_tasks=0
rsp_triangles=0
dp_syncs=0
video=none
fault=RspStart(0)
result=STOP
"""


class BootBenchmark(unittest.TestCase):
    def test_rgba_must_match_the_eboot_before_exporting_a_png(self):
        tmp = ROOT / 'dist/tmp'
        tmp.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=tmp) as name:
            folder = Path(name)
            (folder / 'game').mkdir()
            raw = folder / 'game/frog-frame.rgba'
            raw.write_bytes(bytes(4))
            report = dict(video='1x1', frame_fnv1a='4b95f515')
            png = folder / 'frame.png'
            self.assertEqual(bench.save_frame(folder, report), bench.digest(png))
            self.assertTrue(png.read_bytes().startswith(b'\x89PNG\r\n\x1a\n'))
            for data in (bytes(3), bytes([1, 0, 0, 0])):
                raw.write_bytes(data)
                with self.assertRaises(ValueError):
                    bench.save_frame(folder, report)

    def test_compare_refuses_different_machine_states_and_roms(self):
        fast = dict(archive_sha256='a', rom_sha256='b', headless_sha256='c', psp_model='slim',
                    graphics='software', report=bench.parse_report(STOP, SESSION))
        reference = dict(fast, report=dict(fast['report'], execution='scalar', elapsed_us=2468))
        self.assertEqual(bench.compare(fast, reference), 2)
        for key in ('pc', 'ram_fnv1a', 'vi_fields', 'retired', 'video', 'fault', 'cpu_mhz',
                    'rsp_graphics_tasks', 'rsp_triangles', 'frame_fnv1a', 'dp_syncs'):
            with self.subTest(key=key), self.assertRaises(ValueError):
                bench.compare(fast, dict(reference, report={**reference['report'], key: 'different'}))
        with self.assertRaises(ValueError):
            bench.compare(fast, dict(reference, rom_sha256='other'))

    def test_limit_with_vi_fields_is_not_gameplay(self):
        text = STOP.split('fault=')[0].replace('8192', '30000000')
        text = text.replace('vi_fields=0', 'vi_fields=12').replace(
            'video=none', 'video=320x240\nnon_black_pixels=42\nframe_fnv1a=0123cdef')
        report = bench.parse_report(text + 'result=LIMIT\n', SESSION)
        self.assertEqual(report['retired'], 30_000_000)
        self.assertEqual(report['vi_fields'], 12)
        self.assertNotIn('fps', report)
        for invalid in (text.replace('=42', '=76801'), text.replace('frame_fnv1a=', 'removed='),
                        text.replace('320x240', 'none'), text.replace('rsp_audio_commands=0', '')):
            with self.assertRaises(ValueError):
                bench.parse_report(invalid + 'result=LIMIT\n', SESSION)

    def test_rejects_wrong_build_settings_or_counters(self):
        for old, new in [(BUILD, 'cd' * 32), ('ipl3', 'direct'), ('ram_mib=4', 'ram_mib=8'),
                         ('input=none', 'input=dam'),
                         ('limit=30000000', 'limit=1234'), ('8192', '-1'), ('8192', '30000001'),
                         ('STOP', 'LIMIT'), ('STOP', 'RUNNING'), ('STOP', 'ERROR'),
                         ('STOP', 'STOP\nresult=STOP'), ('pc=', 'bad='), ('none', '0x0')]:
            with self.subTest(new=new), self.assertRaises(ValueError):
                bench.parse_report(STOP.replace(old, new), SESSION)

    def test_uses_only_a_local_copy_and_records_failure_pc(self):
        tmp = ROOT / 'dist/tmp'
        tmp.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=tmp) as name:
            root = Path(name)
            dist = root / 'dist'
            dist.mkdir()
            rom = root / 'dummy.z64'
            rom.write_bytes(b'synthetic')
            archive = dist / 'FrogN64Rust-PSP.zip'
            files = dict.fromkeys(bench.psp_run.RUST_FILES, b'test')
            info = (f"FrogN64 Rust 0.2.0\nRevision: {'0' * 40}\nSource-SHA256: {BUILD}\n"
                    f"{bench.psp_run.sha256(files['EBOOT.PBP'])}  EBOOT.PBP\n")
            files['BUILD-INFO.txt'] = info.encode()
            with ZipFile(archive, 'w') as z:
                for path, data in files.items():
                    z.writestr('PSP/GAME/FrogN64Rust/' + path, data)
            before = bench.digest(archive)
            argv = ['bench', str(rom), '--headless', sys.executable, '--model', '1000',
                    '--instructions', '30000000']

            def synthetic_run(folder, args):
                game = folder / 'game'
                self.assertEqual((game / 'frog-bench.cfg').read_text(), 'ipl3 4 30000000 batch\n')
                self.assertFalse((game / 'frog-selftest.flag').exists())
                self.assertEqual((game / 'Roms/benchmark.z64').read_bytes(), rom.read_bytes())
                return STOP

            with patch.object(bench, 'ROOT', root), patch.object(bench, 'run', synthetic_run), \
                    patch.object(sys, 'argv', argv), patch.object(sys, 'platform', 'darwin'), \
                    redirect_stdout(StringIO()):
                bench.main()
            [result] = (dist / 'benchmarks').glob('*/result.json')
            session = json.loads(result.read_text())
            self.assertEqual(before, bench.digest(archive))
            self.assertEqual(session['archive_sha256'], before)
            self.assertEqual(session['rom_sha256'], bench.digest(rom))
            self.assertEqual(session['report']['pc'], '80000400')
            self.assertEqual(session['report']['fault'], 'RspStart(0)')
            self.assertIsNone(session['gameplay_fps'])


if __name__ == '__main__':
    unittest.main()
