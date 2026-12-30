import sys; sys.path.insert(0, __file__.rsplit('probe.py')[0] or '.')
import lp; from lp import *
part = sys.argv[1]
start_agent(); K = keypair(); HOME = lp.HOME
KNOWN = os.path.join(HOME, '.ssh', 'known_hosts')

def ssh_part():
    def unknown_key_and_password():
        ssh_config(key=False); a = App()
        a.show('start'); a.run('ssh'); a.show('palette: ssh'); chord('enter'); time.sleep(.6); a.show('ssh menu')
        typ('lin'); a.show('filter lin'); chord('enter'); a.wait('authenticity|assword'); a.show('first connect')
        typ('yes\n'); a.wait('assword'); a.show('password prompt'); a.shot('password')
        typ(LINPASS + '\n'); a.wait(r'lin@'); a.show('logged in')
        typ('echo $TERM $COLORTERM; stty size; locale | head -1; ls\n'); time.sleep(2); a.show('ls')
        typ('cat */*.txt; echo مرحبا بالعالم\n'); time.sleep(2); a.show('arabic'); a.shot('arabic')
        typ('vim.tiny plain.txt\n'); time.sleep(2); a.show('vim'); typ('ihello'); chord('esc'); typ(':wq\n'); time.sleep(1); typ('cat plain.txt\n'); time.sleep(1); a.show('after vim')
        chord('ctrl+c'); typ('exit\n'); time.sleep(3); a.show('after exit'); say('alive', a.alive()); a.close()
    def key_and_typed_host():
        ssh_config(); a = App()
        a.run('ssh'); chord('enter'); time.sleep(.5); typ('add'); a.show('add row'); chord('enter'); time.sleep(.4)
        typ('srv@127.0.0.1:22'); a.show('typed host:port'); chord('ctrl+a'); 
        for _ in range(20): chord('back')
        typ('srv@127.0.0.1'); a.show('typed host'); chord('enter'); a.wait('authenticity|assword'); a.show('win connect')
        typ('yes\n'); a.wait('assword|srv@|>'); time.sleep(2); a.show('win after yes'); a.close()
        a = App(); a.run('ssh'); chord('enter'); time.sleep(.5); typ('identity'); a.show('identity row'); chord('enter'); time.sleep(.5); a.show('identities')
        typ('id_test'); chord('enter'); time.sleep(.5); a.run('ssh'); chord('enter'); time.sleep(.5); typ('win'); chord('enter'); time.sleep(4); a.show('win with key')
        typ('echo مرحبا\ndir\n'); time.sleep(2); a.show('win dir'); a.close()
    def changed_host_key():
        ssh_config(); t = open(KNOWN).read() if os.path.exists(KNOWN) else ''
        k2 = r'C:\bt\k2'; subprocess.run([r'C:\Windows\System32\OpenSSH\ssh-keygen.exe', '-q', '-t', 'ed25519', '-N', '', '-f', k2])
        p = ' '.join(open(k2 + '.pub').read().split()[:2])
        open(KNOWN, 'w').write(f'[127.0.0.1]:2200 {p}\n')
        a = App(); a.run('ssh'); chord('enter'); time.sleep(.5); typ('lin'); chord('enter'); time.sleep(4); a.show('changed key'); say('alive', a.alive())
        a.shot('changed'); a.close(); open(KNOWN, 'w').write(t)
    def refused_and_dropped():
        ssh_config(extra='    StrictHostKeyChecking accept-new\nHost *\n    StrictHostKeyChecking accept-new\n')
        a = App(); a.run('ssh'); chord('enter'); time.sleep(.5); typ('dead'); chord('enter'); time.sleep(6); a.show('refused'); chord('esc'); time.sleep(1); a.show('after esc')
        a.run('ssh'); chord('enter'); time.sleep(.5); typ('lin'); chord('enter'); a.wait('lin@'); a.show('connected')
        subprocess.run(['wsl', '-d', 'lin', '-u', 'root', '--', 'pkill', '-KILL', '-u', 'lin']); subprocess.run(['wsl', '-d', 'lin', '-u', 'root', '--', 'pkill', '-KILL', '-f', 'sshd: lin'])
        time.sleep(4); a.show('dropped'); a.shot('dropped'); chord('enter'); time.sleep(4); a.show('after enter')
        typ('exit\n'); time.sleep(2); a.show('clean exit'); a.close()
        a = App({'ssh_auto_reconnect': True}); a.run('ssh'); chord('enter'); time.sleep(.5); typ('lin'); chord('enter'); a.wait('lin@')
        subprocess.run(['wsl', '-d', 'lin', '-u', 'root', '--', 'pkill', '-KILL', '-f', 'sshd: lin']); time.sleep(5); a.show('auto reconnect'); a.close()
    for f in (unknown_key_and_password, key_and_typed_host, changed_host_key, refused_and_dropped): case(f)

