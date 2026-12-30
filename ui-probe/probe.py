import sys, os; sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import lp; from lp import *
part = sys.argv[1]
class DM(C.Structure):
    _fields_ = [('name', W.WCHAR * 32), ('a', W.WORD), ('b', W.WORD), ('size', W.WORD), ('extra', W.WORD), ('fields', W.DWORD), ('u', C.c_byte * 16), ('c', C.c_short * 5), ('form', W.WCHAR * 32), ('log', W.WORD), ('bpp', W.DWORD), ('w', W.DWORD), ('h', W.DWORD), ('rest', W.DWORD * 10)]
dm = DM(); dm.size = C.sizeof(DM); dm.w, dm.h, dm.fields = 1920, 1080, 0x180000
say('screen', u32.ChangeDisplaySettingsW(C.byref(dm), 0), u32.GetSystemMetrics(0), u32.GetSystemMetrics(1))
C.WinDLL('kernel32').SetConsoleCtrlHandler(None, False)
start_agent(); HOME = lp.HOME
def wheel(n):
    i = IN(); i.type = 0; i.u.mi = MI(0, 0, (120 * n) & 0xffffffff, 0x800, 0, 0); u32.SendInput(1, C.byref(i), C.sizeof(IN)); time.sleep(.5)
def at(a, x, y):
    r = W.RECT(); u32.GetWindowRect(a.h, C.byref(r)); u32.SetCursorPos(r.left + x if x >= 0 else r.right + x, r.top + y); time.sleep(.3)
def click(right=False):
    for f in ((8, 16) if right else (2, 4)):
        i = IN(); i.type = 0; i.u.mi = MI(0, 0, 0, f, 0, 0); u32.SendInput(1, C.byref(i), C.sizeof(IN)); time.sleep(.05)
    time.sleep(.5)
def active(a): return [n for t, n, v in a.nodes() if t in ('TabItem', 'Document')][:14], a.ctl(op='list')['out'][:900]
def dialog(a):
    time.sleep(.35); return [(t, n, v[:80]) for t, n, v in a.nodes() if t not in ('TabItem', 'Document', 'TitleBar', 'Button', 'MenuBar', 'Tab')][:12]
def tabs(a, n):
    for _ in range(n): a.ctl(op='new_tab'); time.sleep(.25)
    time.sleep(1.5)
def wheel_tabs():
    a = App(); tabs(a, 3); say('4 tabs', active(a)); at(a, 500, 15)
    for n in (1, 1, -1, 5, -1, -9): wheel(n); say('wheel', n, active(a)[1])
    a.shot('wheel'); a.close()
def reader():
    a = App(env={'BAYAN_SETTINGS': '1'}); say('open', dialog(a))
    for k in ('down', 'down', 'right', 'down', 'down', 'right', 'tab', 'tab', 'down', 'enter', 'down'): chord(k); say(k, dialog(a))
    typ('blink'); say('typed blink', dialog(a)); chord('down'); say('down', dialog(a)); chord('enter'); say('enter', dialog(a)); chord('esc'); say('esc', dialog(a)); a.close()
    a = App(env={'BAYAN_SHORTCUTS': '1'}); say('shortcuts', dialog(a))
    for k in ('down', 'down', 'enter', 'esc'): chord(k); say(k, dialog(a))
    a.close()
    a = App(); tabs(a, 2); chord('ctrl+f7'); say('cockpit', dialog(a)); chord('down'); say('down', dialog(a)); a.close()
def scenes(tag):
    for lang in ('en', 'ar'):
        a = App({'language': lang}); tabs(a, 3); a.shot(f'{tag}-{lang}-4tabs')
        a.ctl(op='split', tab=3, pane=0); time.sleep(.6); a.ctl(op='split', tab=3, pane=0); time.sleep(1.5); a.shot(f'{tag}-{lang}-split')
        at(a, 420, 330); click(True); a.shot(f'{tag}-{lang}-menu'); chord('esc')
        chord('ctrl+f7'); a.shot(f'{tag}-{lang}-cockpit'); chord('esc')
        chord('ctrl+shift+p'); time.sleep(.5); a.shot(f'{tag}-{lang}-palette'); chord('esc')
        tabs(a, 8); a.shot(f'{tag}-{lang}-12tabs'); a.close()
        a = App({'language': lang}, env={'BAYAN_SETTINGS': '1'}); a.shot(f'{tag}-{lang}-settings'); a.close()
        a = App({'language': lang}, env={'BAYAN_GUARD': '1'}); a.shot(f'{tag}-{lang}-paste'); a.close()
        a = App({'language': lang}, env={'BAYAN_SHORTCUTS': '1'}); a.shot(f'{tag}-{lang}-shortcuts'); a.close()
