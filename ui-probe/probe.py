import sys, os; sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import lp; from lp import *
part = sys.argv[1]
class DM(C.Structure):
    _fields_ = [('name', W.WCHAR * 32), ('a', W.WORD), ('b', W.WORD), ('size', W.WORD), ('extra', W.WORD), ('fields', W.DWORD), ('u', C.c_byte * 16), ('c', C.c_short * 5), ('form', W.WCHAR * 32), ('log', W.WORD), ('bpp', W.DWORD), ('w', W.DWORD), ('h', W.DWORD), ('rest', W.DWORD * 10)]
dm = DM(); dm.size = C.sizeof(DM); dm.w, dm.h, dm.fields = 1920, 1080, 0x180000
u32.SystemParametersInfoW(0x9F, 0, None, 1); say('screen', u32.ChangeDisplaySettingsW(C.byref(dm), 0), u32.GetSystemMetrics(0), u32.GetSystemMetrics(1))
C.WinDLL('kernel32').SetConsoleCtrlHandler(None, False)
start_agent(); HOME = lp.HOME

def dpi(step):
    u32.SystemParametersInfoW(0x9F, step, None, 1); time.sleep(3); say('system dpi', u32.GetDpiForSystem())
D = r'C:\Projects\shop'
def project():
    os.makedirs(D + r'\src', exist_ok=True); os.makedirs(D + r'\tests', exist_ok=True); os.makedirs(D + r'\docs', exist_ok=True)
    w = lambda f, t, m='w': open(os.path.join(D, f), m, encoding='utf-8', newline='\n').write(t)
    subprocess.run(['icacls', r'C:\Projects', '/grant', 'Users:(OI)(CI)F'], capture_output=True)
    def g(*x):
        r = agent(op='run', argv=['git', '-C', D, '-c', 'user.name=Sam', '-c', 'user.email=sam@example.com', *x]); say('git', x[0], r['code'], r['err'][:150])
    agent(op='run', argv=['git', 'config', '--global', '--add', 'safe.directory', '*'])
    agent(op='run', argv=['git', 'config', '--global', 'core.pager', 'cat'])
    agent(op='run', argv=['git', 'config', '--global', 'core.autocrlf', 'false'])
    cart = 'pub struct Cart {\n    items: Vec<Item>,\n}\n\nimpl Cart {\n    pub fn total(&self) -> u32 {\n        self.items.iter().map(|i| i.price).sum()\n    }\n}\n'
    w('src\\cart.rs', cart); w('src\\main.rs', 'fn main() {}\n'); w('README.md', '# shop\n'); w('Cargo.toml', '[package]\nname = "shop"\n'); w('tests\\cart.rs', '// tests\n'); w('docs\\api.md', '# API\n')
    g('init', '-b', 'main'); g('add', '.'); g('commit', '-m', 'Start the shop')
    w('src\\main.rs', '// run\n', 'a'); g('commit', '-am', 'Show the total at checkout')
    g('checkout', '-b', 'search'); w('src\\search.rs', '// search\n'); g('add', '.'); g('commit', '-m', 'Search products by name')
    w('src\\search.rs', '// fuzzy\n', 'a'); g('commit', '-am', 'Forgive a typing mistake')
    g('checkout', 'main'); w('docs\\api.md', 'Orders\n', 'a'); g('commit', '-am', 'Describe the orders API')
    g('merge', '--no-ff', 'search', '-m', 'Merge search'); w('tests\\cart.rs', '// empty cart\n', 'a'); g('commit', '-am', 'Test an empty cart')
    w('src\\cart.rs', cart.replace('.map(|i| i.price)', '.map(|i| i.price * i.count)').replace('}\n}\n', '}\n\n    pub fn is_empty(&self) -> bool {\n        self.items.is_empty()\n    }\n}\n'))
    w('docs\\today.md', 'x\n')
    w('hello.txt', 'Hello, world\nBonjour le monde\nПривет, мир\n你好，世界\nこんにちは世界\n안녕하세요 세계\nनमस्ते दुनिया\nשלום עולם\nمرحبا بالعالم\n🚀 👩‍💻 🇯🇵 🇧🇷 ✅\n')
    w('.git\\info\\exclude', 'hello.txt\n', 'a')
