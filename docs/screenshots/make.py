"""Generate crisp 2x studio screenshots of the Rust + Tauri v2 UI from synthetic data.

    python docs/screenshots/make.py

Captures the real `ui/index.html` in headless Chrome/Edge at 2x DPI (zero real accounts, zero network calls)
and composites them onto studio backdrops with callouts for README.md.
"""
import base64
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter, ImageFont

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
UI_HTML = ROOT / 'ui' / 'index.html'
LOGOS_DIR = ROOT / 'ui' / 'logos'
FONTS = Path(os.environ.get('WINDIR', r'C:\Windows')) / 'Fonts'
SCALE = 2.0


def find_browser() -> str:
    candidates = [
        Path(os.environ.get('PROGRAMFILES', r'C:\Program Files')) / 'Google/Chrome/Application/chrome.exe',
        Path(os.environ.get('PROGRAMFILES(X86)', r'C:\Program Files (x86)')) / 'Google/Chrome/Application/chrome.exe',
        Path(os.environ.get('PROGRAMFILES(X86)', r'C:\Program Files (x86)')) / 'Microsoft/Edge/Application/msedge.exe',
        Path(os.environ.get('PROGRAMFILES', r'C:\Program Files')) / 'Microsoft/Edge/Application/msedge.exe',
    ]
    for p in candidates:
        if p.exists():
            return str(p)
    for name in ('chrome', 'msedge', 'chromium'):
        found = shutil.which(name)
        if found:
            return found
    raise RuntimeError('No Chromium browser (Chrome/Edge) found for screenshot capture')


_font_cache = {}


def font(name: str, px: float, variation: str | None = None):
    key = (name, round(px), variation)
    if key not in _font_cache:
        f = ImageFont.truetype(str(FONTS / name), max(1, round(px)))
        if variation:
            f.set_variation_by_name(variation)
        _font_cache[key] = f
    return _font_cache[key]


def inline_logos() -> dict[str, str]:
    out = {}
    for p in ('claude', 'codex', 'antigravity'):
        data = (LOGOS_DIR / f'{p}.png').read_bytes()
        out[p] = 'data:image/png;base64,' + base64.b64encode(data).decode('ascii')
    return out


def capture_ui(browser: str, payload: dict, width: int, height: int, extra_js: str = '') -> Image.Image:
    """Renders the real `ui/index.html` with a mocked Tauri backend at 2x DPI."""
    logos_json = json.dumps(inline_logos())
    payload_json = json.dumps(payload)
    html = UI_HTML.read_text(encoding='utf-8')
    # Disable CSS transitions so bars/modals settle cleanly at frame 0
    no_anim = '<style>*, *::before, *::after { transition: none !important; animation: none !important; }</style>'
    mock = f"""
{no_anim}
<script>
window.__SHOT_LOGOS = {logos_json};
window.__TAURI__ = {{
  core: {{
    invoke: async (cmd) => (cmd === 'get_payload' ? {payload_json} : null)
  }},
  event: {{ listen: async () => {{}} }}
}};
window.addEventListener('load', () => {{
  setTimeout(() => {{
    document.querySelectorAll('img').forEach((img) => {{
      const m = img.getAttribute('src')?.match(/logos\\/(\\w+)\\.png/);
      if (m && window.__SHOT_LOGOS[m[1]]) img.src = window.__SHOT_LOGOS[m[1]];
    }});
    {extra_js}
    document.querySelectorAll('img').forEach((img) => {{
      const m = img.getAttribute('src')?.match(/logos\\/(\\w+)\\.png/);
      if (m && window.__SHOT_LOGOS[m[1]]) img.src = window.__SHOT_LOGOS[m[1]];
    }});
  }}, 120);
}});
</script>
"""
    html = html.replace('<script>', mock + '\n<script>', 1)
    with tempfile.TemporaryDirectory(prefix='aiusage_shot_') as td:
        html_path = Path(td) / 'shot.html'
        png_path = Path(td) / 'shot.png'
        html_path.write_text(html, encoding='utf-8')
        cmd = [
            browser,
            '--headless=new',
            '--disable-gpu',
            '--hide-scrollbars',
            f'--force-device-scale-factor={SCALE:g}',
            f'--window-size={width},{height}',
            '--virtual-time-budget=1200',
            f'--screenshot={png_path}',
            html_path.as_uri(),
        ]
        subprocess.run(cmd, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=40)
        return Image.open(png_path).convert('RGB')


