import sys; sys.path.insert(0, __file__.rsplit('probe.py')[0] or '.')
import lp, shutil; from lp import *
part = sys.argv[1]
start_agent(); HOME = lp.HOME
P = os.path.join(HOME, 'my app')
def project():
    os.makedirs(P + r'\.git', exist_ok=True); os.makedirs(P + r'\.vscode', exist_ok=True); os.makedirs(P + r'\src', exist_ok=True)
    open(P + r'\package.json', 'w').write('{"scripts":{"hello":"echo NPM-RAN","build:all":"echo built"}}')
    open(P + r'\CMakeLists.txt', 'w').write('project(x)')
    open(P + r'\.vscode\tasks.json', 'w', encoding='utf-8').write('''{ // tasks
  "version": "2.0.0", "tasks": [
   {"label": "Say where", "type": "shell", "command": "echo TASK-RAN in ${workspaceFolder}", "group": "build"},
   {"label": "تشغيل الخادم", "type": "process", "command": "%s", "args": ["-m", "http.server", "8124"]}, ]}''' % sys.executable.replace('\\', '\\\\'))
    subprocess.run(['icacls', P, '/grant', 'bt:(OI)(CI)F', '/t'], capture_output=True)
def rows(a, title): time.sleep(1); a.show(title)
def shells():
    a = App()
    for who in ('nushell', 'fish'):
        a.run(who); a.show('palette ' + who); chord('enter'); time.sleep(9); a.show('open ' + who)
        if who == 'nushell': typ('ls C:\\ | get name | first 3; (version).version; no-such\n')
        else: typ('echo FISH $version; pwd; ls / | head -3; command -v grep\n')
        time.sleep(5); a.show('ran in ' + who)
        say(a.ctl(op='list')['out'])
    a.run('copy last output'); chord('enter'); time.sleep(.5); a.close()
def container():
    for how in ('BAYAN_SHELLS', 'BAYAN_MENU'):
        a = App(env={how: 'shells'}); time.sleep(4); a.show('menu ' + how); chord('up'); time.sleep(.3); a.shot('menu-' + how); chord('enter'); time.sleep(8); a.show('container')
        typ('echo IN-$0; hostname; pwd\n'); time.sleep(3); a.show('ran in it'); say(a.ctl(op='list')['out'])
        if how == 'BAYAN_SHELLS':
            a.ctl(op='split', tab=1, pane=0); time.sleep(8); typ('echo SPLIT-$0; hostname\n'); time.sleep(3); a.show('split'); a.shot('split'); say(a.ctl(op='list')['out'])
            typ('exit\n'); time.sleep(3); say('after exit', a.ctl(op='list')['out'])
        a.close()
    say('host', os.environ['COMPUTERNAME'])
def menu():
    a = App(env={'BAYAN_SHELLS': '1'}); time.sleep(4); a.show('the bar menu, with containers'); a.shot('bar'); a.close()
def tasks():
    project()
    for shell in ('cmd.exe', 'powershell.exe'):
        a = App({'shell': shell}, argv=['-d', P + r'\src']); time.sleep(4)
        a.run('project tasks'); a.show('palette'); chord('enter'); rows(a, 'tasks')
        if shell == 'cmd.exe': a.shot('tasks')
        typ('say where'); chord('enter'); time.sleep(4); a.show('chosen: another folder, so a new tab'); chord('enter'); time.sleep(2); a.show('enter 1'); chord('enter'); time.sleep(2); a.show('enter 2'); say(a.ctl(op='list')['out'])
        a.run('project tasks'); chord('enter'); time.sleep(1); typ('hello'); chord('enter'); time.sleep(3); a.show('npm chosen'); chord('enter'); time.sleep(4); a.show('npm enter 1'); chord('enter'); time.sleep(5); a.show('npm enter 2'); say(a.ctl(op='list')['out'])
        # busy pane
        typ('ping -n 30 127.0.0.1\n'); time.sleep(2); a.run('project tasks'); chord('enter'); time.sleep(1); typ('الخادم'); a.show('arabic filter'); chord('enter'); time.sleep(4); a.show('busy: a new tab'); chord('enter'); time.sleep(3); a.show('server 1'); chord('enter'); time.sleep(3); a.show('server 2'); say(a.ctl(op='list')['out'])
        a.run('ports in use'); chord('enter'); rows(a, 'ports with the task server'); a.close(); subprocess.run('taskkill /f /im python3.exe', shell=True, capture_output=True)
    e = os.path.join(HOME, 'empty'); os.makedirs(e, exist_ok=True)
    a = App(argv=['-d', e]); a.run('project tasks'); chord('enter'); rows(a, 'empty folder'); chord('enter'); chord('esc'); typ('echo STILL\n'); time.sleep(1); a.show('after'); a.close()
def listening(p):
    s = socket.socket(); s.settimeout(1); r = s.connect_ex(('127.0.0.1', p)); s.close(); return r == 0
def ports():
    for lang in ('en', 'ar'):
        a = App({'language': lang}); q = 'ports in use' if lang == 'en' else 'المنافذ المستخدمة'
        typ(f'"{sys.executable}" -m http.server 8123 --bind 127.0.0.1\n'); time.sleep(3); say('listening', listening(8123))
        a.ctl(op='new_tab'); time.sleep(2)
        a.run(q); chord('enter'); rows(a, 'ports'); a.shot('ports-' + lang, 900)
        typ('8123'); a.show('filter'); chord('enter'); rows(a, 'one port'); a.shot('port-' + lang, 900)
        chord('esc'); rows(a, 'esc: back to the list'); typ('8123'); chord('enter'); time.sleep(.5); chord('down'); chord('enter'); time.sleep(1); a.show('went to the tab'); say(a.ctl(op='list')['out'])
        a.run(q); chord('enter'); time.sleep(1); typ('8123'); chord('enter'); time.sleep(.5); typ('8123'); a.show('filtered actions')
        for _ in range(4): chord('back')
        chord('enter'); time.sleep(4); a.show('browser chosen'); say(subprocess.run('tasklist /fi "username eq bt" /fo csv /nh', shell=True, capture_output=True, text=True).stdout)
        subprocess.run('taskkill /f /im msedge.exe', shell=True, capture_output=True); a.focus()
        a.run(q); chord('enter'); time.sleep(1); typ('8123'); chord('enter'); time.sleep(.5); chord('up'); a.show('last row'); chord('enter'); time.sleep(2); a.show('stopped'); say('listening', listening(8123)); chord('esc'); a.ctl(op='focus', tab=0); time.sleep(1); a.show('its tab'); 
        a.run(q); chord('enter'); time.sleep(1); typ('svchost'); a.show('services'); chord('enter'); time.sleep(.6); a.show('a service has no stop'); a.close()
for f in {'shells': (shells, container), 'tasks': (tasks,), 'ports': (ports,)}[part]: case(f)
