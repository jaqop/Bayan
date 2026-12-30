import ctypes as C, ctypes.wintypes as W, json, os, re, socket, subprocess, sys, time, traceback, base64, io
import uiautomation as U
U.SetGlobalSearchTimeout(2)
u32 = C.WinDLL('user32', use_last_error=True)
REPORT = r'C:\bt\report.txt'
def say(*a):
    t = ' '.join(str(x) for x in a)
    print(t, flush=True)
    with open(REPORT, 'a', encoding='utf-8') as f: f.write(t + '\n')
USERS = json.load(open(r'C:\bt\users.json', encoding='utf-8-sig'))
LINPASS = open(r'C:\bt\linpass.txt').read().strip() if os.path.exists(r'C:\bt\linpass.txt') else ''

class SI(C.Structure):
    _fields_ = [('cb', W.DWORD), ('r', W.LPWSTR), ('desk', W.LPWSTR), ('title', W.LPWSTR)] + [(f'd{i}', W.DWORD) for i in range(8)] + [('show', W.WORD), ('cbr', W.WORD), ('r2', C.c_void_p), ('i', W.HANDLE), ('o', W.HANDLE), ('e', W.HANDLE)]
class PI(C.Structure):
    _fields_ = [('p', W.HANDLE), ('t', W.HANDLE), ('pid', W.DWORD), ('tid', W.DWORD)]
def as_user(user, cmd, cwd='C:\\bt'):
    adv = C.WinDLL('advapi32', use_last_error=True)
    si = SI(); si.cb = C.sizeof(SI); pi = PI()
    ok = adv.CreateProcessWithLogonW(user, '.', USERS[user], 1, None, C.create_unicode_buffer(cmd), 0x400 | 0x08000000, None, cwd, C.byref(si), C.byref(pi))
    if not ok: raise OSError(f'logon as {user}: {C.get_last_error()}')
    return pi.pid
def agent(**q):
    s = socket.create_connection(('127.0.0.1', 47811), 5); s.settimeout(q.get('t', 60) + 10)
    s.sendall((json.dumps(q) + '\n').encode())
    r = json.loads(s.makefile('r', encoding='utf-8').readline()); s.close()
    if 'error' in r: say('AGENT ERROR', r['error'])
    return r
HOME = None
def start_agent():
    global HOME
    import shutil
    shutil.copy(os.path.join(os.path.dirname(__file__), 'agent.py'), r'C:\bt\agent.py')
    as_user('srv', 'cmd /c exit')
    for _ in range(40):
        if os.path.exists(r'C:\Users\srv\NTUSER.DAT') and os.path.exists(r'C:\Users\srv\Desktop'): break
        time.sleep(.5)
    as_user('bt', f'"{sys.executable}" -X utf8 C:\\bt\\agent.py')
    for _ in range(40):
        try: HOME = agent(op='home')['home']; break
        except OSError: time.sleep(.5)
    say('home', HOME)
def keypair():
    d = os.path.join(HOME, '.ssh'); os.makedirs(d, exist_ok=True)
    k = os.path.join(d, 'id_test')
    r = agent(op='run', argv=[r'C:\Windows\System32\OpenSSH\ssh-keygen.exe', '-q', '-t', 'ed25519', '-N', '', '-f', k])
    pub = open(k + '.pub').read()
    subprocess.run(['wsl', '-d', 'lin', '-u', 'root', '--', 'bash', '-c', f"echo '{pub.strip()}' > /home/lin/.ssh/authorized_keys; chown -R lin:lin /home/lin/.ssh; chmod 700 /home/lin/.ssh; chmod 600 /home/lin/.ssh/authorized_keys"])
    sh = r'C:\Users\srv\.ssh'; os.makedirs(sh, exist_ok=True)
    open(sh + r'\authorized_keys', 'w').write(pub)
    subprocess.run(['icacls', sh, '/reset', '/t'], capture_output=True)
    f = sh + r'\authorized_keys'
    subprocess.run(['icacls', f, '/inheritance:r', '/grant', 'srv:F', 'SYSTEM:F', 'Administrators:F'], capture_output=True)
    subprocess.run(['icacls', f, '/setowner', 'srv'], capture_output=True)
    say(subprocess.run(['icacls', r'C:\Users\srv', sh, f], capture_output=True, text=True).stdout[:300], subprocess.run(['icacls', f], capture_output=True, text=True).stdout)
    return k
