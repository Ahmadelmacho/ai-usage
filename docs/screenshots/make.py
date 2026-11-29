"""Draw the README pictures with the app's own drawing code, from made-up numbers, at 2x.

    python docs/screenshots/make.py

Fixed fake time, fake email (shown blurred, as the app does) and a fake PC name, so every run gives the same files
and no real account shows. Nothing here asks Claude, Codex, Antigravity or the internet.
"""
import math
import os
import sys
from datetime import datetime

from PIL import Image, ImageDraw, ImageFilter

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.dirname(os.path.dirname(HERE)))
from usage_tray import draw as D, limits as L  # noqa: E402

NOW = datetime(2026, 11, 16, 8, 20).timestamp()
H, DAY = 3600, 86400
SCALE, WIDTH = 2.0, 680
WHO = {
    'claude': {'email': 'you@example.com', 'plan': 'Claude Max Subscription'},
    'codex': {'email': 'you@example.com', 'plan': 'ChatGPT Plus Subscription'},
    'antigravity': {'email': 'you@example.com', 'plan': 'Google AI Ultra Lite'},
}


def states(codex_missing=False, include_antigravity=False):
    claude = L.ProviderState(
        [L.Row('five_hour', 'Session', 6, NOW + 4 * H + 49 * 60, 300),
         L.Row('seven_day', 'Weekly', 7, NOW + 4 * DAY + 13 * H + 40 * 60, 10080),
         L.Row('seven_day_fable', 'Weekly · Fable', 0, NOW + 4 * DAY + 13 * H + 40 * 60, 10080)], NOW,
        resets=[L.Reset('claude', 'fable', 'Fable reset', '', 1, NOW + 114 * DAY + 3 * H, 'g1'),
                L.Reset('claude', 'full', 'Full reset', '', 1, NOW + 25 * DAY + 17 * H, 'g2')],
        account=WHO['claude'])
    codex = L.ProviderState(missing=L.NOT_INSTALLED) if codex_missing else L.ProviderState(
        [L.Row('codex:primary', 'Session', 0, NOW + 4 * H + 59 * 60, 300),
         L.Row('codex:secondary', 'Weekly', 46, NOW + 18 * H + 3 * 60, 10080)], NOW,
        resets=[L.Reset('codex', 'codex', 'Codex reset', '', 1, NOW + 27 * DAY + 17 * H)], account=WHO['codex'])
    out = {'claude': claude, 'codex': codex}
    if include_antigravity:
        out['antigravity'] = L.ProviderState(
            [L.Row('gemini-5h', 'Session · Gemini', 4, NOW + 4 * H + 37 * 60, 300),
             L.Row('gemini-weekly', 'Weekly · Gemini', 2, NOW + 6 * DAY + 23 * H, 10080)], NOW,
            account=WHO['antigravity'])
    return out


def hub_states():
    a1 = L.Account(
        [L.Row('five_hour', 'Session', 8, NOW + 4 * H + 12 * 60, 300),
         L.Row('seven_day', 'Weekly', 64, NOW + 3 * DAY + 9 * H, 10080)],
        {'email': 'team-a@example.com', 'plan': 'Claude Max Subscription'},
    )
    a2 = L.Account(
        [L.Row('five_hour', 'Session', 22, NOW + 2 * H + 45 * 60, 300),
         L.Row('seven_day', 'Weekly', 18, NOW + 5 * DAY + 14 * H, 10080)],
        {'email': 'team-b@example.com', 'plan': 'Claude Max Subscription'},
    )
    a3 = L.Account(
        [L.Row('five_hour', 'Session', 0, NOW + 4 * H + 58 * 60, 300),
         L.Row('seven_day', 'Weekly', 35, NOW + 4 * DAY + 2 * H, 10080)],
        {'email': 'team-c@example.com', 'plan': 'Claude Max Subscription'},
    )
    c1 = L.Account(
        [L.Row('codex:300', 'Session', 5, NOW + 4 * H + 30 * 60, 300),
         L.Row('codex:10080', 'Weekly', 40, NOW + 2 * DAY + 8 * H, 10080)],
        {'email': 'codex-1@example.com', 'plan': 'ChatGPT Pro 200 Subscription'},
    )
    c2 = L.Account(
        [L.Row('codex:300', 'Session', 0, NOW + 4 * H + 55 * 60, 300),
         L.Row('codex:10080', 'Weekly', 14, NOW + 5 * DAY + 11 * H, 10080)],
        {'email': 'codex-2@example.com', 'plan': 'ChatGPT Pro 200 Subscription'},
    )
    return {
        'claude': L.ProviderState(L.pool([a1, a2, a3], NOW), NOW, accounts=[a1, a2, a3]),
        'codex': L.ProviderState(L.pool([c1, c2], NOW), NOW, accounts=[c1, c2]),
    }