def make_payload(is_light=False, include_antigravity=True, hub=False, custom_colors=False, open_settings=False):
    theme = 'light' if is_light else 'dark'
    cl_col = '#22c55e' if custom_colors else '#d97757'
    cx_col = '#38bdf8' if custom_colors else '#e6e9ee'
    ag_col = '#a855f7' if custom_colors else '#8c7bd1'

    if hub:
        providers = [
            {
                'id': 'claude', 'name': 'Claude', 'full_name': 'Claude Code',
                'missing': None, 'warning': None, 'stale_note': None, 'reset_note': None,
                'tray_color': '#d97757', 'default_color': '#d97757',
                'rows': [
                    {
                        'key': 'five_hour', 'label': 'Session', 'left_pct': 90, 'pace': None,
                        'bars': [
                            {'left_pct': 92, 'left_exact': 92, 'has_reset': True, 'pace_frac': 0.84, 'countdown': '4h 12m', 'banked': 0, 'initials': 'AE',
                             'card': {'prov': 'claude', 'name': 'Claude', 'email': 'a@example.com', 'scrambled_email': 'x@k4m1n2p.qwe', 'plan': 'Claude Max Subscription', 'host': 'localhost:8317', 'rows': [], 'credits': [], 'busy': False}},
                            {'left_pct': 78, 'left_exact': 78, 'has_reset': True, 'pace_frac': 0.55, 'countdown': '2h 45m', 'banked': 0, 'initials': 'BE',
                             'card': {'prov': 'claude', 'name': 'Claude', 'email': 'b@example.com', 'scrambled_email': 'y@k4m1n2p.qwe', 'plan': 'Claude Max Subscription', 'host': 'localhost:8317', 'rows': [], 'credits': [], 'busy': False}},
                            {'left_pct': 100, 'left_exact': 100, 'has_reset': True, 'pace_frac': 0.96, 'countdown': '4h 58m', 'banked': 0, 'initials': 'CE',
                             'card': {'prov': 'claude', 'name': 'Claude', 'email': 'c@example.com', 'scrambled_email': 'z@k4m1n2p.qwe', 'plan': 'Claude Max Subscription', 'host': 'localhost:8317', 'rows': [], 'credits': [], 'busy': False}},
                        ],
                    },
                    {
                        'key': 'seven_day', 'label': 'Weekly', 'left_pct': 61, 'pace': None,
                        'bars': [
                            {'left_pct': 36, 'left_exact': 36, 'has_reset': True, 'pace_frac': 0.48, 'countdown': '3d 9h', 'banked': 0, 'initials': 'AE',
                             'card': {'prov': 'claude', 'name': 'Claude', 'email': 'a@example.com', 'scrambled_email': 'x@k4m1n2p.qwe', 'plan': 'Claude Max Subscription', 'host': 'localhost:8317', 'rows': [], 'credits': [], 'busy': False}},
                            {'left_pct': 82, 'left_exact': 82, 'has_reset': True, 'pace_frac': 0.80, 'countdown': '5d 14h', 'banked': 0, 'initials': 'BE',
                             'card': {'prov': 'claude', 'name': 'Claude', 'email': 'b@example.com', 'scrambled_email': 'y@k4m1n2p.qwe', 'plan': 'Claude Max Subscription', 'host': 'localhost:8317', 'rows': [], 'credits': [], 'busy': False}},
                            {'left_pct': 65, 'left_exact': 65, 'has_reset': True, 'pace_frac': 0.58, 'countdown': '4d 2h', 'banked': 0, 'initials': 'CE',
                             'card': {'prov': 'claude', 'name': 'Claude', 'email': 'c@example.com', 'scrambled_email': 'z@k4m1n2p.qwe', 'plan': 'Claude Max Subscription', 'host': 'localhost:8317', 'rows': [], 'credits': [], 'busy': False}},
                        ],
                    },
                ],
            },
            {
                'id': 'codex', 'name': 'Codex', 'full_name': 'Codex',
                'missing': None, 'warning': None, 'stale_note': None, 'reset_note': None,
                'tray_color': '#e6e9ee', 'default_color': '#e6e9ee',
                'rows': [
                    {
                        'key': 'codex:300', 'label': 'Session', 'left_pct': 98, 'pace': None,
                        'bars': [
                            {'left_pct': 95, 'left_exact': 95, 'has_reset': True, 'pace_frac': 0.90, 'countdown': '4h 30m', 'banked': 0, 'initials': 'C1',
                             'card': {'prov': 'codex', 'name': 'Codex', 'email': 'c1@example.com', 'scrambled_email': 'k2@m4p1n8q.rty', 'plan': 'ChatGPT Pro 200 Subscription', 'host': 'localhost:8317', 'rows': [], 'credits': [], 'busy': False}},
                            {'left_pct': 100, 'left_exact': 100, 'has_reset': True, 'pace_frac': 0.98, 'countdown': '4h 55m', 'banked': 0, 'initials': 'C2',
                             'card': {'prov': 'codex', 'name': 'Codex', 'email': 'c2@example.com', 'scrambled_email': 'p7@m4p1n8q.rty', 'plan': 'ChatGPT Pro 200 Subscription', 'host': 'localhost:8317', 'rows': [], 'credits': [], 'busy': False}},
                        ],
                    },
                    {
                        'key': 'codex:10080', 'label': 'Weekly', 'left_pct': 73, 'pace': None,
                        'bars': [
                            {'left_pct': 60, 'left_exact': 60, 'has_reset': True, 'pace_frac': 0.33, 'countdown': '2d 8h', 'banked': 0, 'initials': 'C1',
                             'card': {'prov': 'codex', 'name': 'Codex', 'email': 'c1@example.com', 'scrambled_email': 'k2@m4p1n8q.rty', 'plan': 'ChatGPT Pro 200 Subscription', 'host': 'localhost:8317', 'rows': [], 'credits': [], 'busy': False}},
                            {'left_pct': 86, 'left_exact': 86, 'has_reset': True, 'pace_frac': 0.78, 'countdown': '5d 11h', 'banked': 0, 'initials': 'C2',
                             'card': {'prov': 'codex', 'name': 'Codex', 'email': 'c2@example.com', 'scrambled_email': 'p7@m4p1n8q.rty', 'plan': 'ChatGPT Pro 200 Subscription', 'host': 'localhost:8317', 'rows': [], 'credits': [], 'busy': False}},
                        ],
                    },
                ],
            },
        ]
    else:
        providers = [
            {
                'id': 'claude', 'name': 'Claude', 'full_name': 'Claude Code',
                'missing': None, 'warning': None, 'stale_note': None, 'reset_note': None,
                'tray_color': cl_col, 'default_color': '#d97757',
                'rows': [
                    {
                        'key': 'five_hour', 'label': 'Session', 'left_pct': 94, 'pace': 'under',
                        'bars': [{
                            'left_pct': 94, 'left_exact': 94, 'has_reset': True, 'pace_frac': 0.62, 'countdown': '3h 06m', 'banked': 2,
                            'card': {
                                'prov': 'claude', 'name': 'Claude', 'email': 'you@example.com', 'scrambled_email': 'm8q@n5w2k9p.rty',
                                'plan': 'Claude Max Subscription', 'host': 'MY-PC',
                                'rows': [('Left', '94%'), ('Resets', '11:26 AM · in 3h 06m'), ('Even pace', '62% left by now'), ('Restores', '+6% of pool')],
                                'credits': [
                                    {'summary': 'Fable reset · 1 left · expires in 114d', 'action': 'Use', 'kind': 'fable', 'label': 'Fable reset', 'description': '', 'count': 1},
                                    {'summary': 'Full reset · 1 left · expires in 25d', 'action': 'Use', 'kind': 'full', 'label': 'Full reset', 'description': '', 'count': 1},
                                ],
                                'busy': False,
                            },
                        }],
                    },
                    {
                        'key': 'seven_day', 'label': 'Weekly', 'left_pct': 82, 'pace': 'under',
                        'bars': [{
                            'left_pct': 82, 'left_exact': 82, 'has_reset': True, 'pace_frac': 0.65, 'countdown': '4d 13h', 'banked': 2,
                            'card': {
                                'prov': 'claude', 'name': 'Claude', 'email': 'you@example.com', 'scrambled_email': 'm8q@n5w2k9p.rty',
                                'plan': 'Claude Max Subscription', 'host': 'MY-PC',
                                'rows': [('Left', '82%'), ('Resets', '11/20 10:00 PM · in 4d 13h'), ('Even pace', '65% left by now'), ('Restores', '+18% of pool')],
                                'credits': [],
                                'busy': False,
                            },
                        }],
                    },
                ],
            },
            {
                'id': 'codex', 'name': 'Codex', 'full_name': 'Codex',
                'missing': None, 'warning': None, 'stale_note': None, 'reset_note': None,
                'tray_color': cx_col, 'default_color': '#e6e9ee',
                'rows': [
                    {
                        'key': 'codex:primary', 'label': 'Session', 'left_pct': 100, 'pace': 'on',
                        'bars': [{
                            'left_pct': 100, 'left_exact': 100, 'has_reset': True, 'pace_frac': 0.96, 'countdown': '4h 59m', 'banked': 1,
                            'card': {
                                'prov': 'codex', 'name': 'Codex', 'email': 'you@example.com', 'scrambled_email': 'm8q@n5w2k9p.rty',
                                'plan': 'ChatGPT Plus Subscription', 'host': 'MY-PC',
                                'rows': [('Left', '100%'), ('Resets', '1:19 PM · in 4h 59m'), ('Even pace', '96% left by now')],
                                'credits': [{'summary': '1 banked · expires in 27d 17h', 'action': 'Use reset', 'kind': 'codex', 'label': 'Codex reset', 'description': '', 'count': 1}],
                                'busy': False,
                            },
                        }],
                    },
                    {
                        'key': 'codex:secondary', 'label': 'Weekly', 'left_pct': 54, 'pace': 'under',
                        'bars': [{
                            'left_pct': 54, 'left_exact': 54, 'has_reset': True, 'pace_frac': 0.11, 'countdown': '18h 3m', 'banked': 1,
                            'card': {
                                'prov': 'codex', 'name': 'Codex', 'email': 'you@example.com', 'scrambled_email': 'm8q@n5w2k9p.rty',
                                'plan': 'ChatGPT Plus Subscription', 'host': 'MY-PC',
                                'rows': [('Left', '54%'), ('Resets', 'tomorrow at 2:23 AM · in 18h 3m'), ('Even pace', '11% left by now'), ('Restores', '+46% of pool')],
                                'credits': [{'summary': '1 banked · expires in 27d 17h', 'action': 'Use reset', 'kind': 'codex', 'label': 'Codex reset', 'description': '', 'count': 1}],
                                'busy': False,
                            },
                        }],
                    },
                ],
            },
        ]
        if include_antigravity:
            providers.append({
                'id': 'antigravity', 'name': 'Antigravity', 'full_name': 'Antigravity',
                'missing': None, 'warning': None, 'stale_note': None, 'reset_note': None,
                'tray_color': ag_col, 'default_color': '#8c7bd1',
                'rows': [
                    {
                        'key': 'gemini:300', 'label': 'Session · Gemini', 'left_pct': 96, 'pace': 'under',
                        'bars': [{
                            'left_pct': 96, 'left_exact': 96, 'has_reset': True, 'pace_frac': 0.42, 'countdown': '2h 06m', 'banked': 0,
                            'card': {
                                'prov': 'antigravity', 'name': 'Antigravity', 'email': 'you@example.com', 'scrambled_email': 'm8q@n5w2k9p.rty',
                                'plan': 'Google AI Ultra Lite', 'host': 'MY-PC',
                                'rows': [('Left', '96%'), ('Resets', '10:26 AM · in 2h 06m'), ('Even pace', '42% left by now')],
                                'credits': [],
                                'busy': False,
                            },
                        }],
                    },
                    {
                        'key': 'gemini:10080', 'label': 'Weekly · Gemini', 'left_pct': 98, 'pace': 'on',
                        'bars': [{
                            'left_pct': 98, 'left_exact': 98, 'has_reset': True, 'pace_frac': 0.94, 'countdown': '6d 14h', 'banked': 0,
                            'card': {
                                'prov': 'antigravity', 'name': 'Antigravity', 'email': 'you@example.com', 'scrambled_email': 'm8q@n5w2k9p.rty',
                                'plan': 'Google AI Ultra Lite', 'host': 'MY-PC',
                                'rows': [('Left', '98%'), ('Resets', '11/23 10:20 PM · in 6d 14h'), ('Even pace', '94% left by now')],
                                'credits': [],
                                'busy': False,
                            },
                        }],
                    },
                ],
            })

    return {
        'version': '2.0.0',
        'busy': False,
        'checked_text': 'Checked 8:20 AM',
        'update_tag': None,
        'check_label': 'Check for updates',
        'checking_update': False,
        'providers': providers,
        'settings': {
            'theme': theme,
            'is_light': is_light,
            'hub_url': 'http://localhost:8317',
            'hub_saved': True,
            'hub_note': None,
            'zoom': 1.0,
        },
        'open_settings': open_settings,
    }