def ssh_config(key=True, extra=''):
    k = os.path.join(HOME, '.ssh', 'id_test').replace('\\', '/')
    ident = f'    IdentityFile "{k}"\n' if key else ''
    t = f'''Host lin
    HostName 127.0.0.1
    Port 2200
    User lin
{ident}Host win
    HostName 127.0.0.1
    User srv
{ident}Host dead
    HostName 127.0.0.1
    Port 2999
{extra}'''
    open(os.path.join(HOME, '.ssh', 'config'), 'w', encoding='utf-8').write(t)

class KI(C.Structure): _fields_ = [('vk', W.WORD), ('scan', W.WORD), ('flags', W.DWORD), ('time', W.DWORD), ('x', C.c_size_t)]
class MI(C.Structure): _fields_ = [('a', W.LONG), ('b', W.LONG), ('c', W.DWORD), ('d', W.DWORD), ('e', W.DWORD), ('x', C.c_size_t)]
class IU(C.Union): _fields_ = [('ki', KI), ('mi', MI)]
class IN(C.Structure): _fields_ = [('type', W.DWORD), ('u', IU)]
EXT = {0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x2d, 0x2e}
def key(vk, up=False):
    i = IN(); i.type = 1
    i.u.ki = KI(vk, u32.MapVirtualKeyW(vk, 0), (2 if up else 0) | (1 if vk in EXT else 0), 0, 0)
    u32.SendInput(1, C.byref(i), C.sizeof(IN)); time.sleep(.012)
MOD = {'ctrl': 0x11, 'shift': 0x10, 'alt': 0x12}
NAMED = {'enter': 0x0d, 'esc': 0x1b, 'tab': 9, 'up': 0x26, 'down': 0x28, 'left': 0x25, 'right': 0x27, 'back': 8, **{f'f{n}': 0x6f + n for n in range(1, 13)}}
def chord(s):
    *m, k = s.split('+'); vk = NAMED.get(k) or ord(k.upper())
    for x in m: key(MOD[x])
    key(vk); key(vk, True)
    for x in reversed(m): key(MOD[x], True)
    time.sleep(.15)
def typ(s):
    for ch in s:
        if ch == '\n': chord('enter'); continue
        v = u32.VkKeyScanW(ord(ch))
        if v == -1:
            for up in (0, 2):
                i = IN(); i.type = 1; i.u.ki = KI(0, ord(ch), 4 | up, 0, 0)
                u32.SendInput(1, C.byref(i), C.sizeof(IN))
            time.sleep(.02); continue
        if v & 0x100: key(0x10)
        key(v & 0xff); key(v & 0xff, True)
        if v & 0x100: key(0x10, True)
    time.sleep(.2)