def backdrop(w, h, dark=True):
    """Subtle studio canvas with a soft radial glow and rounded corners."""
    base = Image.new('RGB', (w, h), '#0a0a0f' if dark else '#eef0f4')
    glow = Image.new('RGBA', (w, h), (0, 0, 0, 0))
    g = ImageDraw.Draw(glow)
    if dark:
        g.ellipse([-w * 0.15, -h * 0.2, w * 0.55, h * 0.5], fill=(217, 119, 87, 34))
        g.ellipse([w * 0.45, h * 0.45, w * 1.15, h * 1.15], fill=(140, 123, 209, 36))
    else:
        g.ellipse([-w * 0.15, -h * 0.2, w * 0.55, h * 0.5], fill=(217, 119, 87, 22))
        g.ellipse([w * 0.45, h * 0.45, w * 1.15, h * 1.15], fill=(140, 123, 209, 24))
    glow = glow.filter(ImageFilter.GaussianBlur(max(w, h) * 0.11))
    canvas = Image.alpha_composite(base.convert('RGBA'), glow)
    # Rounded outer frame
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


def paste_window(canvas, img, x, y, dark=True):
    """Paste a rounded app window onto `canvas` with a soft drop shadow and crisp border."""
    w, h = img.size
    r = round(10 * SCALE)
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
    """Crisp right-side callout with a subtle leader line and dot pointing into the UI."""
    ft = D.font('seguisb.ttf', 28)
    fs = D.font('segoeui.ttf', 22)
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


def hero_dark():
    """Main README showcase: dark-mode window + hover card + crisp right-hand callouts."""
    D.use_palette(False)
    st = states(include_antigravity=True)
    st['claude'].rows = st['claude'].rows[:2]
    img, hits = D.render_window(st, NOW, WIDTH, SCALE)
    row = st['codex'].rows[1]
    patch, xy, ch = D.render_card(img, D.card_model('codex', st['codex'], row, NOW, 'MY-PC'),
                                  hits['bar:codex:codex:secondary'], SCALE)
    img.paste(patch, xy)

    pad_x, pad_top, pad_bot = 56, 124, 56
    rail_w = 500
    W = pad_x + img.width + 52 + rail_w + pad_x
    H_px = pad_top + img.height + pad_bot
    canvas = backdrop(W, H_px, dark=True)
    paste_window(canvas, img, pad_x, pad_top, dark=True)

    d = ImageDraw.Draw(canvas)
    d.text((pad_x, 42), 'Every AI plan limit, one glance away.', font=D.font('seguisb.ttf', 40),
           fill='#f7f7f9', anchor='la')
    pill_f = D.font('seguisb.ttf', 19)
    px = W - pad_x
    for label, fill, text_col, border in reversed([
        ('Zero tokens spent', '#211512', '#e89578', '#5c3428'),
        ('Updates every 5s', '#1a1728', '#b0a3eb', '#453b70'),
    ]):
        tw = round(d.textlength(label, font=pill_f) + 28)
        px -= tw
        draw_pill(d, px, 48, label, pill_f, fill, text_col, border=border)
        px -= 14

    rx = pad_x + img.width + 76
    # Callout 1: Claude Session bar (top, well clear of the hover card)
    b_claude = hits['bar:claude:five_hour']
    draw_callout(
        d, rx, pad_top + b_claude[1] - 18,
        pad_x + b_claude[2] - 16, pad_top + (b_claude[1] + b_claude[3]) // 2,
        '#d97757', '#7c4838', 'Live pace & reset countdown',
        'White tick marks even pace so you\nknow if you are burning too fast.',
        dark=True,
    )
    # Callout 2: Frosted hover card + free resets (centered neatly on the card)
    card = ch['card']
    card_mid = pad_top + (card[1] + card[3]) // 2
    draw_callout(
        d, rx, card_mid - 36,
        pad_x + card[2] - 4, card_mid,
        '#e6e9ee', '#6e727a', 'Hover card & free resets',
        'Plan, reset time, blurred email (click\nto reveal), plus 1-click free resets.',
        dark=True,
    )
    # Callout 3: Optional Antigravity
    b_agy = hits['bar:antigravity:gemini-5h']
    draw_callout(
        d, rx, pad_top + b_agy[1] - 12,
        pad_x + b_agy[2] - 16, pad_top + (b_agy[1] + b_agy[3]) // 2,
        '#8c7bd1', '#574c85', 'Antigravity (optional)',
        'Shows automatically from your PC or\nhub — completely hidden if unused.',
        dark=True,
    )
    return canvas


