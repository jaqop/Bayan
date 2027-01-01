import sys; sys.path.insert(0, __file__.rsplit('probe.py')[0] or '.')
import lp, shutil; from lp import *
part = sys.argv[1]; here = os.path.dirname(os.path.abspath(__file__)); py = sys.executable
class DM(C.Structure):
    _fields_ = [('name', W.WCHAR * 32), ('a', W.WORD), ('b', W.WORD), ('size', W.WORD), ('extra', W.WORD), ('fields', W.DWORD), ('u', C.c_byte * 16), ('c', C.c_short * 5), ('form', W.WCHAR * 32), ('log', W.WORD), ('bpp', W.DWORD), ('w', W.DWORD), ('h', W.DWORD), ('rest', W.DWORD * 10)]
dm = DM(); dm.size = C.sizeof(DM); dm.w, dm.h, dm.fields = 1920, 1080, 0x180000
say('screen', u32.ChangeDisplaySettingsW(C.byref(dm), 0), u32.GetSystemMetrics(0), u32.GetSystemMetrics(1))
shutil.copy(os.path.join(here, 'mock.py'), r'C:\bt\mock.py')
subprocess.run(['icacls', r'C:\bt', '/grant', 'bt:(OI)(CI)M'], capture_output=True)
subprocess.run(['icacls', r'C:\bt\users.json', '/inheritance:r'], capture_output=True)
start_agent(); HOME = lp.HOME; SHOP = r'C:\Projects\shop'
os.makedirs(SHOP + r'\src', exist_ok=True); os.makedirs(SHOP + r'\docs', exist_ok=True)
subprocess.run(['icacls', r'C:\Projects', '/grant', 'bt:(OI)(CI)F', '/t'], capture_output=True); subprocess.run(['icacls', SHOP, '/setowner', 'bt', '/t'], capture_output=True)
def put(f, t): open(os.path.join(SHOP, f), 'w', encoding='utf-8', newline='\n').write(t)
def git(*a): r = agent(op='run', argv=[r'C:\Program Files\Git\cmd\git.exe', '-c', 'safe.directory=*', '-C', SHOP, '-c', 'user.name=me', '-c', 'user.email=me@example.com', *a]); say('git', a[0], r.get('code'), r.get('err', '')[:200]); return r.get('out')
CART = '''use crate::money::Money;

/// One line of the cart.
pub struct Item {
    pub name: String,
    pub price: Money,
    pub count: u32,
}

#[derive(Default)]
pub struct Cart {
    items: Vec<Item>,
    coupon: Option<Coupon>,
}

impl Cart {
    pub fn add(&mut self, item: Item) {
        self.items.push(item);
    }

    /// What the customer pays.
    pub fn total(&self) -> Money {
        let sum = self.items.iter().map(|i| i.price).sum();
        sum
    }

    pub fn is_empty(&self) -> bool {
        self.items.len() == 0
    }
}
'''
PLAN = '# المتجر\n\n- عرض السلة\n- حساب المجموع\n- صفحة الدفع\n'
def shop():
    put('src/cart.rs', CART); put('src/old_price.rs', 'pub fn old(price: u32) -> u32 {\n    price\n}\n'); put('docs/plan.md', PLAN); put('README.md', '# Shop\n\nA small shop.\n')
    git('init', '-q', '-b', 'main'); git('config', 'core.autocrlf', 'false'); git('add', '.'); git('commit', '-qm', 'First version')
def changed():
    put('src/cart.rs', CART.replace('map(|i| i.price).sum();\n        sum\n', 'map(|i| i.price * i.count).sum();\n        // a coupon never makes the cart cost less than nothing\n        let off = self.coupon.as_ref().map_or(Money::ZERO, |c| c.off(sum));\n        (sum - off).max(Money::ZERO)\n').replace('self.items.len() == 0', 'self.items.is_empty()'))
    put('docs/plan.md', PLAN.replace('- حساب المجموع\n', '- حساب المجموع مع عدد القطع\n- لا يقل المجموع عن صفر بعد الخصم\n')); os.remove(SHOP + r'\src\old_price.rs')
    put('src/coupon.rs', 'use crate::money::Money;\n\n/// A discount the customer typed in.\npub struct Coupon {\n    pub code: String,\n    pub percent: u32,\n}\n\nimpl Coupon {\n    pub fn off(&self, sum: Money) -> Money {\n        sum * self.percent / 100\n    }\n}\n')
shop()
ON = {'side_panel': {'trusted': [SHOP]}}
TEXT = 'راجع الملف src/cart.rs وأصلح حساب المجموع عند وجود خصم.\nلا تغيّر الواجهة، واكتب اختبارًا لكل حالة:\n- سلة فارغة\n- قطعة واحدة\n- خصم أكبر من السعر'
TEXTE = 'Look at src/cart.rs and fix the total when there is a coupon.\nKeep the public functions as they are, and write a test for each case:\n- an empty cart\n- one item, several pieces\n- a coupon larger than the price'
def pictures(lang, theme, text):
    changed()
    a = App({'language': lang, 'shell': 'powershell.exe', 'theme': theme, **ON}, argv=['-d', SHOP]); a.size(1440, 860); time.sleep(4)
    typ('cls\n'); typ('git status --short\n'); time.sleep(3); a.shot(f'{lang}-0-before')
    chord('ctrl+shift+f7'); time.sleep(3); a.show('diff'); a.shot(f'{lang}-1-diff'); chord('tab'); chord('tab'); a.shot(f'{lang}-2-diff-next')
    a.click(1300 if lang == 'ar' else 120, 215); time.sleep(.5); a.show('clicked the last file'); a.shot(f'{lang}-clicked', False)
    chord('esc'); chord('ctrl+f8'); time.sleep(3); a.shot(f'{lang}-side', False); chord('ctrl+f8'); time.sleep(1)
    chord('ctrl+f5'); a.shot(f'{lang}-3-compose-empty'); typ(text); time.sleep(.5); a.show('compose'); a.shot(f'{lang}-4-compose'); chord('esc')
    chord('ctrl+shift+p'); time.sleep(.5); typ('مراجعة' if lang == 'ar' else 'review'); a.shot(f'{lang}-palette', False); chord('esc'); chord('esc')
    a.size(700, 520); chord('ctrl+shift+f7'); time.sleep(2); a.shot(f'{lang}-small-diff'); chord('esc'); chord('ctrl+f5'); a.shot(f'{lang}-small-compose'); a.close()