class App:
    def __init__(s, cfg=None, argv=(), env=None):
        c = {'language': 'en', 'shell': 'cmd.exe', 'restore_tabs': False, 'control_api': True, **(cfg or {})}
        d = os.path.join(HOME, '.bayan'); os.makedirs(d, exist_ok=True)
        json.dump(c, open(os.path.join(d, 'config.json'), 'w', encoding='utf-8'))
        s.pid = agent(op='spawn', argv=[r'C:\bt\app\bayan.exe', *argv], env=env or {})['pid']
        s.h = 0
        for _ in range(60):
            s.h = s.find()
            if s.h: break
            time.sleep(.5)
        time.sleep(3); s.focus()
        s.w = U.ControlFromHandle(s.h) if s.h else None
        if not s.h: say('NO WINDOW, exit', agent(op='poll', pid=s.pid))
        s.snap()
    def find(s):
        out = []
        @C.WINFUNCTYPE(W.BOOL, W.HWND, W.LPARAM)
        def cb(h, _):
            p = W.DWORD(); u32.GetWindowThreadProcessId(h, C.byref(p))
            if p.value == s.pid and u32.IsWindowVisible(h): out.append(h)
            return True
        u32.EnumWindows(cb, 0)
        return out[0] if out else 0
    def focus(s):
        if not s.h: return
        for _ in range(5):
            key(0x12); u32.SetForegroundWindow(s.h); key(0x12, True); time.sleep(.3)
            if u32.GetForegroundWindow() == s.h: return
        say('! not foreground')
    def nodes(s):
        out = []
        def walk(c, d):
            try:
                t = c.ControlTypeName.replace('Control', ''); n = c.Name; v = ''
                if t in ('Document', 'Edit'):
                    try: v = c.GetPattern(U.PatternId.TextPattern).DocumentRange.GetText(-1)
                    except Exception:
                        try: v = c.GetPattern(U.PatternId.ValuePattern).Value
                        except Exception: v = '?'
                    out.append((t, n, v)); 
                    if t == 'Document': return
                elif t != 'Text' or n.strip(): out.append((t, n, ''))
                if d < 6:
                    for k in c.GetChildren(): walk(k, d + 1)
            except Exception as e: out.append(('err', repr(e), ''))
        if s.w: walk(s.w, 0)
        return out
    def snap(s):
        time.sleep(.25)
        r = []
        for t, n, v in s.nodes():
            if t in ('TitleBar', 'Button', 'MenuBar'): continue
            v = '\n'.join('    |' + l.rstrip() for l in v.splitlines() if l.strip())
            r.append(f'  [{t}] {n}' + ('\n' + v if v else ''))
        return '\n'.join(r)
    def show(s, title): say(f'-- {title}\n{s.snap()}')
    def wait(s, rx, t=20):
        end = time.time() + t
        while time.time() < end:
            x = s.snap()
            if re.search(rx, x): return True
            time.sleep(.3)
        say(f'!! never saw /{rx}/ in {t}s\n{s.snap()}'); return False
    def alive(s): return agent(op='poll', pid=s.pid).get('code') is None
    def run(s, q):
        chord('ctrl+shift+p'); time.sleep(.4); typ(q); time.sleep(.3)
    def menu(s, sub=None):
        s.run('open ssh'); chord('enter'); time.sleep(.6)
        if sub: typ(sub); chord('enter'); time.sleep(.6)
    def ctl(s, **q):
        r = agent(op='run', argv=[r'C:\bt\app\bayan.exe', '--ctl', json.dumps(q, ensure_ascii=False)], t=15)
        return r
    def grab(s):
        from PIL import ImageGrab
        r = W.RECT(); u32.GetWindowRect(s.h, C.byref(r)); s.org = (max(r.left, 0), max(r.top, 0))
        return ImageGrab.grab().crop((s.org[0], s.org[1], r.right, r.bottom)).convert('RGB')
    def shot(s, name, box=None):
        from PIL import Image
        im = s.grab()
        if box: im = im.crop(box)
        b = io.BytesIO(); im.quantize(64, dither=Image.Dither.NONE).save(b, 'PNG', optimize=True)
        d = base64.b64encode(b.getvalue()).decode()
        for i in range(0, len(d), 8000): print(f'IMG {name} {i // 8000} {d[i:i+8000]}', flush=True)
        say('picture', name)
    def close(s):
        agent(op='kill', pid=s.pid); time.sleep(1)
def case(f):
    say(f'\n######## {f.__name__}'); t = time.time()
    try: f()
    except Exception: say('CRASH', traceback.format_exc())
    say(f'({time.time() - t:.0f}s)')