def showcase_card(img, title, subtitle, dark=False):
    """Compact captioned gallery card for the 2-column README showcase."""
    pad_x, pad_top, pad_bot = 44, 134, 44
    W, H_px = img.width + pad_x * 2, img.height + pad_top + pad_bot
    canvas = backdrop(W, H_px, dark=dark)
    paste_window(canvas, img, pad_x, pad_top, dark=dark)
    d = ImageDraw.Draw(canvas, 'RGBA')
    fg = '#f7f7f9' if dark else '#111116'
    muted = '#a1a1aa' if dark else '#52525b'
    d.text((pad_x, 34), title, font=D.font('seguisb.ttf', 34), fill=fg, anchor='la')
    d.text((pad_x, 80), subtitle, font=D.font('segoeui.ttf', 23), fill=muted, anchor='la')
    return canvas


def tray_banner():
    """Crisp 2x taskbar preview with all three numbers and clean color-coded labels underneath."""
    W, H_px = 960, 244
    canvas = backdrop(W, H_px, dark=True)
    d = ImageDraw.Draw(canvas)

    # Sleek Windows 11 taskbar strip centered in top half
    bar_w, bar_h = 650, 96
    bx, by = (W - bar_w) // 2, 28
    d.rounded_rectangle([bx, by, bx + bar_w, by + bar_h], radius=18, fill='#1b1b20',
                        outline='#30303a', width=2)

    n = 48
    items = [('94', 'claude', 'Claude', '#d97757', '#7c4838'),
             ('100', 'codex', 'Codex', '#e6e9ee', '#6e727a'),
             ('96', 'antigravity', 'Antigravity*', '#9d8ee0', '#574c85')]
    x = bx + 54
    centers = []
    for text, prov, label, col, tick in items:
        icon = D.render_tray(text, 'ok', prov, n)
        canvas.alpha_composite(icon, (x, by + (bar_h - n) // 2))
        centers.append((x + n // 2, label, col, tick))
        x += n + 74

    # Subtle divider + crisp 2x Windows clock
    dx = x - 20
    d.line([(dx, by + 22), (dx, by + bar_h - 22)], fill='#34343e', width=2)
    f_clk = D.font('segoeui.ttf', 23)
    d.text((dx + 28, by + 32), '8:20 AM', font=f_clk, fill='#ffffff', anchor='lm')
    d.text((dx + 28, by + 64), '11/16/2026', font=f_clk, fill='#c4c4cc', anchor='lm')

    # Clean labeled pointers underneath the taskbar strip
    f_lbl = D.font('seguisb.ttf', 21)
    for cx, label, col, tick in centers:
        d.line([(cx, by + bar_h + 6), (cx, by + bar_h + 24)], fill=tick, width=2)
        d.text((cx, by + bar_h + 32), label, font=f_lbl, fill=col, anchor='ma')

    # Subtle bottom caption
    d.text((W // 2, H_px - 22), '*Antigravity only shows if you have it  ·  Turns amber at 25%, red at 10%',
           font=D.font('segoeui.ttf', 18), fill='#9ca3af', anchor='mm')
    return canvas


def save(img, name):
    path = os.path.join(HERE, name)
    img.save(path, optimize=True)
    print(f'{name}: {img.width}x{img.height}, {os.path.getsize(path) // 1024} KB')


def main():
    try:
        save(tray_banner(), 'tray.png')
        save(hero_dark(), 'dark.png')

        D.use_palette(True)
        light_img, _ = D.render_window(states(), NOW, WIDTH, SCALE)
        save(showcase_card(light_img, 'Light mode & Match Windows',
                           'Follows your Windows theme automatically, or pick Dark / Light in Settings.', dark=False),
             'light.png')

        D.use_palette(False)
        hub_img, _ = D.render_window(hub_states(), NOW, WIDTH, SCALE)
        save(showcase_card(hub_img, 'Multi-account CLIProxyAPI hub',
                           'One bar per account side by side, with the pooled average on the left.', dark=True),
             'hub.png')

        D.use_palette(True)
        miss_img, _ = D.render_window(states(codex_missing=True), NOW, WIDTH, SCALE)
        save(showcase_card(miss_img, 'Clean when a CLI is missing',
                           'No empty tray number — just a quiet card until you sign in.', dark=False),
             'not-installed.png')
    finally:
        D.use_palette(False)


if __name__ == '__main__':
    main()
