import sys, os; D = os.path.dirname(os.path.abspath(__file__)); sys.path.insert(0, D)
import lp; from lp import *
of = sys.argv[1]; start_agent(); HOME = lp.HOME
P = os.path.join(HOME, 'مشاريع'); os.makedirs(P, exist_ok=True)
t = open(os.path.join(D, 'demo.txt'), encoding='utf-8').read()
open(os.path.join(P, 'demo.txt'), 'w', encoding='utf-8', newline='\r\n').write(t)
subprocess.run(['icacls', P, '/grant', 'bt:(OI)(CI)F', '/t'], capture_output=True)
def views():
    a = App({'language': 'ar', 'theme': 'dark', 'cursor_blink': False, 'font_size': 18}, argv=['-d', P])
    typ('chcp 65001\n'); time.sleep(.5); typ('cls & type demo.txt\n'); time.sleep(1)
    typ('echo فشل الاتصال'); time.sleep(.8); a.show('text'); a.shot(of + '-text')
    chord('ctrl+f'); typ('اخطاء'); chord('enter'); time.sleep(.8); a.shot(of + '-search'); a.close()
case(views)
