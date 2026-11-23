"""Build a platform wheel with the matching Rust scheduler from this checkout."""
import json
import shutil
import subprocess
from pathlib import Path

from setuptools import Distribution, setup
from setuptools.command.bdist_wheel import bdist_wheel
from setuptools.command.build_py import build_py


class BuildRuntime(build_py):
    def run(self):
        super().run()
        root = Path(__file__).resolve().parents[2]
        build = subprocess.run(
            ["cargo", "build", "--locked", "--release", "-p", "lunima-python-runtime",
             "--message-format=json-render-diagnostics"],
            cwd=root, stdout=subprocess.PIPE, encoding="utf-8", check=True,
        )
        for line in build.stdout.splitlines():
            record = json.loads(line)
            if record.get("target", {}).get("name") == "lunima-python-runtime" and record.get("executable"):
                executable = Path(record["executable"])
                shutil.copy2(executable, Path(self.build_lib) / "lunima" / executable.name)
                return
        raise RuntimeError("Cargo did not produce the Lunima Python runtime")


class PlatformWheel(bdist_wheel):
    def get_tag(self):
        return "py3", "none", super().get_tag()[2]


class PlatformDistribution(Distribution):
    def has_ext_modules(self):
        return True


setup(cmdclass={"build_py": BuildRuntime, "bdist_wheel": PlatformWheel},
      distclass=PlatformDistribution)