CFG = {'language': 'en', 'theme': 'dark', 'side_panel': {'trusted': [D]}}
def size(a, w, h): u32.MoveWindow(a.h, 40, 20, w, h, True); time.sleep(1.2)
def raw(a, n):
    from PIL import ImageGrab
    time.sleep(.6); u32.SetCursorPos(1915, 1060); time.sleep(1)
    r = W.RECT(); u32.GetWindowRect(a.h, C.byref(r)); b = io.BytesIO()
    ImageGrab.grab().crop((max(r.left, 0), max(r.top, 0), r.right, r.bottom)).save(b, 'PNG', optimize=True)
    t = base64.b64encode(b.getvalue()).decode(); print(f'IMG {n} {r.right-r.left}x{r.bottom-r.top}')
    for i in range(0, len(t), 8000): print('B64', t[i:i+8000])
    print('END', n, flush=True)
def main_window(theme, w=1680, h=1000):
    a = App({**CFG, 'theme': theme}, argv=['-d', D], env={'BAYAN_SIDE': 'files'}); size(a, w, h)
    a.ctl(op='new_tab', cwd=D + r'\docs'); a.ctl(op='new_tab', cwd=D + r'\tests'); time.sleep(1); a.ctl(op='focus', tab=0, pane=0); time.sleep(.8)
    typ('chcp 65001>nul\ncls\ngit log --oneline --graph\n'); time.sleep(1)
    say(a.ctl(op='split', tab=0, pane=0, vertical=True)['out'][:200]); time.sleep(2)
    typ('chcp 65001>nul\ncls\ngit diff src/cart.rs\n'); time.sleep(1.5)
    say(a.ctl(op='split', tab=0, pane=1, vertical=False)['out'][:200]); time.sleep(2)
    typ('chcp 65001>nul\ncls\ntype hello.txt\n'); time.sleep(1.5)
    say(a.ctl(op='list')['out'][:900]); return a
def look():
    dpi(2); project()
    a = main_window('dark'); raw(a, 'window'); chord('ctrl+f8'); raw(a, 'window-plain'); chord('ctrl+f8')
    chord('ctrl+shift+p'); raw(a, 'palette'); chord('esc'); a.close()
    a = main_window('light'); raw(a, 'window-light'); a.close()
    a = App(CFG, argv=['-d', D], env={'BAYAN_SIDE': 'changes'}); size(a, 1300, 860); typ('git status -sb\ngit log --oneline --graph\n'); time.sleep(1.5); raw(a, 'changes'); a.close()
def cards():
    dpi(2); project()
    a = App(CFG, argv=['-d', D], env={'BAYAN_SETTINGS': '1'}); size(a, 1500, 960); raw(a, 'settings'); a.close()
    for t in ('Dracula', 'Nord'):
        a = App({**CFG, 'theme': t}, argv=['-d', D]); size(a, 1100, 700); typ('chcp 65001>nul\ncls\ngit log --oneline --graph\ngit diff\n'); time.sleep(1.5); raw(a, 'theme-' + t); a.close()
    a = App(CFG, argv=['-d', D], env={'BAYAN_MENU': 'themes'}); size(a, 1300, 860); raw(a, 'menu-themes'); a.close()
    a = App(CFG, argv=['-d', D]); size(a, 1100, 700); typ('cls\ngit log --oneline\ngit st'); time.sleep(1); chord('tab'); time.sleep(1.5); raw(a, 'tab-list'); chord('esc'); a.close()
    a = App(CFG, argv=['-d', D]); size(a, 1100, 700); typ('cls\nping -n 60 127.0.0.1\n'); time.sleep(3); chord('alt+f4'); time.sleep(1); raw(a, 'keep'); a.close()
    a = App(CFG, argv=['-d', D]); size(a, 1100, 700); typ('chcp 65001>nul\ncls\ntype hello.txt\n'); time.sleep(2); raw(a, 'languages'); a.close()
    for l in ('ar', 'ja', 'ru', 'de', 'zh-hans'):
        a = App({**CFG, 'language': l}, argv=['-d', D], env={'BAYAN_SETTINGS': '1'}); size(a, 1300, 860); raw(a, 'settings-' + l); a.close()
if part == 'look': case(look)
if part == 'cards': case(cards)
