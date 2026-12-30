import sys, os; sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import lp, glob, shutil; from lp import *
import win32api, win32con
dm = win32api.EnumDisplaySettings(None, win32con.ENUM_CURRENT_SETTINGS); dm.PelsWidth, dm.PelsHeight = 1920, 1080; dm.Fields = win32con.DM_PELSWIDTH | win32con.DM_PELSHEIGHT
say('screen', win32api.ChangeDisplaySettings(dm, 0))
shutil.copy(os.path.join(os.path.dirname(os.path.abspath(__file__)), 'agent.py'), r'C:\bt\agent.py')
as_user('bt', f'"{sys.executable}" -X utf8 C:\\bt\\agent.py')
for _ in range(60):
    try: lp.HOME = agent(op='home')['home']; break
    except OSError: time.sleep(.5)
def logs(): return sorted(glob.glob(lp.HOME + r'\.bayan\logs\*.txt'), key=os.path.getmtime)
def read(p): return open(p, encoding='utf-8').read()
def check(name, ok): say('OK  ' if ok else 'FAIL', name)

def chord_and_notice():
    a = App({'language': 'ar'})
    for n, L in enumerate(('en', 'ar')):
        layout(a, L); before = len(logs())
        phys('ctrl+shift+f6'); time.sleep(1.2); a.shot('start-' + L)
        check(f'{L}: the chord starts a log', len(logs()) == before + 1)
        layout(a, 'en'); typ(f'echo line-{L}\n'); time.sleep(1); layout(a, L)
        phys('ctrl+shift+f6'); time.sleep(1); a.shot('stop-' + L)
        t = read(logs()[-1]) if logs() else ''
        check(f'{L}: the log holds the line', f'line-{L}' in t); say(repr(t[-200:]))
        layout(a, 'en'); typ('echo after\n'); time.sleep(1)
        check(f'{L}: the second press stops it', logs() and read(logs()[-1]) == t)
    a.close()

def notice_goes_with_pane():
    a = App({'language': 'ar'}); layout(a, 'en')
    phys('ctrl+shift+e'); time.sleep(3); phys('ctrl+shift+f6'); time.sleep(1); a.shot('pane-logging')
    phys('ctrl+shift+w'); time.sleep(1.5); a.shot('pane-closed'); a.close()

def expiry():
    a = App({'language': 'ar'}); layout(a, 'en'); phys('ctrl+shift+f6'); time.sleep(10); a.shot('after-10s'); a.close()

def type_marks():
    f = r'C:\bt\ar.txt'
    want = [f'{i:02} مرحبا بالعالم، هذه طرفية جديدة بالعربية تكتب سطرًا بعد سطر' for i in range(300)]
    open(f, 'w', encoding='utf-8', newline='').write('\r\n'.join(want) + '\r\n')
    a = App({'language': 'ar'}); layout(a, 'en'); typ('chcp 65001\n'); time.sleep(1); typ('cls\n'); time.sleep(.5)
    phys('ctrl+shift+f6'); time.sleep(.8); typ(f'type {f}\n'); time.sleep(4)
    screen = a.snap(); a.shot('type'); phys('ctrl+shift+f6'); time.sleep(1)
    log = [l.rstrip() for l in read(logs()[-1]).splitlines()]
    bad = [l for l in log if '\ufffd' in l]
    on = [l.strip(' |') for l in screen.splitlines() if '\ufffd' in l]
    say('lines in the log', len(log), 'with marks', len(bad), 'on the screen with marks', len(on))
    say('log', bad[-3:]); say('screen', on[-3:])
    check('every marked screen line is marked the same in the log', all(l in bad for l in on))
    got = [l for l in log if re.match(r'\d+ ', l)]
    check('no line missing or doubled', [l.split()[0] for l in got] == [l.split()[0] for l in want]); a.close()

for f in (chord_and_notice, notice_goes_with_pane, expiry, type_marks): case(f)
