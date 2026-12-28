import ctypes as C, os, sys, threading, time, subprocess
from ctypes import wintypes as W
mode = sys.argv[1]
if mode == 'child':
    out = sys.argv[2]; q = {'bel': b'\x1b]7501;?\x07', 'st': b'\x1b]7501;?\x1b\\'}[sys.argv[3]]
    k = C.windll.kernel32; m = W.DWORD()
    k.GetStdHandle.restype = C.c_void_p
    for s, add, rem in [(-11, 4, 0), (-10, 0x200, 7)]:
        h = C.c_void_p(k.GetStdHandle(s)); k.GetConsoleMode(h, C.byref(m)); k.SetConsoleMode(h, (m.value | add) & ~rem)
    time.sleep(.5); got = bytearray(); t0 = time.time(); when = []
    def rd():
        while True:
            b = os.read(0, 1); got.extend(b); when.append(round(time.time() - t0, 3))
    threading.Thread(target=rd, daemon=True).start()
    os.write(1, q + b'\x1b[c'); time.sleep(2)
    open(out, 'w').write(repr(bytes(got)) + ' last@' + str(when[-1:])); os._exit(0)
k = C.WinDLL('kernel32', use_last_error=True)
class SIEX(C.Structure):
    _fields_ = [('cb', W.DWORD), ('r', W.LPWSTR), ('d', W.LPWSTR), ('t', W.LPWSTR)] + [(n, W.DWORD) for n in 'x y xs ys xc yc fa fl'.split()] + [('sw', W.WORD), ('cb2', W.WORD), ('r2', C.c_void_p), ('i', C.c_void_p), ('o', C.c_void_p), ('e', C.c_void_p), ('attr', C.c_void_p)]
class PI(C.Structure): _fields_ = [('p', C.c_void_p), ('t', C.c_void_p), ('pid', W.DWORD), ('tid', W.DWORD)]
class COORD(C.Structure): _fields_ = [('x', C.c_short), ('y', C.c_short)]
def run(host, term, q):
    if host == 'inbox': create, flags = k.CreatePseudoConsole, 1 | 2 | 4
    else: create, flags = C.WinDLL(r'C:\p\conpty.dll').CreatePseudoConsole, 1
    create.argtypes = [COORD, C.c_void_p, C.c_void_p, W.DWORD, C.POINTER(C.c_void_p)]; create.restype = C.c_long
    ir, iw, or_, ow = (C.c_void_p() for _ in range(4))
    k.CreatePipe(C.byref(ir), C.byref(iw), None, 0); k.CreatePipe(C.byref(or_), C.byref(ow), None, 0)
    con = C.c_void_p(); hr = create(COORD(80, 24), ir, ow, flags, C.byref(con))
    if hr: return 'create failed %x' % (hr & 0xffffffff)
    n = C.c_size_t(); k.InitializeProcThreadAttributeList(None, 1, 0, C.byref(n)); buf = C.create_string_buffer(n.value)
    k.InitializeProcThreadAttributeList(buf, 1, 0, C.byref(n))
    k.UpdateProcThreadAttribute.argtypes = [C.c_void_p, W.DWORD, C.c_size_t, C.c_void_p, C.c_size_t, C.c_void_p, C.c_void_p]
    k.UpdateProcThreadAttribute(buf, 0, 0x20016, con, 8, None, None)
    si = SIEX(); si.cb = C.sizeof(si); si.fl = 0x100; si.attr = C.cast(buf, C.c_void_p); pi = PI()
    out = r'C:\p\h-%s-%s-%s.txt' % (host, term, q)
    line = C.create_unicode_buffer(subprocess.list2cmdline([sys.executable, __file__, 'child', out, q]))
    if not k.CreateProcessW(None, line, None, None, False, 0x80000, None, None, C.byref(si), C.byref(pi)): return 'spawn %d' % C.get_last_error()
    seen = bytearray(); end = {'bel': b'\x07', 'st': b'\x1b\\'}.get(term)
    def w(b): k.WriteFile(iw, b, len(b), C.byref(W.DWORD()), None)
    def rd():
        b = C.create_string_buffer(4096); n = W.DWORD(); cpr = asked = False
        while k.ReadFile(or_, b, 4096, C.byref(n), None) and n.value:
            seen.extend(b.raw[:n.value])
            if not cpr and b'\x1b[6n' in seen: cpr = True; w(b'\x1b[1;1R')
            if not asked and b'7501;?' in seen:
                asked = True
                w(b'\x1b]7501;?:states=idle,blocked' + end)
                w(b'\x1b[?62;22;52c')
    threading.Thread(target=rd, daemon=True).start(); time.sleep(4.5)
    return 'program got ' + (open(out).read() if os.path.exists(out) else 'NOTHING WRITTEN') + '\n      terminal saw ' + repr(bytes(seen))[:400]
if mode == 'one': print(sys.argv[2:], run(*sys.argv[2:]), flush=True); os._exit(0)
for host in ('inbox', 'pinned'):
    for term in ('bel', 'st'):
        for q in ('bel', 'st'): subprocess.run([sys.executable, __file__, 'one', host, term, q], timeout=60)