def ar(): pictures('ar', 'dark', TEXT)
def en(): pictures('en', 'light', TEXTE)
ENV = {'ANTHROPIC_BASE_URL': 'http://127.0.0.1:8899', 'ANTHROPIC_API_KEY': 'not-a-key-0123456789abcdefghij', 'CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC': '1', 'DISABLE_AUTOUPDATER': '1', 'CLAUDE_CODE_GIT_BASH_PATH': r'C:\Program Files\Git\bin\bash.exe'}
def claude():
    subprocess.Popen([py, '-X', 'utf8', r'C:\bt\mock.py'])
    proj = {'hasTrustDialogAccepted': True, 'hasCompletedProjectOnboarding': True}
    json.dump({'hasCompletedOnboarding': True, 'theme': 'dark', 'customApiKeyResponses': {'approved': [ENV['ANTHROPIC_API_KEY'][-20:]], 'rejected': []}, 'projects': {SHOP: proj, SHOP.replace('\\', '/'): proj}}, open(os.path.join(HOME, '.claude.json'), 'w'))
    a = App({'language': 'ar', 'theme': 'dark', **ON}, argv=['-d', SHOP], env=ENV); a.size(1440, 860); time.sleep(3)
    typ('claude --permission-mode acceptEdits\n'); time.sleep(15); a.show('claude started'); a.shot('claude-0-start', False)
    chord('ctrl+f5'); typ(TEXT); a.shot('claude-1-compose'); chord('ctrl+enter'); time.sleep(.7); a.shot('claude-2-sent', False); time.sleep(8); a.show('claude answered'); a.shot('claude-3-answered')
    say('<< mock', open(r'C:\bt\mock.txt', encoding='utf-8').read() if os.path.exists(r'C:\bt\mock.txt') else 'nothing'); say('written', os.listdir(SHOP + r'\src'))
    chord('enter'); time.sleep(2); a.shot('claude-3b-after-question', False)
    chord('ctrl+shift+f7'); time.sleep(3); a.show('what claude changed'); a.shot('claude-4-diff'); changed(); time.sleep(7); a.show('changed while open'); a.shot('claude-5-live'); a.close()
    subprocess.run('taskkill /f /im node.exe /im claude.exe', shell=True, capture_output=True)
def shells():
    changed()
    for name, sh, text in (('cmd', 'cmd.exe', 'echo one\necho two\ncd src\ncd'), ('powershell', 'powershell.exe', '1..3 | % {\n  "n $_"\n}\necho مرحبا'), ('bash', r'"C:\Program Files\Git\usr\bin\bash.exe" --login -i', 'for i in 1 2 3; do\n  echo n$i\ndone\necho مرحبا')):
        a = App({'shell': sh}, argv=['-d', SHOP]); time.sleep(4); chord('ctrl+f5'); typ(text); chord('ctrl+enter'); time.sleep(3); a.show(name + ' ran'); a.shot(name, False)
        if name == 'powershell':
            chord('ctrl+f5'); typ('one two'); chord('ctrl+a'); chord('ctrl+x'); chord('ctrl+v'); chord('ctrl+v'); chord('ctrl+left'); chord('ctrl+back'); a.show('cut, pasted twice, a word erased: one twoone two -> one two... '); chord('ctrl+z'); chord('ctrl+z'); a.show('undone'); chord('esc'); chord('ctrl+f5'); a.show('kept after hiding')
        a.close()
def panes():
    a = App(argv=['-d', SHOP], env={'BAYAN_SPLIT': '1'}); a.size(1440, 860); time.sleep(3); chord('ctrl+f5'); typ('echo to-all\ncd'); chord('tab'); a.shot('panes-compose'); chord('ctrl+enter'); time.sleep(2); a.show('both ran it'); a.shot('panes-sent', False)
    chord('ctrl+f5'); typ('echo only-one'); chord('ctrl+enter'); time.sleep(2); a.show('one ran it'); a.close()
def trust():
    a = App({'language': 'ar'}, argv=['-d', SHOP]); a.size(1440, 860); time.sleep(3); chord('ctrl+shift+f7'); time.sleep(2); a.show('question'); a.shot('trust'); chord('enter'); time.sleep(3); a.show('allowed'); a.shot('trust-after', False)
    say(open(os.path.join(HOME, '.bayan', 'config.json'), encoding='utf-8').read()); a.close()
    a = App(argv=['-d', 'C:\\bt']); time.sleep(3); chord('ctrl+shift+f7'); time.sleep(2); a.show('no repository'); a.shot('no-repo', False); a.close()
for f in {'ar': (ar,), 'en': (en,), 'claude': (claude,), 'shells': (shells, panes, trust)}[part]: case(f)