def dpi(step):
    say('dpi', step, u32.SystemParametersInfoW(0x9F, step, None, 1)); time.sleep(3); say('system dpi', u32.GetDpiForSystem())
def contrast():
    class HC(C.Structure): _fields_ = [('cb', W.UINT), ('flags', W.DWORD), ('scheme', W.LPWSTR)]
    h = HC(); h.cb = C.sizeof(HC); h.flags = 1 | 2 | 4; h.scheme = 'High Contrast Black'
    say('hc', u32.SystemParametersInfoW(0x43, h.cb, C.byref(h), 3)); time.sleep(8)
    say('window colour', hex(u32.GetSysColor(5)), 'text', hex(u32.GetSysColor(8)))
    scenes('hc')
def narrator():
    import win32clipboard as cb
    def last():
        key(0x2d); key(0x11); key(0x58); key(0x58, True); key(0x11, True); key(0x2d, True); time.sleep(.6)
        try:
            cb.OpenClipboard(); t = cb.GetClipboardData(13) if cb.IsClipboardFormatAvailable(13) else None; cb.CloseClipboard(); return t
        except Exception as e: return repr(e)
    subprocess.Popen('start "" narrator.exe', shell=True); time.sleep(12)
    say(subprocess.run('tasklist /fi "imagename eq narrator.exe"', shell=True, capture_output=True, text=True).stdout)
    a = App(env={'BAYAN_SETTINGS': '1'}); a.shot('narrator'); time.sleep(3); say('open:', last())
    for k in ('down', 'down', 'right', 'down', 'down', 'enter'): chord(k); time.sleep(2); say(k, dialog(a)[:1], 'SPOKEN:', last())
    a.close()

def rect(a):
    r = W.RECT(); u32.GetWindowRect(a.h, C.byref(r)); w = W.RECT(); u32.SystemParametersInfoW(0x30, 0, C.byref(w), 0)
    return (r.left, r.top, r.right, r.bottom), 'work', (w.left, w.top, w.right, w.bottom)
def menus():
    a = App(); say('first window', rect(a)); tabs(a, 1)
    for x, y in ((420, 330), (420, 200), (300, 700), (900, 500)):
        at(a, x, y); p = W.POINT(); u32.GetCursorPos(C.byref(p)); click(True); say('right', x, y, 'cursor', (p.x, p.y), 'fg', u32.GetForegroundWindow() == a.h, [n for t, n, v in a.nodes() if t in ('MenuItem', 'Menu')][:3])
        if y in (330, 500): a.shot(f'menu-{x}-{y}')
        chord('esc'); time.sleep(.3)
    a.ctl(op='split', tab=1, pane=0); time.sleep(.6); a.ctl(op='split', tab=1, pane=0); time.sleep(1.5)
    at(a, 420, 330); click(True); say('split', [n for t, n, v in a.nodes() if t in ('MenuItem', 'Menu')][:3]); a.shot('menu-split')
    chord('esc'); a.close()
    a = App(env={'BAYAN_MENU': 'themes'}); time.sleep(1); a.shot('menu-hook'); a.close()
    a = App(env={'BAYAN_SETTINGS': '1'}); [chord('down') for _ in range(4)]; [chord('right') for _ in range(20)]; time.sleep(.5); say('theme', dialog(a)); a.shot('theme-20'); a.close()
def light():
    P = {'BAYAN_PROFILE': '1'}
    a = App({'theme': 'light', 'language': 'ar'}); tabs(a, 2); chord('ctrl+f7'); say('cockpit', dialog(a)); a.shot('light-cockpit'); chord('esc')
    chord('ctrl+f8'); time.sleep(1.5); a.shot('light-side'); chord('ctrl+f8')
    typ('echo https://example.com/docs/page\n'); time.sleep(1); chord('ctrl+shift+q'); time.sleep(.5); a.shot('light-hints'); chord('esc')
    chord('ctrl+shift+p'); a.shot('light-palette'); chord('esc'); a.close()
    a = App({'language': 'ar'}, env=P); tabs(a, 2); a.ctl(op='split', tab=2, pane=0); time.sleep(1); say('before', a.ctl(op='list')['out'][:900]); chord('ctrl+alt+left'); time.sleep(.5); say('after ctrl+alt+left', a.ctl(op='list')['out'][:900])
    chord('ctrl+f7'); say('cockpit after', dialog(a)); chord('esc'); a.close()
    log = os.path.join(HOME, r'AppData\Local\Temp\bayan_profile.log'); say(open(log, errors='replace').read()[-3000:] if os.path.exists(log) else 'no log')
