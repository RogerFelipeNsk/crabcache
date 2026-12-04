"""Determinism and CI check regressions for scripts/gen-charts-v013.py."""

import importlib.util
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parent / "gen-charts-v013.py"


def load_module():
    spec = importlib.util.spec_from_file_location("gen_charts_v013", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


class ChartsV013Tests(unittest.TestCase):
    def test_checked_in_svgs_match_audited_jsons(self):
        proc = subprocess.run(
            [sys.executable, str(SCRIPT), "--check"],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(proc.returncode, 0, msg=proc.stderr or proc.stdout)

    def test_check_rejects_missing_or_stale_svg(self):
        mod = load_module()
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            proc_missing = subprocess.run(
                [sys.executable, str(SCRIPT), "--check", "--out", str(out)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(proc_missing.returncode, 0)

            subprocess.run(
                [sys.executable, str(SCRIPT), "--out", str(out)],
                capture_output=True,
                text=True,
                check=True,
            )
            first = next(iter(mod.GENERATORS))
            (out / first).write_text("<svg>stale</svg>\n")
            proc_stale = subprocess.run(
                [sys.executable, str(SCRIPT), "--check", "--out", str(out)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(proc_stale.returncode, 0)


if __name__ == "__main__":
    unittest.main()
