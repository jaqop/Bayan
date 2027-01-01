import sys, os; sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import lp, shutil; from lp import *
lang = sys.argv[1]
start_agent(); HOME = lp.HOME
for f in ('show.py', 'ask.py'): shutil.copy(os.path.join(os.path.dirname(os.path.abspath(__file__)), f), 'C:\\bt\\' + f)
PY = f'"{sys.executable}" -X utf8 C:\\bt\\'
CFG = os.path.join(HOME, '.bayan', 'config.json')
def rows():
    a = App({'language': lang, 'theme': 'dark'}); typ('cls\n' + PY + 'show.py\n'); time.sleep(3)
    a.show('rows'); a.shot('rows')
    typ('echo error: فشل الاتصال بالخادم main'); time.sleep(.6); a.shot('caret-end'); a.show('caret line')
    for _ in range(8): chord('left')
    time.sleep(.3); a.shot('caret-in-arabic'); chord('esc')
    chord('ctrl+f'); typ('اخطاء'); chord('enter'); time.sleep(.6); a.show('search'); a.shot('search'); chord('esc')
    chord('ctrl+f'); typ('مرحبا'); chord('enter'); time.sleep(.6); a.shot('search-shapes'); chord('esc'); a.close()
def colors():
    for shell in ('cmd.exe', 'powershell.exe'):
        a = App({'language': lang, 'theme': 'dark', 'shell': shell}); time.sleep(3)
        typ('cls\n' + ('& ' if shell[0] == 'p' else '') + PY + 'ask.py\n'); a.wait('watching', 15)
        for theme in ('light', 'dark'):
            c = json.load(open(CFG, encoding='utf-8')); c['theme'] = theme
            json.dump(c, open(CFG, 'w', encoding='utf-8')); time.sleep(4); a.show('theme ' + theme)
        a.shot('colors-' + shell[:3]); a.close()
def flood():
    a = App({'language': lang, 'theme': 'dark'})
    typ('cls\n' + PY.replace('C:\\bt\\', '') + '-c "[print(i, \'سطر عربي طويل فيه README و\', i*7, \'كلمات كثيرة\') for i in range(60000)]"\n')
    time.sleep(1); t = time.time(); a.wait(r'59999 ', 60); say(f'flood seen after {time.time() - t:.1f}s'); typ('echo STILL-ALIVE\n'); a.wait('STILL-ALIVE'); a.shot('after-flood'); a.close()
def caret():
    a = App({'language': lang, 'theme': 'dark', 'cursor_blink': False}); typ('echo error: فشل الاتصال'); time.sleep(.6)
    for i in range(4): a.shot(f'caret{i}'); time.sleep(.3)
    a.close()
for f in (colors, caret): case(f)