def small():
    def size(a, w, h): u32.MoveWindow(a.h, 100, 100, w, h, True); time.sleep(1); say('size', rect(a)[0])
    for lang in ('ar', 'en'):
        a = App({'language': lang}, env={'BAYAN_SHORTCUTS': '1'}); size(a, 480, 360); [chord('down') for _ in range(9)]; a.shot(f'small-shortcuts-{lang}'); say(dialog(a)); chord('end'); a.shot(f'small-shortcuts-end-{lang}'); at(a, 200, 200); wheel(4); a.shot(f'small-shortcuts-wheel-{lang}'); a.close()
        a = App({'language': lang}, env={'BAYAN_SETTINGS': '1'}); size(a, 480, 360); a.shot(f'small-settings-{lang}')
        size(a, 1200, 760); [chord('down') for _ in range(4)]; say(dialog(a)); chord('down'); say('down', dialog(a)); chord('right'); say('right', dialog(a)); a.shot(f'tiles-{lang}'); chord('enter'); say('enter', dialog(a)); a.shot(f'tiles-picked-{lang}'); a.close()
        a = App({'language': lang}); size(a, 100, 100); size(a, 480, 360); a.shot(f'small-bar-{lang}'); size(a, 1400, 700); tabs(a, 11); a.shot(f'tabs12-{lang}'); size(a, 700, 420); chord('ctrl+f7'); a.shot(f'cockpit-short-{lang}'); [chord('up') for _ in range(11)]; a.shot(f'cockpit-short-top-{lang}'); at(a, 300, 250); wheel(-3); say(dialog(a)); a.shot(f'cockpit-short-wheel-{lang}'); a.close()
    a = App({'language': 'en'}, argv=['-d', r'C:\Windows'], env={'BAYAN_SIDE': 'changes'}); time.sleep(1.5); a.shot('side-note'); a.close()
    a = App({'language': 'en', 'theme': 'light'}); chord('ctrl+shift+p'); typ('theme'); chord('enter'); time.sleep(.5); a.shot('theme-menu'); a.close()
def readme():
    d = r'C:\Projects\shop'; os.makedirs(d + r'\src', exist_ok=True)
    for f, t in (('src\\cart.rs', 'pub fn total() {}\n'), ('src\\main.rs', 'fn main() {}\n'), ('README.md', '# shop\n')): open(os.path.join(d, f), 'w').write(t)
    subprocess.run(['icacls', r'C:\Projects', '/grant', 'Users:(OI)(CI)F'], capture_output=True)
    g = lambda *x: say(agent(op='run', argv=['git', '-C', d, '-c', 'user.name=Shop', '-c', 'user.email=shop@example.com', *x])['err'][:200])
    agent(op='run', argv=['git', 'config', '--global', '--add', 'safe.directory', '*'])
    g('init', '-b', 'main'); g('add', '.'); g('commit', '-m', 'Start the shop'); open(d + r'\src\cart.rs', 'a').write('pub fn add() {}\n'); g('commit', '-am', 'Add to the cart'); open(d + r'\src\cart.rs', 'a').write('// next\n'); open(d + r'\notes.md', 'w').write('x')
    def raw(a, n): time.sleep(.6); u32.SetCursorPos(1900, 1000); time.sleep(.6); a.shot(n, 0)
    for lang in ('ar', 'en'):
        a = App({'language': lang}, argv=['-d', d]); a.ctl(op='new_tab', cwd=d); a.ctl(op='new_tab', cwd=d); time.sleep(1.5)
        typ('cls\n'); typ('git log --oneline\n'); typ('git status -sb\n'); typ('echo مرحبا بك في بيان\n'); time.sleep(1.5); a.ctl(op='split', tab=2, pane=0); time.sleep(2)
        typ('cls\n'); typ('dir /b /s src\n'); time.sleep(1); raw(a, f'readme-window-{lang}'); chord('ctrl+f8'); time.sleep(1.5); raw(a, f'readme-side-{lang}'); chord('ctrl+f8')
        chord('ctrl+shift+p'); raw(a, f'readme-palette-{lang}'); a.close()
    for lang in ('ar', 'en', 'ru', 'ja'):
        a = App({'language': lang}, env={'BAYAN_SETTINGS': '1'}); raw(a, f'readme-settings-{lang}'); a.close()