# ---- keyboard layouts, by scan code as a real keyboard sends them
u32.LoadKeyboardLayoutW.restype = C.c_void_p; u32.VkKeyScanExW.argtypes = [W.WCHAR, C.c_void_p]; u32.VkKeyScanExW.restype = C.c_short
u32.MapVirtualKeyExW.argtypes = [W.UINT, W.UINT, C.c_void_p]
u32.PostMessageW.argtypes = [W.HWND, W.UINT, C.c_void_p, C.c_void_p]
u32.GetKeyboardLayout.restype = C.c_void_p
KLID = {'en': '00000409', 'ru': '00000419', 'he': '0002040d', 'ar': '00000401', 'zh': '00000804', 'el': '00000408'}
def scan(sc, up=False, ext=False):
    i = IN(); i.type = 1; i.u.ki = KI(0, sc, 8 | (2 if up else 0) | (1 if ext else 0), 0, 0)
    u32.SendInput(1, C.byref(i), C.sizeof(IN)); time.sleep(.012)
def layout(app, name):
    hkl = u32.LoadKeyboardLayoutW(KLID[name], 0x80)
    u32.PostMessageW(app.h, 0x50, 0, hkl); time.sleep(.6)
    now = u32.GetKeyboardLayout(u32.GetWindowThreadProcessId(app.h, None))
    say('layout', name, 'asked', hex(hkl or 0), 'window has', hex(now or 0)); return hkl
def phys(s):
    """A chord by the US position of its letter, as fingers press it."""
    *m, k = s.split('+'); vk = NAMED.get(k) or ord(k.upper()); ext = vk in EXT
    en = u32.LoadKeyboardLayoutW('00000409', 0x80)
    for x in m: scan({'ctrl': 0x1d, 'shift': 0x2a, 'alt': 0x38}[x])
    sc = u32.MapVirtualKeyExW(vk, 0, en); scan(sc, False, ext); scan(sc, True, ext)
    for x in reversed(m): scan({'ctrl': 0x1d, 'shift': 0x2a, 'alt': 0x38}[x], True)
    time.sleep(.15)
def ltyp(s, hkl):
    for ch in s:
        v = u32.VkKeyScanExW(ch, hkl)
        if v == -1:
            for up in (0, 2):
                i = IN(); i.type = 1; i.u.ki = KI(0, ord(ch), 4 | up, 0, 0); u32.SendInput(1, C.byref(i), C.sizeof(IN))
            time.sleep(.02); continue
        mods = [x for bit, x in ((0x100, 0x2a), (0x200, 0x1d), (0x400, 0x38)) if v & bit]
        for x in mods: scan(x)
        sc = u32.MapVirtualKeyExW(v & 0xff, 0, hkl); scan(sc); scan(sc, True)
        for x in reversed(mods): scan(x, True)
    time.sleep(.25)
def mouse(x, y, *acts):
    u32.SetCursorPos(int(x), int(y)); time.sleep(.03)
    for a in acts: u32.mouse_event({'d': 2, 'u': 4, 'rd': 8, 'ru': 16}[a], 0, 0, 0, 0); time.sleep(.03)
def clip(set=None):
    import win32clipboard as wc
    for _ in range(20):
        try: wc.OpenClipboard(); break
        except Exception: time.sleep(.05)
    try:
        if set is not None: wc.EmptyClipboard(); wc.SetClipboardText(set, 13); return
        return wc.GetClipboardData(13) if wc.IsClipboardFormatAvailable(13) else None
    finally: wc.CloseClipboard()
def drag(x0, y0, x1, y1):
    mouse(x0, y0, 'd'); n = 6
    for i in range(1, n + 1): u32.SetCursorPos(int(x0 + (x1 - x0) * i / n), int(y1)); time.sleep(.03)
    mouse(x1, y1, 'u'); time.sleep(.1)
def copied():
    clip('NOTHING'); phys('ctrl+shift+c'); time.sleep(.15); return clip()
def cells(im):
    """Two magenta cells, at row 0 column 0 and row 10 column 40."""
    p = im.load(); hit = [(x, y) for y in range(im.height) for x in range(im.width) if p[x, y][0] > 230 and p[x, y][1] < 25 and p[x, y][2] > 230]
    x0 = min(x for x, y in hit); y0 = min(y for x, y in hit); x1 = max(x for x, y in hit); y1 = max(y for x, y in hit)
    return x0, y0, (x1 + 1 - x0) / 41, (y1 + 1 - y0) / 11