def backdrop(w: int, h: int, dark: bool = True) -> Image.Image:
    base = Image.new('RGB', (w, h), '#0a0a0f' if dark else '#eef0f4')
    glow = Image.new('RGBA', (w, h), (0, 0, 0, 0))
    g = ImageDraw.Draw(glow)
    if dark:
        g.ellipse([-w * 0.15, -h * 0.2, w * 0.55, h * 0.5], fill=(217, 119, 87, 36))
        g.ellipse([w * 0.45, h * 0.45, w * 1.15, h * 1.15], fill=(140, 123, 209, 38))
    else:
        g.ellipse([-w * 0.15, -h * 0.2, w * 0.55, h * 0.5], fill=(217, 119, 87, 22))
        g.ellipse([w * 0.45, h * 0.45, w * 1.15, h * 1.15], fill=(140, 123, 209, 24))
    glow = glow.filter(ImageFilter.GaussianBlur(max(w, h) * 0.11))
    canvas = Image.alpha_composite(base.convert('RGBA'), glow)
    mask = Image.new('L', (w, h), 0)
    ImageDraw.Draw(mask).rounded_rectangle([0, 0, w - 1, h - 1], radius=36, fill=255)
    out = Image.new('RGBA', (w, h), (0, 0, 0, 0))
    out.paste(canvas, (0, 0), mask)
    edge = Image.new('RGBA', (w, h), (0, 0, 0, 0))
    ImageDraw.Draw(edge).rounded_rectangle(
        [1, 1, w - 2, h - 2], radius=36, width=2,
        outline=(255, 255, 255, 28) if dark else (15, 15, 20, 22),
    )
    return Image.alpha_composite(out, edge)