def busy():
    log = os.path.join(HOME, r'AppData\Local\Temp\bayan_profile.log')
    a = App({'language': 'en'}, env={'BAYAN_PROFILE': '1'}); typ('ping -n 9 127.0.0.1'); chord('enter'); time.sleep(.5); a.ctl(op='new_tab'); time.sleep(4); a.shot('busy-on')
    time.sleep(11); a.shot('busy-off'); say('BUSY', [l.strip()[:60] for l in open(log, errors='replace') if 'ui redraws' in l]); a.close()
def second():
    log = os.path.join(HOME, r'AppData\Local\Temp\bayan_profile.log')
    for lang in ('ar', 'en'):
        a = App({'language': lang}); typ('cls\n'); typ('echo cart cart CART\necho shop cart\n'); time.sleep(1.5); chord('ctrl+f'); time.sleep(.4); typ('cart'); time.sleep(.6)
        say('find', dialog(a)); a.shot(f'find-{lang}')
        r = W.RECT(); u32.GetWindowRect(a.h, C.byref(r)); w = r.right - r.left
        for back in (150, 115, 85, 50): at(a, w - back, 75); a.shot(f'find-{lang}-hover-{back}', 0) if back == 115 else None; click(); say('click', back, dialog(a)); 
        a.shot(f'find-{lang}-clicked'); chord('esc')
        chord('ctrl+shift+p'); a.shot(f'parts-{lang}'); [chord('down') for _ in range(3)]; say('palette', dialog(a)); a.shot(f'parts-{lang}-down'); chord('esc')
        a.close()
        a = App({'language': lang}, env={'BAYAN_SETTINGS': '1'}); chord('ctrl+f') if False else None
        typ('contrast'); time.sleep(.5); a.shot(f'note-{lang}'); say('note', dialog(a)); chord('esc'); say('esc clears', dialog(a)); chord('esc'); a.close()
    a = App({'language': 'en'}, env={'BAYAN_PROFILE': '1'}); tabs(a, 2); at(a, 25, 20); time.sleep(6); a.shot('tip')
    say('TIP', [l.strip() for l in open(log, errors='replace') if 'ui redraws' in l][-8:] if os.path.exists(log) else 'no log'); a.close()
def layout():
    def size(h, w, t): u32.MoveWindow(h, 100, 100, w, t, True); time.sleep(1)
    for lang in ('ar', 'en', 'ja'):
        a = App({'language': lang}); size(a.h, 640, 460)
        for i, q in enumerate(('cargo run --release --features dev-hooks -- --cwd C:\\Projects\\shop END', 'بحث طويل جدا عن أمر في القائمة كلها حتى يفيض الحقل ثم يفيض أكثر آخر', 'tab')):
            chord('ctrl+shift+p'); time.sleep(.4); typ(q); time.sleep(.4); a.shot(f'l-query{i}-{lang}'); chord('esc'); chord('esc')
        chord('ctrl+f'); time.sleep(.4); typ(r'C:\Projects'); a.shot(f'l-find-{lang}'); chord('esc'); a.close()
        a = App({'language': lang}, env={'BAYAN_GUARD': '1'}); size(a.h, 640, 460); a.shot(f'l-paste-{lang}'); a.close()
        for tabs_n in ('1', '6'):
            p = subprocess.Popen([r'C:\bt\app\bayan.exe'], env={**os.environ, 'BAYAN_LANG': lang, 'BAYAN_TABS': tabs_n, 'BAYAN_SHOW_NOW': '1'}); b = App.__new__(App); b.pid = p.pid; b.h = 0
            for _ in range(40):
                b.h = b.find()
                if b.h: break
                time.sleep(.5)
            time.sleep(5); b.focus(); chord('esc'); size(b.h, 640, 460); b.shot(f'l-admin{tabs_n}-{lang}'); p.kill(); time.sleep(1)
def rows():
    for lang in ('en', 'ar', 'he'):
        a = App({'language': lang}); tabs(a, 2); u32.MoveWindow(a.h, 60, 60, 1100, 700, True); time.sleep(1)
        typ('title عملي\n'); typ('echo 50% مكتمل الآن\necho #2 عملي cmd.exe\n'); time.sleep(1.5)
        chord('ctrl+shift+i'); time.sleep(.6); a.shot(f'r-tabs-{lang}', 0); say('rows', dialog(a)); chord('esc')
        chord('ctrl+shift+m'); time.sleep(.5); typ('echo'); time.sleep(1); a.shot(f'r-hits-{lang}', 0); chord('esc'); chord('esc'); a.close()
if part == 'rows': case(rows)
if part == 'layout': case(layout)
if part == 'second': case(second)
if part == 'busy': case(busy)
if part == 'dpi150': dpi(2); case(menus)
if part == 'light': case(light)
if part == 'readme': case(readme)
if part == 'small': case(small)
