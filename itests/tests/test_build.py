"""Run the embedded build packager against a dependency-free Cargo workspace."""

import ast
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


MODULE = Path(__file__).resolve().parents[1] / "src/tilr_itests/main.py"
BUILD = next(ast.literal_eval(node.value) for node in ast.parse(MODULE.read_text()).body
             if isinstance(node, ast.Assign)
             and any(isinstance(t, ast.Name) and t.id == "BUILD" for t in node.targets))


class BuildTest(unittest.TestCase):
    def test_runtime_artifacts_survive_without_the_build_cache(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / "source"
            source.mkdir()
            (source / "Cargo.toml").write_text(
                '[workspace]\nmembers = ["tilrd", "tilr", "tilr-driver", "tilr-bus"]\nresolver = "2"\n')
            for name in ("tilrd", "tilr", "tilr-driver", "tilr-bus"):
                crate = source / name
                (crate / "src").mkdir(parents=True)
                (crate / "Cargo.toml").write_text(
                    f'[package]\nname = "{name}"\nversion = "0.1.0"\nedition = "2021"\n'
                    '[features]\nfailpoints = []\n')
                (crate / "src/main.rs").write_text(
                    'fn main() { println!("fixture 0.1.0 (test)"); }\n')
                (crate / "build.rs").write_text(
                    'fn main() { println!("cargo:rerun-if-changed=build.rs"); }\n')
                (crate / "tests").mkdir()
                (crate / "tests/build_script.rs").write_text(
                    '#[test]\nfn reads_real_build_stdout() {\n'
                    # Cargo 1.100's build-dir layout keeps it in run/stdout, older Cargo in output.
                    'let build = std::path::Path::new(env!("OUT_DIR")).parent().unwrap();\n'
                    'let path = [build.join("run/stdout"), build.join("output")]\n'
                    '    .into_iter().find(|p| p.exists()).expect("build script stdout");\n'
                    'let output = std::fs::read_to_string(path).unwrap();\n'
                    'assert!(output.contains("cargo:rerun-if-changed=build.rs"));\n}\n')

            examples = source / "tilr-bus/examples"
            examples.mkdir()
            (examples / "test_runtime.rs").write_text(
                'fn main() { println!("test runtime fixture"); }\n')
            for crate, profile in (
                ("tilr-bus", 'std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().to_path_buf()'),
                ("tilrd", 'std::path::Path::new(env!("CARGO_BIN_EXE_tilrd")).parent().unwrap().to_path_buf()'),
            ):
                (source / crate / "tests/runtime.rs").write_text(
                    '#[test]\nfn runs_packaged_example() {\n'
                    f'let profile = {profile};\n'
                    'let example = profile.join("examples/test_runtime");\n'
                    'let output = std::process::Command::new(&example).output()\n'
                    '    .unwrap_or_else(|err| panic!("{}: {err}", example.display()));\n'
                    'assert!(output.status.success());\n'
                    'assert_eq!(output.stdout, b"test runtime fixture\\n");\n}\n')

            # Relocate only the stand's absolute paths; execute the whole BUILD,
            # including its real cargo commands and JSON handling, unchanged.
            paths = {p: str(root / p.lstrip("/")) for p in ("/target-next", "/target", "/out")}

            class Relocate(ast.NodeTransformer):
                def visit_Constant(self, node):
                    if isinstance(node.value, str):
                        for original, relocated in paths.items():
                            if node.value == original or node.value.startswith(original + "/"):
                                return ast.copy_location(ast.Constant(
                                    relocated + node.value[len(original):]), node)
                    return node

            wrapper = root / "tt-build"
            wrapper.write_text(ast.unparse(Relocate().visit(ast.parse(BUILD))))
            env = dict(os.environ, CARGO_TARGET_DIR=paths["/target"],
                       TT_NEXT_PACKAGE_VERSION="0.1.1", CARGO_NET_OFFLINE="true")
            subprocess.run(["cargo", "generate-lockfile", "--offline"], cwd=source,
                           env=env, capture_output=True, check=True)
            # A stale build-script result in each layout: older Cargo and Cargo 1.100.
            stale = [root / "target/debug/build/stale-hash/output",
                     root / "target/debug/build/stale/stale-hash/run/stdout"]
            for path in stale:
                path.parent.mkdir(parents=True)
                path.write_text("must not be exported")
            for phase in ("initial", "cached"):
                with self.subTest(phase=phase):
                    shutil.rmtree(root / "out", ignore_errors=True)
                    built = subprocess.run([sys.executable, str(wrapper)], cwd=source,
                                           env=env, capture_output=True, text=True)
                    self.assertEqual(built.returncode, 0, built.stderr)
                    snapshot = root / "out/rust-target"
                    for path in stale:
                        self.assertFalse((snapshot / path.relative_to(root / "target")).exists())
                    # Hide all original Cargo artifacts and restore only the export.
                    cache = root / "hidden-cache"
                    (root / "target").rename(cache)
                    try:
                        shutil.copytree(snapshot, root / "target")
                        manifest = json.loads((root / "out/manifest.json").read_text())
                        suites = [s for s in manifest["suites"] if s["suite"].endswith("/build_script")]
                        self.assertEqual(len(suites), 4)
                        runtime_suites = [s for s in manifest["suites"] if s["suite"].endswith("/runtime")]
                        self.assertEqual({s["suite"] for s in runtime_suites},
                                         {"tilr-bus/runtime", "tilrd/runtime"})
                        # Mirror the Rust runtime's second mount of the example.
                        example = root / "out/examples/test_runtime"
                        self.assertTrue(example.is_file(), f"build did not export {example}")
                        runtime_example = root / "target/debug/examples/test_runtime"
                        runtime_example.parent.mkdir(parents=True, exist_ok=True)
                        shutil.copy2(example, runtime_example)
                        suites.extend(runtime_suites)
                        for suite in suites:
                            run = subprocess.run([suite["exe"]], cwd=source,
                                                 capture_output=True, text=True)
                            self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
                            self.assertIn("1 passed", run.stdout)
                    finally:
                        shutil.rmtree(root / "target", ignore_errors=True)
                        cache.rename(root / "target")


if __name__ == "__main__":
    unittest.main()
