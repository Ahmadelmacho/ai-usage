"""Runs share/install.ps1 -CopyOnly on a fake unzipped app, in Windows PowerShell 5.1, the one every Windows PC has."""
import shutil
import subprocess
from pathlib import Path

import pytest

SHARE = Path(__file__).resolve().parent.parent / 'share'
pytestmark = pytest.mark.skipif(shutil.which('powershell.exe') is None, reason='needs Windows PowerShell')


def fake_unzip(folder, with_exe=True):
    folder.mkdir()
    if with_exe:
        (folder / 'AIUsage.exe').write_bytes(b'fake exe')
    (folder / '_internal').mkdir()
    (folder / '_internal' / 'base_library.zip').write_bytes(b'fake lib')
    for name in ('install.ps1', 'Install.cmd'):
        shutil.copy(SHARE / name, folder / name)
    return folder


def install(folder, dest):
    out = subprocess.run(['powershell.exe', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File',
                          str(folder / 'install.ps1'), '-Dest', str(dest), '-CopyOnly'],
                         capture_output=True, text=True, timeout=120)
    return out.stdout + out.stderr


def test_install_then_update_leaves_one_clean_copy(tmp_path):
    dest = tmp_path / 'Programs' / 'AIUsage'
    dest.parent.mkdir()
    first = fake_unzip(tmp_path / 'zip1')
    out = install(first, dest)
    assert 'Install failed' not in out, out
    assert (dest / 'AIUsage.exe').read_bytes() == b'fake exe'

    second = fake_unzip(tmp_path / 'zip2')
    (second / 'AIUsage.exe').write_bytes(b'new exe')
    (dest / 'old_leftover.txt').write_text('from the first install')
    out = install(second, dest)
    assert 'Install failed' not in out, out
    assert (dest / 'AIUsage.exe').read_bytes() == b'new exe'
    assert (dest / '_internal' / 'base_library.zip').exists()
    assert (dest / 'install.ps1').exists() and (dest / 'Install.cmd').exists()
    assert not (dest / 'old_leftover.txt').exists()
    assert not (tmp_path / 'Programs' / 'AIUsage.new').exists()


def test_install_from_inside_the_zip_says_unzip_first(tmp_path):
    folder = fake_unzip(tmp_path / 'zip', with_exe=False)
    dest = tmp_path / 'AIUsage'
    out = install(folder, dest)
    assert 'Install failed: Unzip first' in out
    assert not dest.exists()
