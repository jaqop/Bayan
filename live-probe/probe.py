import sys; sys.path.insert(0, __file__.rsplit('probe.py')[0] or '.')
import lp, shutil; from lp import *
part = sys.argv[1]; here = os.path.dirname(os.path.abspath(__file__))
for f in ('raw.py', 'mock.py'): shutil.copy(os.path.join(here, f), 'C:\\bt\\' + f)
subprocess.run(['icacls', r'C:\bt', '/grant', 'bt:(OI)(CI)M'], capture_output=True)
subprocess.run(['icacls', r'C:\bt\users.json', '/inheritance:r'], capture_output=True)
start_agent(); HOME = lp.HOME; py = sys.executable
ENV = {'ANTHROPIC_BASE_URL': 'http://127.0.0.1:8899', 'ANTHROPIC_API_KEY': 'not-a-key', 'CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC': '1', 'DISABLE_AUTOUPDATER': '1', 'CLAUDE_CODE_GIT_BASH_PATH': r'C:\Program Files\Git\bin\bash.exe'}
CARD = 'Let this agent open tabs'
def log(name, t=150):
    f = 'C:\\bt\\' + name; end = time.time() + t
    while time.time() < end:
        x = open(f, encoding='utf-8').read() if os.path.exists(f) else ''
        if x.rstrip().endswith('END'): break
        time.sleep(.5)
    say(f'<< {name}\n{x}')
def yes(a, shot=None):
    a.wait(CARD, 40); a.show('the card')
    if shot: a.shot(shot, 900)
    time.sleep(1); chord('enter')
def claude():
    subprocess.Popen([py, '-X', 'utf8', r'C:\bt\mock.py'])
    for shell in ('cmd.exe', 'powershell.exe'):
        if os.path.exists(r'C:\bt\mock.txt'): os.remove(r'C:\bt\mock.txt')
        a = App({'shell': shell}, env=ENV); time.sleep(3)
        a.run('connect claude'); a.show('palette'); chord('enter'); time.sleep(1); a.show('written, not run'); chord('enter'); time.sleep(8); a.show('added')
        say('config', open(os.path.join(HOME, '.bayan', 'config.json'), encoding='utf-8').read())
        typ('claude mcp list\n'); time.sleep(15); a.show('claude mcp list')
        typ('claude -p go --allowedTools mcp__bayan\n'); a.wait(CARD, 60); a.shot('card-' + shell, 900)
        typ('abc'); chord('enter'); time.sleep(.3); a.show('typed over the card: still there')
        yes(a); time.sleep(4); a.shot('working-' + shell, 900); a.wait('ALL-DONE', 120); a.show('claude is done'); say(a.ctl(op='list')['out'])
        say('<< mock', open(r'C:\bt\mock.txt', encoding='utf-8').read()); os.remove(r'C:\bt\mock.txt')
        a.ctl(op='focus', tab=1); time.sleep(1); a.show('its tab'); a.shot('its-tab-' + shell, 900); a.ctl(op='focus', tab=0)
        if shell == 'cmd.exe':
            time.sleep(1); typ('claude -p go --allowedTools mcp__bayan\n'); a.wait(CARD, 60); chord('esc'); a.wait('ALL-DONE', 60); a.show('refused'); say('<< mock', open(r'C:\bt\mock.txt', encoding='utf-8').read())
        a.close(); subprocess.run('taskkill /f /im node.exe /im claude.exe', shell=True, capture_output=True)
def raw(a, name, how, steps, card=True):
    json.dump(steps, open(rf'C:\bt\{name}.json', 'w', encoding='utf-8')); call = '& ' if 'powershell' in name or 'pwsh' in name else ''
    p = {'fish': '/c' + py[2:].replace('\\', '/'), 'nu': py.replace('\\', '/')}.get(name, py)
    typ(f'{call}"{p}" -X utf8 "C:/bt/raw.py" "C:/bt/{name}.txt" {how} "C:/bt/{name}.json"\n')
    if card: yes(a, 'card-ar' if name == 'arabic' else None)
def other_shells():
    R = lambda c, **k: ('run_command', {'tab': '$0', 'command': c, **k})
    shells = {'powershell': ('powershell.exe', [R('echo one; Write-Output مرحبا'), R('cmd /c exit 7'), R('Get-Item C:\\nope')]), 'pwsh': (r'"C:\Program Files\PowerShell\7\pwsh.exe"', [R('echo one'), R('cmd /c exit 7'), R('1..30 | % { "n $_" }', lines=3)]),
        'gitbash': (r'"C:\Program Files\Git\usr\bin\bash.exe" --login -i', [R('echo one; echo مرحبا'), R('false'), R('sleep 3; echo late', wait_seconds=1), ('read_tab', {'tab': '$0', 'wait_seconds': 10, 'lines': 4})]),
        'cmdlong': ('cmd.exe', [R('for /l %i in (1,1,3000) do @echo line %i of a long output that goes on'), ('read_tab', {'tab': '$0', 'lines': 3}), R('cd .'), R('cls & echo after'), ('send_key', {'tab': '$0', 'key': 'nokey'}), R('python3 -q', wait_seconds=3), ('send_text', {'tab': '$0', 'text': '6*7', 'enter': True}), ('read_tab', {'tab': '$0', 'lines': 3, 'wait_seconds': 1})])}
    for name, (shell, steps) in shells.items():
        a = App({'shell': shell, 'agent_tabs': True}); time.sleep(5); raw(a, name, 'modern' if name == 'pwsh' else 'legacy', [('open_tab', {}), *steps, ('list_tabs', {}), ('open_tab', {}), *[('open_tab', {})] * (7 if name == 'cmdlong' else 0)]); log(name + '.txt'); a.show('the user is where they were'); say(a.ctl(op='list')['out'][:1500]); a.close()