def files_part():
    ssh_config(extra='Host *\n    StrictHostKeyChecking accept-new\n')
    def raw_sftp():
        x = r'C:\Windows\System32\OpenSSH\sftp.exe'
        for h in ('lin', 'win'):
            b = 'pwd\nls -la\n'; open(r'C:\bt\b.txt', 'w').write(b)
            r = agent(op='run', argv=[x, '-b', r'C:\bt\b.txt', '--', h]); say(h, r['code'], r['out'][:2500], r['err'][:600])
    def browse():
        os.makedirs(HOME + r'\dl', exist_ok=True)
        a = App(argv=['-d', HOME + r'\dl'])
        a.run('sftp'); a.show('sftp palette'); chord('enter'); time.sleep(.6); a.show('hosts'); typ('lin'); chord('enter'); time.sleep(4); a.show('listing'); a.shot('listing')
        def ls(): say('downloaded', [(f, os.path.getsize(os.path.join(HOME, 'dl', f))) for f in os.listdir(HOME + r'\dl')])
        typ('plain'); chord('enter'); time.sleep(4); a.show('got plain'); ls()
        typ("it's"); chord('enter'); time.sleep(4); a.show('got quoted'); ls(); chord('esc')
        typ('a[1]'); chord('enter'); time.sleep(4); a.show('got glob'); ls(); chord('esc')
        typ('مجلد'); a.show('filter arabic'); chord('enter'); time.sleep(4); a.show('arabic dir')
        typ('تقرير'); chord('enter'); time.sleep(4); a.show('got arabic'); ls(); chord('esc'); time.sleep(.3)
        a.close()
    def nested_and_upload():
        a = App(argv=['-d', HOME + r'\dl'])
        up = HOME + r'\رفع ملف.txt'; open(up, 'w', encoding='utf-8').write('رفع')
        a.run('sftp'); chord('enter'); time.sleep(.6); typ('lin'); chord('enter'); time.sleep(4)
        typ('two'); chord('enter'); time.sleep(4); a.show('two words'); typ('my file'); chord('enter'); time.sleep(4); a.show('nested file'); say(os.listdir(HOME + r'\dl')); chord('esc'); chord('esc')
        a.run('sftp'); chord('enter'); time.sleep(.6); typ('lin'); chord('enter'); time.sleep(4)
        typ('two'); chord('enter'); time.sleep(4)
        typ('upload'); chord('enter'); time.sleep(.5); typ(up); a.show('upload row'); chord('enter'); time.sleep(5); a.show('uploaded')
        say(subprocess.run(['wsl', '-d', 'lin', '--', 'bash', '-c', 'ls -R /home/lin | head -40'], capture_output=True).stdout.decode('utf-8', 'replace'))
        a.close()
    def big():
        a = App(argv=['-d', HOME + r'\dl'])
        a.run('sftp'); chord('enter'); time.sleep(.6); typ('lin'); chord('enter'); time.sleep(4); typ('big'); chord('enter')
        for i in range(8): time.sleep(5); say(i, a.snap()[-300:], [(f, os.path.getsize(os.path.join(HOME, 'dl', f))) for f in os.listdir(HOME + r'\dl')])
        a.close()
    for f in (raw_sftp, browse, nested_and_upload, big): case(f)