def paste_window(canvas: Image.Image, img: Image.Image, x: int, y: int, dark: bool = True):
    w, h = img.size
    r = round(12 * SCALE)
    pad = 48
    sh = Image.new('RGBA', (w + pad * 2, h + pad * 2), (0, 0, 0, 0))
    ImageDraw.Draw(sh).rounded_rectangle(
        [pad, pad + 14, pad + w, pad + h + 14], radius=r,
        fill=(0, 0, 0, 175 if dark else 60),
    )
    sh = sh.filter(ImageFilter.GaussianBlur(24))
    canvas.alpha_composite(sh, (x - pad, y - pad))

    mask = Image.new('L', (w * 2, h * 2), 0)
    ImageDraw.Draw(mask).rounded_rectangle([0, 0, w * 2 - 1, h * 2 - 1], radius=r * 2, fill=255)
    win = Image.new('RGBA', (w, h), (0, 0, 0, 0))
    win.paste(img, (0, 0), mask.resize((w, h), Image.LANCZOS))
    edge = Image.new('RGBA', (w * 2, h * 2), (0, 0, 0, 0))
    ImageDraw.Draw(edge).rounded_rectangle(
        [1, 1, w * 2 - 2, h * 2 - 2], radius=r * 2, width=3,
        outline=(255, 255, 255, 42) if dark else (15, 15, 20, 32),
    )
    win = Image.alpha_composite(win, edge.resize((w, h), Image.LANCZOS))
    canvas.alpha_composite(win, (x, y))


