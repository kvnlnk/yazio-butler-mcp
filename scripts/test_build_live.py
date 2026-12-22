"""Offline tests for build-live.py. All client values are synthetic."""

import contextlib
import hashlib
import importlib.util
import io
import os
import pathlib
import sys
import unittest
from unittest import mock

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location(
    "build_live", pathlib.Path(__file__).with_name("build-live.py")
)
build_live = importlib.util.module_from_spec(spec)
spec.loader.exec_module(build_live)

ID = "export const DEFAULT_CLIENT_ID = 'synthetic-id';\n"
SECRET = "export const DEFAULT_CLIENT_SECRET = 'synthetic-secret';\n"


def pin(source):
    return mock.patch.object(build_live, "SHA256", hashlib.sha256(source).hexdigest())


class Defaults(unittest.TestCase):
    def test_reads_both_values(self):
        source = f"// header\n{ID}{SECRET}const other = 'x';\n".encode()
        with pin(source):
            self.assertEqual(
                build_live.defaults(source),
                {
                    "BUTLER_DEFAULT_CLIENT_ID": "synthetic-id",
                    "BUTLER_DEFAULT_CLIENT_SECRET": "synthetic-secret",
                },
            )

    def test_rejects_changed_or_truncated_source(self):
        source = (ID + SECRET).encode()
        with pin(source):
            for changed in (source + b"\n", source[:-1], b""):
                with self.subTest(changed=changed):
                    with self.assertRaisesRegex(SystemExit, "checksum") as error:
                        build_live.defaults(changed)
                    self.assertNotIn("synthetic", str(error.exception))

    def test_rejects_missing_or_malformed_values(self):
        cases = [
            ("DEFAULT_CLIENT_ID", SECRET),
            ("DEFAULT_CLIENT_SECRET", ID),
            ("DEFAULT_CLIENT_ID", ID.replace("synthetic-id", "") + SECRET),
            ("DEFAULT_CLIENT_SECRET", ID + "// " + SECRET),
            ("DEFAULT_CLIENT_SECRET", ID + SECRET.replace("'synthetic-secret'", "process.env.X")),
        ]
        for expected, text in cases:
            source = text.encode()
            with self.subTest(text=text), pin(source):
                with self.assertRaisesRegex(SystemExit, f"Missing {expected} in") as error:
                    build_live.defaults(source)
                self.assertNotIn("synthetic", str(error.exception))


class Main(unittest.TestCase):
    def run_main(self, source, args=(), returncode=0):
        output = io.StringIO()
        with (
            mock.patch.object(build_live.urllib.request, "urlopen") as urlopen,
            mock.patch.object(build_live.subprocess, "run") as run,
            mock.patch.dict(os.environ, {"BUTLER_DEFAULT_CLIENT_ID": "stale", "KEPT": "yes"}),
            contextlib.redirect_stdout(output),
            contextlib.redirect_stderr(output),
        ):
            urlopen.return_value = io.BytesIO(source)
            run.return_value.returncode = returncode
            try:
                code = build_live.main(list(args))
            except SystemExit as error:
                code = error.code
        self.assertEqual(output.getvalue(), "")
        return code, run

    def test_passes_values_only_through_the_environment(self):
        source = (ID + SECRET).encode()
        with pin(source):
            code, run = self.run_main(source, ["--target", "some-target"])
        self.assertEqual(code, 0)
        command, env = run.call_args.args[0], run.call_args.kwargs["env"]
        self.assertEqual(command[:2], ["cargo", "build"])
        self.assertEqual(command[-2:], ["--target", "some-target"])
        self.assertNotIn("synthetic", " ".join(command))
        self.assertEqual(env["BUTLER_DEFAULT_CLIENT_ID"], "synthetic-id")
        self.assertEqual(env["BUTLER_DEFAULT_CLIENT_SECRET"], "synthetic-secret")
        self.assertEqual(env["KEPT"], "yes")

    def test_never_builds_unverified_source(self):
        code, run = self.run_main((ID + SECRET).encode())
        self.assertIn("checksum", code)
        run.assert_not_called()

    def test_reports_cargo_failure(self):
        source = (ID + SECRET).encode()
        with pin(source):
            code, _ = self.run_main(source, returncode=101)
        self.assertEqual(code, 101)


if __name__ == "__main__":
    unittest.main()