def fish():
    a = App({'agent_tabs': True}); a.run('fish'); a.show('palette'); chord('enter'); time.sleep(12)
    typ('ls / | head -3; command -v grep git node cmd; status --is-login; and echo LOGIN; pwd; echo $PATH | head -c 300\n'); time.sleep(5); a.show('ran in fish'); say(a.ctl(op='list')['out']); a.close()
    say('config'); a = App({'shell': r'C:\msys64\usr\bin\fish.exe --login', 'agent_tabs': True}); time.sleep(8); raw(a, 'fish', 'legacy', [('open_tab', {}), ('run_command', {'tab': '$0', 'command': 'echo one'}), ('run_command', {'tab': '$0', 'command': 'false'})]); log('fish.txt'); a.show('end'); a.close()
    a = App({'shell': r'"C:\Program Files\nu\bin\nu.exe"', 'agent_tabs': True}); time.sleep(8); typ('^'); raw(a, 'nu', 'legacy', [('open_tab', {}), ('run_command', {'tab': '$0', 'command': 'echo one'}), ('run_command', {'tab': '$0', 'command': 'no-such'})]); log('nu.txt'); a.show('end'); a.close()
def limits():
    one = [('open_tab', {}), ('list_tabs', {})]
    a = App(); raw(a, 'off', 'legacy', one, card=False); log('off.txt', 20)
    c = os.path.join(HOME, '.bayan', 'config.json'); d = json.load(open(c, encoding='utf-8'))
    json.dump({**d, 'agent_tabs': True}, open(c, 'w', encoding='utf-8')); time.sleep(3); chord('enter')
    raw(a, 'on-live', 'legacy', one + [('read_tab', {'tab': '$0', 'wait_seconds': 50})] + [('run_command', {'tab': '$0', 'command': 'ping -n 12 127.0.0.1', 'wait_seconds': 15}), ('list_tabs', {})]); time.sleep(4)
    json.dump({**d, 'agent_tabs': False}, open(c, 'w', encoding='utf-8')); log('on-live.txt', 60); a.show('off again while it worked')
    json.dump({**d, 'agent_tabs': True}, open(c, 'w', encoding='utf-8')); time.sleep(2)
    # a program of the same user that no tab started, and another account
    json.dump(one, open(r'C:\bt\outside.json', 'w')); r = agent(op='run', argv=[py, '-X', 'utf8', r'C:\bt\raw.py', r'C:\bt\outside.txt', 'legacy', r'C:\bt\outside.json'], t=60); say(r); log('outside.txt', 5)
    pipes = [p for p in os.listdir('\\\\.\\pipe\\') if 'bayan-agent' in p]; say('pipes', pipes)
    line = json.dumps({'op': 'hello', 'name': 'x'})
    open(r'C:\bt\pipe.py', 'w').write("import sys\ntry:\n f=open(sys.argv[1],'r+b',0); f.write(sys.argv[2].encode()+b'\\n'); print(f.read(500))\nexcept OSError as e: print('ERR',e)\n")
    if pipes:
        say('same user, no tab:', agent(op='run', argv=[py, r'C:\bt\pipe.py', '\\\\.\\pipe\\' + pipes[0], line], t=20))
        as_user('srv', f'cmd /c ""{py}" C:\\bt\\pipe.py \\\\.\\pipe\\{pipes[0]} {{}} > C:\\Users\\srv\\p.txt 2>&1"'); time.sleep(4); say('another account:', open(r'C:\Users\srv\p.txt').read())
    a.show('no card came up'); a.close()
def arabic():
    a = App({'agent_tabs': True, 'language': 'ar'}); a.run('ربط Claude'); a.show('palette'); a.shot('palette-ar', 900); chord('esc'); chord('esc')
    global CARD; CARD = 'السماح لهذا الوكيل'; raw(a, 'arabic', 'legacy', [('open_tab', {}), ('run_command', {'tab': '$0', 'command': 'echo مرحبا بالعالم'})]); log('arabic.txt'); a.shot('after-ar', 900); a.close()
    a = App({'agent_tabs': True, 'language': 'ar'}, env={'BAYAN_SETTINGS': '1'}); time.sleep(2); a.shot('settings-ar', 900); a.close()
def admin():
    d = os.path.join(os.environ['USERPROFILE'], '.bayan'); os.makedirs(d, exist_ok=True)
    json.dump({'agent_tabs': True, 'language': 'en', 'shell': 'cmd.exe', 'restore_tabs': False}, open(d + r'\config.json', 'w'))
    p = subprocess.Popen([r'C:\bt\app\bayan.exe']); time.sleep(8)
    say('pipes', [x for x in os.listdir('\\\\.\\pipe\\') if 'bayan-agent' in x], 'pid', p.pid)
    a = App.__new__(App); a.pid = p.pid; a.h = a.find(); a.focus(); a.w = U.ControlFromHandle(a.h); raw(a, 'admin', 'legacy', [('open_tab', {})], card=False); log('admin.txt', 20); a.show('administrator window'); a.run('connect claude'); chord('enter'); time.sleep(1); a.show('connect in it'); p.kill()
for f in {'claude': (claude,), 'shells': (other_shells, fish), 'limits': (limits, arabic, admin)}[part]: case(f)