def draw_pill(d, x, y, text, f, fill, text_fill, border=None):
    tw = d.textlength(text, font=f)
    pw, ph = round(tw + 28), 38
    d.rounded_rectangle([x, y, x + pw, y + ph], radius=19, fill=fill, outline=border, width=2 if border else 0)
    d.text((x + pw / 2, y + ph / 2), text, font=f, fill=text_fill, anchor='mm')
    return pw


def draw_callout(d, x, y, target_x, target_y, accent, line_hex, title, sub, dark=True):
    ft = font('seguisb.ttf', 28)
    fs = font('segoeui.ttf', 22)
    fg = '#f4f4f6' if dark else '#111116'
    muted = '#a1a1aa' if dark else '#52525b'
    dot_x, dot_y = x - 18, y + 18
    knee_x = x - 48
    d.line([(dot_x, dot_y), (knee_x, dot_y), (target_x, target_y)], fill=line_hex, width=3, joint='curve')
    d.ellipse([target_x - 7, target_y - 7, target_x + 7, target_y + 7], fill=accent,
              outline='#0a0a0f' if dark else '#ffffff', width=2)
    d.ellipse([dot_x - 5, dot_y - 5, dot_x + 5, dot_y + 5], fill=accent)
    d.text((x, y), title, font=ft, fill=fg, anchor='la')
    yy = y + 38
    for line in sub.split('\n'):
        d.text((x, yy), line, font=fs, fill=muted, anchor='la')
        yy += 30


