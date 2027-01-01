import ctypes as C, ctypes.wintypes as W, os, sys, time, threading
k = C.windll.kernel32; k.GetStdHandle.restype = C.c_void_p
i, o = C.c_void_p(k.GetStdHandle(-10)), C.c_void_p(k.GetStdHandle(-11))
k.SetConsoleMode(i, 0x200); m = W.DWORD(); k.GetConsoleMode(o, C.byref(m)); k.SetConsoleMode(o, m.value | 4 | 1)
def put(s): sys.stdout.write(s); sys.stdout.flush()
def reader():
    while True:
        b = os.read(0, 64)
        if not b: return
        put('GOT ' + b.decode('latin1').replace('\x1b', 'ESC') + '\r\n')
threading.Thread(target=reader, daemon=True).start()
put('asked 996\r\n\x1b[?996n'); time.sleep(2)
put('asked DA1\r\n\x1b[c'); time.sleep(1)
put('watching\r\n\x1b[?2031h'); time.sleep(25)
put('\x1b[?2031l done\r\n')
