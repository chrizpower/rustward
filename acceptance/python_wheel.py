"""Create a synthetic console script wheel without build tools."""
from pathlib import Path
import sys
import zipfile


PROGRAM = """import os
import runpy
import sys

def main():
    assert os.environ['VIRTUAL_ENV'] == sys.prefix
    assert os.environ['PATH'].split(':')[0] == sys.prefix + '/bin'
    assert 'SYNTHETIC_CREDENTIAL' not in os.environ
    if sys.argv[1:2] == ['--run-probe']:
        del sys.argv[1]
        runpy.run_path('probe.py')
    print(VERSION, *sys.argv[1:], sep='|')
"""


def make_wheel(directory, version):
    dist = f'sample_tool-{version}.dist-info'
    files = {
        'sample_tool.py': PROGRAM + f"\nVERSION = {version!r}\n",
        f'{dist}/WHEEL': 'Wheel-Version: 1.0\nRoot-Is-Purelib: true\nTag: py3-none-any\n',
        f'{dist}/METADATA': f'Metadata-Version: 2.1\nName: sample-tool\nVersion: {version}\n',
        f'{dist}/entry_points.txt': '[console_scripts]\nsample-tool = sample_tool:main\n',
        f'{dist}/RECORD': '',
    }
    path = Path(directory) / f'sample_tool-{version}-py3-none-any.whl'
    with zipfile.ZipFile(path, 'w') as wheel:
        for name, data in files.items():
            wheel.writestr(name, data)
    return path


if __name__ == "__main__":
    make_wheel(*sys.argv[1:])