def render_tray_glyph(text: str, color: str, n: int) -> Image.Image:
    img = Image.new('RGBA', (n, n), (0, 0, 0, 0))
    ref = '8' * max(2, len(text))
    variation = 'Bold SemiCondensed' if len(ref) == 2 else 'Bold Condensed'
    f = font('bahnschrift.ttf', 5, variation)
    for px in range(n * 2, 4, -1):
        cand = font('bahnschrift.ttf', px, variation)
        scratch = Image.new('RGBA', (px * 4, px * 3), (0, 0, 0, 0))
        ImageDraw.Draw(scratch).text((px // 2, px // 3), ref, font=cand, fill=color)
        box = scratch.getbbox()
        if box and (box[2] - box[0]) <= n and (box[3] - box[1]) <= n * 0.82:
            f = cand
            break
    s = Image.new('RGBA', (n * 4, n * 3), (0, 0, 0, 0))
    ImageDraw.Draw(s).text((n, n // 2), text, font=f, fill=color)
    ink = s.crop(s.getbbox() or (0, 0, 1, 1))
    img.alpha_composite(ink, ((n - ink.width + 1) // 2, (n - ink.height + 1) // 2))
    return img


def tray_banner() -> Image.Image:
    W, H_px = 960, 244
    canvas = backdrop(W, H_px, dark=True)
    d = ImageDraw.Draw(canvas)
    bar_w, bar_h = 650, 96
    bx, by = (W - bar_w) // 2, 28
    d.rounded_rectangle([bx, by, bx + bar_w, by + bar_h], radius=18, fill='#1b1b20', outline='#30303a', width=2)

    n = 48
    items = [('94', 'Claude', '#d97757', '#7c4838'),
             ('100', 'Codex', '#e6e9ee', '#6e727a'),
             ('96', 'Antigravity*', '#9d8ee0', '#574c85')]
    x = bx + 54
    centers = []
    for text, label, col, tick in items:
        icon = render_tray_glyph(text, col, n)
        canvas.alpha_composite(icon, (x, by + (bar_h - n) // 2))
        centers.append((x + n // 2, label, col, tick))
        x += n + 74

    dx = x - 20
    d.line([(dx, by + 22), (dx, by + bar_h - 22)], fill='#34343e', width=2)
    f_clk = font('segoeui.ttf', 23)
    d.text((dx + 28, by + 32), '8:20 AM', font=f_clk, fill='#ffffff', anchor='lm')
    d.text((dx + 28, by + 64), '11/16/2026', font=f_clk, fill='#c4c4cc', anchor='lm')

    f_lbl = font('seguisb.ttf', 21)
    for cx, label, col, tick in centers:
        d.line([(cx, by + bar_h + 6), (cx, by + bar_h + 24)], fill=tick, width=2)
        d.text((cx, by + bar_h + 32), label, font=f_lbl, fill=col, anchor='ma')

    d.text((W // 2, H_px - 22), '*Antigravity only shows if you have it  ·  Custom colors  ·  Amber at 25%, red at 10%',
           font=font('segoeui.ttf', 18), fill='#9ca3af', anchor='mm')
    return canvas


def hero_dark(browser: str) -> Image.Image:
    # Open frosted hover card on Codex Weekly bar
    extra = "document.querySelector('[data-bar-key=\"codex:codex:secondary:0\"]')?.click();"
    img = capture_ui(browser, make_payload(is_light=False, include_antigravity=True), 660, 830, extra)

    pad_x, pad_top, pad_bot = 56, 124, 56
    rail_w = 500
    W = pad_x + img.width + 52 + rail_w + pad_x
    H_px = pad_top + img.height + pad_bot
    canvas = backdrop(W, H_px, dark=True)
    paste_window(canvas, img, pad_x, pad_top, dark=True)

    d = ImageDraw.Draw(canvas)
    d.text((pad_x, 42), 'Every AI plan limit, one glance away.', font=font('seguisb.ttf', 40),
           fill='#f7f7f9', anchor='la')
    pill_f = font('seguisb.ttf', 19)
    px = W - pad_x
    for label, fill, text_col, border in reversed([
        ('Native Rust · ~7 MB', '#122119', '#6ee7b7', '#23533b'),
        ('Zero tokens spent', '#211512', '#e89578', '#5c3428'),
        ('Updates every 5s', '#1a1728', '#b0a3eb', '#453b70'),
    ]):
        tw = round(d.textlength(label, font=pill_f) + 28)
        px -= tw
        draw_pill(d, px, 48, label, pill_f, fill, text_col, border=border)
        px -= 12

    rx = pad_x + img.width + 76
    draw_callout(
        d, rx, pad_top + 250,
        pad_x + img.width - 54, pad_top + 294,
        '#d97757', '#7c4838', 'Live pace & reset countdown',
        'White tick marks even pace so you\nknow if you are burning too fast.',
        dark=True,
    )
    draw_callout(
        d, rx, pad_top + 690,
        pad_x + img.width - 135, pad_top + 730,
        '#e6e9ee', '#6e727a', 'Frosted hover card & free resets',
        'Plan, reset time, blurred email (click\nto reveal), plus 1-click free resets.',
        dark=True,
    )
    draw_callout(
        d, rx, pad_top + 1230,
        pad_x + img.width - 54, pad_top + 1298,
        '#8c7bd1', '#574c85', 'Antigravity (optional)',
        'Shows automatically from your PC or\nhub — completely hidden if unused.',
        dark=True,
    )
    return canvas


def showcase_card(img: Image.Image, title: str, subtitle: str, dark: bool = False) -> Image.Image:
    pad_x, pad_top, pad_bot = 44, 134, 44
    W, H_px = img.width + pad_x * 2, img.height + pad_top + pad_bot
    canvas = backdrop(W, H_px, dark=dark)
    paste_window(canvas, img, pad_x, pad_top, dark=dark)
    d = ImageDraw.Draw(canvas, 'RGBA')
    fg = '#f7f7f9' if dark else '#111116'
    muted = '#a1a1aa' if dark else '#52525b'
    d.text((pad_x, 34), title, font=font('seguisb.ttf', 34), fill=fg, anchor='la')
    d.text((pad_x, 80), subtitle, font=font('segoeui.ttf', 23), fill=muted, anchor='la')
    return canvas


def save(img: Image.Image, name: str):
    path = HERE / name
    img.save(path, optimize=True)
    print(f'{name}: {img.width}x{img.height}, {path.stat().st_size // 1024} KB')


def main():
    browser = find_browser()
    print(f'Using browser: {browser}')

    save(tray_banner(), 'tray.png')
    save(hero_dark(browser), 'dark.png')

    light_img = capture_ui(browser, make_payload(is_light=True, include_antigravity=True), 640, 830)
    save(showcase_card(light_img, 'Light mode & Match Windows',
                       'Follows Windows theme automatically, with full custom bar & tray colors.', dark=False),
         'light.png')

    hub_img = capture_ui(browser, make_payload(is_light=False, hub=True), 640, 560)
    save(showcase_card(hub_img, 'Multi-account CLIProxyAPI hub',
                       'Side-by-side bar per account with pooled average on the left.', dark=True),
         'hub.png')

    settings_extra = "document.querySelector('.color-trigger[data-prov=\"claude\"]')?.click();"
    settings_img = capture_ui(
        browser,
        make_payload(is_light=False, include_antigravity=True, custom_colors=True, open_settings=True),
        640, 790, settings_extra,
    )
    save(showcase_card(settings_img, 'Theme-matched HSV color picker',
                       'Pick any color to style both your taskbar numbers and GUI bars live.', dark=True),
         'settings.png')


if __name__ == '__main__':
    main()
