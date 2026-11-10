"""Runs get.ps1 in Windows PowerShell 5.1 against a fake GitHub on 127.0.0.1 with a small fake AIUsage.zip."""
import hashlib
import io
import json
import os
import shutil
import subprocess
import threading
import zipfile
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
pytestmark = pytest.mark.skipif(shutil.which('powershell.exe') is None, reason='needs Windows PowerShell')


def fake_zip():
    """Same layout as pack.ps1 makes: one 'AI Usage' folder with the app and the installer."""
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, 'w') as z:
        z.writestr('AI Usage/AIUsage.exe', b'fake exe v2')
        z.writestr('AI Usage/_internal/base_library.zip', b'fake lib')
        for name in ('install.ps1', 'Install.cmd'):
            z.write(ROOT / 'share' / name, f'AI Usage/{name}')
    return buf.getvalue()


@pytest.fixture
def github():
    """Serves /repos/.../releases/latest and the zip; set .digest to change what the API lists."""
    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            if self.path.endswith('/releases/latest'):
                body = json.dumps({'tag_name': 'v9.0.0', 'draft': False, 'prerelease': False, 'assets': [
                    {'name': 'AIUsage.zip', 'digest': srv.digest,
                     'browser_download_url': f'{srv.url}/download/AIUsage.zip'}]}).encode()
            elif self.path == '/download/AIUsage.zip':
                body = srv.zip
            else:
                self.send_response(404)
                self.end_headers()
                return
            self.send_response(200)
            self.send_header('Content-Length', str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *a):
            pass

    srv = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    srv.zip = fake_zip()
    srv.digest = 'sha256:' + hashlib.sha256(srv.zip).hexdigest()
    srv.url = f'http://127.0.0.1:{srv.server_address[1]}'
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    yield srv
    srv.shutdown()
    srv.server_close()


def get(api, dest, shell='powershell.exe', env=None):
    out = subprocess.run([shell, '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', str(ROOT / 'get.ps1'),
                          '-Api', api, '-Dest', str(dest), '-CopyOnly'], capture_output=True, text=True, timeout=120,
                         env=env)
    return out.stdout + out.stderr


@pytest.mark.parametrize('shell', ['powershell.exe', pytest.param('pwsh.exe', marks=pytest.mark.skipif(
    shutil.which('pwsh.exe') is None, reason='PowerShell 7 not installed'))])
def test_good_digest_installs(github, tmp_path, shell):
    dest = tmp_path / 'AIUsage'
    out = get(github.url, dest, shell)
    assert 'Install failed' not in out, out
    assert 'Downloading AI Usage v9.0.0' in out
    assert (dest / 'AIUsage.exe').read_bytes() == b'fake exe v2'
    assert (dest / 'install.ps1').exists() and (dest / '_internal' / 'base_library.zip').exists()


def test_update_replaces_the_old_copy(github, tmp_path):
    dest = tmp_path / 'AIUsage'
    dest.mkdir()
    (dest / 'AIUsage.exe').write_bytes(b'old exe')
    out = get(github.url, dest)
    assert 'Install failed' not in out, out
    assert (dest / 'AIUsage.exe').read_bytes() == b'fake exe v2'
    assert sorted(p.name for p in tmp_path.iterdir()) == ['AIUsage']  # no .new or .old left behind


@pytest.mark.parametrize('digest', ['sha256:' + '0' * 64, None, '', 'md5:abc'])
def test_wrong_or_missing_digest_installs_nothing(github, tmp_path, digest):
    github.digest = digest
    dest = tmp_path / 'AIUsage'
    dest.mkdir()
    (dest / 'AIUsage.exe').write_bytes(b'old exe')
    out = get(github.url, dest)
    assert 'Install failed:' in out
    assert (dest / 'AIUsage.exe').read_bytes() == b'old exe'
    assert sorted(p.name for p in tmp_path.iterdir()) == ['AIUsage']  # no AIUsage.new left behind


def test_api_down_says_install_failed(github, tmp_path):
    url = github.url
    github.shutdown()
    github.server_close()
    out = get(url, tmp_path / 'AIUsage')
    assert 'Install failed:' in out
    assert not (tmp_path / 'AIUsage').exists()


def test_works_through_irm_iex(github, tmp_path):
    """The README command pipes the script text into iex, where no parameters can be passed: run it that way,
    with the defaults pointed at the fake server and the test folder."""
    dest = tmp_path / 'AIUsage'
    text = (ROOT / 'get.ps1').read_text(encoding='utf-8')
    text = text.replace("$Api = 'https://api.github.com'", f"$Api = '{github.url}'")
    text = text.replace('[string]$Dest,', f"[string]$Dest = '{dest}',").replace('[switch]$CopyOnly', '[switch]$CopyOnly = $true')
    assert github.url in text and str(dest) in text and '$CopyOnly = $true' in text  # never the real install
    script = tmp_path / 'served.ps1'
    script.write_text(text, encoding='utf-8')
    out = subprocess.run(['powershell.exe', '-NoProfile', '-ExecutionPolicy', 'Restricted', '-Command',  # Windows' default
                          f"Get-Content -Raw -LiteralPath '{script}' | iex; $ErrorActionPreference"],
                         capture_output=True, text=True, timeout=120)
    assert 'Install failed' not in out.stdout + out.stderr, out.stdout + out.stderr
    assert (dest / 'AIUsage.exe').read_bytes() == b'fake exe v2'
    assert out.stdout.strip().endswith('Continue')  # 'Stop' did not leak into the caller's shell


@pytest.mark.skipif(shutil.which('pwsh.exe') is None, reason='PowerShell 7 not installed')
def test_windows_powershell_under_a_pwsh7_module_path(github, tmp_path):
    """The app started from a pwsh 7 terminal hands pwsh 7's PSModulePath to Windows PowerShell, which then
    loads pwsh 7's script modules (Get-FileHash failed there). get.ps1 must still install."""
    pwsh_path = subprocess.run(['pwsh.exe', '-NoProfile', '-Command', '$env:PSModulePath'],
                               capture_output=True, text=True, timeout=60).stdout.strip()
    assert 'PowerShell' in pwsh_path
    env = {k: v for k, v in os.environ.items() if k.upper() != 'PSMODULEPATH'}
    env['PSModulePath'] = pwsh_path
    dest = tmp_path / 'AIUsage'
    out = get(github.url, dest, env=env)
    assert 'Install failed' not in out, out
    assert (dest / 'AIUsage.exe').read_bytes() == b'fake exe v2'