def remote_part():
    ssh_config(extra='Host *\n    StrictHostKeyChecking accept-new\n')
    def control():
        a = App()
        say(a.ctl(op='list')); say(a.ctl(op='new_tab')); say(a.ctl(op='new_tab', cwd=HOME + r'\.ssh')); time.sleep(1); say(a.ctl(op='split', tab=0, pane=0)); time.sleep(2)
        say(a.ctl(op='list')); say(a.ctl(op='focus', tab=1)); say(a.ctl(op='send', tab=1, pane=0, text='echo CTL-OK')); time.sleep(1); a.show('send, no newline')
        say(a.ctl(op='send', tab=1, pane=0, text='echo WITH-CR\r')); time.sleep(1); a.show('send with CR'); chord('esc')
        say(a.ctl(op='send', tab=1, pane=0, text='echo مرحبا')); time.sleep(1); a.show('arabic')
        say(a.ctl(op='close_pane', tab=0, pane=1)); say(a.ctl(op='nope')); say(a.ctl(op='focus', tab=99))
        t = time.time(); n = [a.ctl(op='list')['code'] for _ in range(10)]; say('10 lists', n, time.time() - t)
        say(a.ctl(op='batch', hosts=['lin', 'win', 'dead'], command='echo BATCH "a b" $HOME')); time.sleep(.7); a.show('batch at 0.7s'); time.sleep(5); a.show('batch at 6s'); say(a.ctl(op='list')); a.close()
        say('no server', a.ctl(op='list'))
    def forwards():
        say(subprocess.run(['wsl', '-d', 'lin', '--', 'bash', '-c', 'cd /home/lin; (setsid python3 -m http.server 8011 --bind 127.0.0.1 >/dev/null 2>&1 &); sleep 1; echo up'], capture_output=True))
        import urllib.request
        def get(p):
            try: return urllib.request.build_opener(urllib.request.ProxyHandler({})).open(f'http://127.0.0.1:{p}/plain.txt', timeout=5).read()
            except Exception as e: return repr(e)
        f = lambda **k: {'host': 'lin', 'target_host': '127.0.0.1', 'target_port': 8011, **k}
        a = App({'ssh_forwards': [f(listen_port=9001, auto_start=True), f(listen_port=9002), f(listen_port=9003, remote=True), f(listen_port=9004, host='dead'), f(listen_port=22)]})
        time.sleep(3); say('auto', get(9001)); a.run('forward'); a.show('forward palette'); chord('enter'); time.sleep(.5); a.show('forwards menu')
        typ('9002'); chord('enter'); time.sleep(3); a.show('9002 on'); say('manual', get(9002)); chord('esc')
        for p in ('9003', '9004', ':22 '):
            a.run('forward'); chord('enter'); time.sleep(.5); typ(p.strip()); chord('enter'); time.sleep(4); a.show(f'toggled {p}'); chord('esc')
        say('remote', get(9003)); a.shot('forward')
        a.run('forward'); chord('enter'); time.sleep(.5); a.show('menu again'); typ('9002'); chord('enter'); time.sleep(1); say('after stop', get(9002)); a.close(); time.sleep(1); say('after kill', get(9001))
        say(subprocess.run('tasklist /fi "imagename eq ssh.exe"', capture_output=True, text=True).stdout)
    for f in (control, forwards): case(f)

def telnet_part():
    def linux_telnet():
        a = App(); a.run('telnet'); a.show('palette'); chord('enter'); time.sleep(.5); typ('127.0.0.1:2323'); a.show('row'); chord('enter'); a.wait('login'); a.show('login')
        typ('lin\n'); time.sleep(2); typ(LINPASS); time.sleep(1); s = a.snap(); say('PASSWORD SHOWN ON SCREEN:', LINPASS in s); say(s.replace(LINPASS, '<pw>')); typ('\n'); time.sleep(4)
        say(a.snap().replace(LINPASS, '<pw>')); typ('stty size; echo $TERM; echo مرحبا\n'); time.sleep(2); say(a.snap().replace(LINPASS, '<pw>'))
        typ('printf "\\351\\n"\n'); time.sleep(1); say(a.snap().replace(LINPASS, '<pw>'))
        typ('vim.tiny plain.txt\n'); time.sleep(2); a.show('vim'); typ('iX'); chord('esc'); typ(':q!\n'); time.sleep(1); a.show('vim out'); typ('sleep 30\n'); time.sleep(1); chord('ctrl+c'); time.sleep(1); a.show('ctrl+c'); say(a.ctl(op='list'))
        typ('exit\n'); time.sleep(3); a.show('after exit'); say(a.ctl(op='list')); a.close()
    def refused():
        a = App(); a.run('telnet'); chord('enter'); time.sleep(.5); typ('127.0.0.1:2998'); chord('enter'); time.sleep(5); a.show('refused')
        say([w.Name for w in U.GetRootControl().GetChildren()]); say(a.ctl(op='list')); a.close()
    for f in (linux_telnet, refused): case(f)

{'ssh': ssh_part, 'files': files_part, 'remote': remote_part, 'telnet': telnet_part}[part]()
