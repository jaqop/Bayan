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
if part == 'read': case(wheel_tabs); case(reader)
if part == 'contrast': case(contrast)
if part == 'dpi125': dpi(1); case(lambda: scenes('125'))
if part == 'dpi150': dpi(2); case(lambda: scenes('150'))
if part == 'narrator': case(narrator)
