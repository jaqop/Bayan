# Time from start to the first letter in the terminal, two builds in turn.
import ctypes as C, ctypes.wintypes as W, subprocess, time, sys, os, statistics
u, g = C.windll.user32, C.windll.gdi32
u.SetProcessDpiAwarenessContext(C.c_void_p(-4))
u.GetDC.restype = g.CreateCompatibleDC.restype = g.CreateCompatibleBitmap.restype = g.SelectObject.restype = C.c_void_p
u.GetDC.argtypes = [C.c_void_p]; g.CreateCompatibleDC.argtypes = [C.c_void_p]; g.CreateCompatibleBitmap.argtypes = [C.c_void_p, C.c_int, C.c_int]
g.SelectObject.argtypes = [C.c_void_p, C.c_void_p]; g.BitBlt.argtypes = [C.c_void_p] + [C.c_int] * 4 + [C.c_void_p, C.c_int, C.c_int, W.DWORD]
g.GetDIBits.argtypes = [C.c_void_p, C.c_void_p, W.UINT, W.UINT, C.c_void_p, C.c_void_p, W.UINT]
CW, CH = 500, 90
sdc = u.GetDC(None); mdc = g.CreateCompatibleDC(sdc); bmp = g.CreateCompatibleBitmap(sdc, CW, CH); g.SelectObject(mdc, bmp)
hdr = (C.c_uint32 * 10)(40, CW, (-CH) & 0xffffffff, 1 | (32 << 16), 0, 0, 0, 0, 0, 0); buf = (C.c_uint32 * (CW * CH))()
P = C.WINFUNCTYPE(W.BOOL, W.HWND, W.LPARAM)
def window(pid):
    out = []
    def f(h, _):
        p = W.DWORD(); u.GetWindowThreadProcessId(h, C.byref(p))
        if p.value == pid and u.IsWindowVisible(h): out.append(h)
        return True
    u.EnumWindows(P(f), 0); return out[0] if out else 0
def once(exe):
    env = dict(os.environ); exe, cold = exe.replace('#cold', ''), exe.endswith('#cold')
    if cold: env['BT_COLD'] = '1'
    t = time.perf_counter(); p = subprocess.Popen([exe, '--', 'cmd.exe', '/k', 'echo READYREADY'], env=env)
    h = shown = text = 0; end = t + 15
    while time.perf_counter() < end and not text:
        if not h:
            h = window(p.pid)
            if h: shown = time.perf_counter() - t
            else: time.sleep(.001); continue
        r = W.RECT(); u.GetWindowRect(h, C.byref(r))
        g.BitBlt(mdc, 0, 0, CW, CH, sdc, r.left + 20, r.top + 55, 0x00CC0020)
        g.GetDIBits(mdc, bmp, 0, CH, buf, C.byref(hdr), 0)
        row = bytes(buf); lum = [row[i] + row[i + 1] + row[i + 2] for i in range(0, len(row), 4 * 7)]
        bg = max(set(lum), key=lum.count)
        if bg < 300 and sum(1 for v in lum if v > 420) > 25: text = time.perf_counter() - t
    p.kill(); p.wait(); time.sleep(.4)
    return shown * 1000, text * 1000
exes = dict(a.split('=') for a in sys.argv[1:]); res = {k: [] for k in exes}
for i in range(26):
    for k, e in (list(exes.items()) if i % 2 else list(exes.items())[::-1]):
        v = once(e)
        if i > 1: res[k].append(v)
for k, v in res.items():
    for j, n in enumerate(('window', 'text')):
        x = sorted(a[j] for a in v); print('FIRST', k, n, 'median %.0f  p25 %.0f  p75 %.0f  min %.0f  n %d zero %d' % (statistics.median(x), x[len(x)//4], x[3*len(x)//4], x[0], len(x), x.count(0)))
