import sys; sys.path.insert(0, __file__.rsplit('probe.py')[0] or '.')
import lp, re; from lp import *
part = sys.argv[1]
start_agent(); K = keypair(); HOME = lp.HOME
KNOWN = os.path.join(HOME, '.ssh', 'known_hosts')

def win_key():
    ssh_config(extra='Host *\n    StrictHostKeyChecking accept-new\n')
    x = r'C:\Windows\System32\OpenSSH\ssh.exe'
    log = r'C:\ProgramData\ssh\logs\sshd.log'
    def tail(): return '\n'.join(l for l in open(log, encoding='utf-8', errors='replace').read().splitlines()[-400:] if re.search(r'key|user|perm|own|fail|denied|token|home|refus|error', l, re.I))[-3500:] if os.path.exists(log) else 'NO LOG'
    def go():
        r = agent(op='run', argv=[x, '-v', '-o', 'BatchMode=yes', 'win', 'echo KEY-OK & whoami'], t=25); say(r['code'], r['out'], r['err'][-900:]); return r['code'] == 0
    if go(): return
    say(tail())
    say(subprocess.run('icacls C:\\Users\\srv\\.ssh & icacls C:\\Users\\srv\\.ssh\\authorized_keys & dir /q /a C:\\Users\\srv\\.ssh', shell=True, capture_output=True, text=True).stdout)
    # the same key from a file only SYSTEM and Administrators can write
    f = r'C:\ProgramData\ssh\srv_keys'; open(f, 'w', newline='\n').write(open(r'C:\Users\srv\.ssh\authorized_keys').read())
    subprocess.run(['icacls', f, '/inheritance:r', '/grant', 'SYSTEM:F', 'Administrators:F'], capture_output=True)
    c = r'C:\ProgramData\ssh\sshd_config'; t = open(c).read()
    open(c, 'w').write('AuthorizedKeysFile __PROGRAMDATA__/ssh/srv_keys\n' + t)
    subprocess.run('net stop sshd & net start sshd', shell=True, capture_output=True); time.sleep(2)
    say('second try'); go() or say(tail())

def ssh_part():
    def unknown_key_and_password():
        ssh_config(key=False); a = App()
        a.show('start'); a.run('ssh'); a.show('palette: ssh'); chord('esc'); a.menu(); a.show('ssh menu')
        typ('lin'); a.show('filter lin'); chord('enter'); a.wait('authenticity|assword'); a.show('first connect')
        typ('yes\n'); a.wait('assword'); a.show('password prompt'); a.shot('password')
        typ(LINPASS + '\n'); a.wait(r'lin@'); a.show('logged in')
        typ('echo $TERM $COLORTERM; stty size; locale | head -1; ls\n'); time.sleep(2); a.show('ls')
        typ('cat */*.txt; echo مرحبا بالعالم\n'); time.sleep(2); a.show('arabic'); a.shot('arabic')
        typ('vim.tiny plain.txt\n'); time.sleep(2); a.show('vim'); typ('ihello'); chord('esc'); typ(':wq\n'); time.sleep(1); typ('cat plain.txt\n'); time.sleep(1); a.show('after vim')
        chord('ctrl+c'); typ('exit\n'); time.sleep(3); a.show('after exit'); say('alive', a.alive()); a.close()
    def key_and_typed_host():
        ssh_config(); a = App()
        a.menu(); typ('add'); a.show('add row'); chord('enter'); time.sleep(.4)
        typ('srv@127.0.0.1:22'); a.show('typed host:port')
        for _ in range(20): chord('back')
        typ('srv@127.0.0.1'); a.show('typed host'); chord('enter'); a.wait('authenticity|assword'); a.show('win connect')
        typ('yes\n'); a.wait('assword|srv@|>'); time.sleep(2); a.show('win after yes'); a.close()
        a = App(); a.menu(); typ('identity'); a.show('identity row'); chord('enter'); time.sleep(.5); a.show('identities')
        typ('id_test'); chord('enter'); time.sleep(.5); a.menu(); typ('win'); chord('enter'); time.sleep(4); a.show('win with key')
        typ('echo مرحبا\ndir\n'); time.sleep(2); a.show('win dir'); a.close()
    def changed_host_key():
        ssh_config(); t = open(KNOWN).read() if os.path.exists(KNOWN) else ''
        k2 = r'C:\bt\k2'; subprocess.run([r'C:\Windows\System32\OpenSSH\ssh-keygen.exe', '-q', '-t', 'ed25519', '-N', '', '-f', k2])
        p = ' '.join(open(k2 + '.pub').read().split()[:2])
        open(KNOWN, 'w').write(f'[127.0.0.1]:2200 {p}\n')
        a = App(); a.menu(); typ('lin'); chord('enter'); time.sleep(4); a.show('changed key'); say('alive', a.alive())
        a.shot('changed'); a.close(); open(KNOWN, 'w').write(t)
    AN = '    StrictHostKeyChecking accept-new\nHost *\n    StrictHostKeyChecking accept-new\n'
    def drop(): subprocess.run(['wsl', '-d', 'lin', '-u', 'root', '--', 'pkill', '-KILL', '-f', 'sshd: lin'])
    def shell_ends():
        a = App(); say(a.ctl(op='new_tab')); time.sleep(1.5); typ('exit\n'); time.sleep(2); say('one tab left', a.ctl(op='list')['out'])
        a.ctl(op='split', tab=0, pane=0); time.sleep(1.5); typ('start /b ping -n 5 127.0.0.1\n'); time.sleep(.5); typ('exit\n'); time.sleep(1.5); say('exit with a background program', a.ctl(op='list')['out'])
        time.sleep(5); say('after it ended', a.ctl(op='list')['out']); typ('exit\n'); time.sleep(2.5); say('last tab closed, window alive:', a.alive()); a.close()
        a = App(argv=['--', 'cmd.exe', '/c', 'echo WHY-IT-FAILED & exit 3']); a.show('failed at once stays'); chord('esc'); time.sleep(2); say('alive after esc', a.alive()); a.close()
    def dropped():
        ssh_config(extra=AN); a = App(); a.menu('lin'); a.wait('lin@'); typ('curl http://127.0.0.1:1; echo Connection refused\n'); time.sleep(1); typ('exit\n'); time.sleep(2.5); say('clean exit closes', a.ctl(op='list')['out'])
        a.menu('dead'); time.sleep(6); a.show('refused: card'); chord('esc'); time.sleep(1); say('after esc', a.ctl(op='list')['out'])
        a.menu('lin'); a.wait('lin@'); a.menu('lin'); time.sleep(3); a.ctl(op='focus', tab=0); drop(); time.sleep(4); a.show('two dropped, tab 0 in front'); a.shot('two')
        a.ctl(op='focus', tab=1); time.sleep(1); a.show('first dropped tab'); a.shot('card'); chord('enter'); time.sleep(3); a.show('reconnected in place'); typ('echo BACK\n'); time.sleep(1); say('BACK' in a.snap())
        a.ctl(op='focus', tab=2); time.sleep(1); a.show('second dropped tab'); chord('esc'); time.sleep(1); say(a.ctl(op='list')['out'])
        a.menu('win'); time.sleep(5); a.show('win'); typ('echo مرحبا & exit 7\n'); time.sleep(2); say(a.ctl(op='list')['out']); a.close()
    def auto():
        a = App({'ssh_auto_reconnect': True}); a.menu('lin'); a.wait('lin@'); drop(); time.sleep(5); a.show('auto reconnect'); say(a.ctl(op='list')['out'])
        subprocess.run(['wsl', '-d', 'lin', '-u', 'root', '--', 'pkill', '-KILL', 'sshd']); time.sleep(16); a.show('server gone: card after 3'); say(a.ctl(op='list')['out'])
        a.close(); subprocess.run(['wsl', '-d', 'lin', '-u', 'root', '--', 'bash', '-c', '/usr/sbin/sshd -p 2200; sleep 1'])
        ssh_config(key=False, extra=AN + '    BatchMode yes\n'); a = App({'ssh_auto_reconnect': True}); a.menu('lin'); time.sleep(4); a.show('refused key: asked, not retried'); a.close()
    case(win_key)
    for f in (unknown_key_and_password, key_and_typed_host, changed_host_key, shell_ends, dropped, auto): case(f)

def files_part():
    case(win_key)
    ssh_config(extra='Host *\n    StrictHostKeyChecking accept-new\n')
    def raw_sftp():
        x = r'C:\Windows\System32\OpenSSH\sftp.exe'
        for h in ('lin', 'win'):
            b = 'pwd\nls -la\n'; open(r'C:\bt\b.txt', 'w').write(b)
            r = agent(op='run', argv=[x, '-b', r'C:\bt\b.txt', '--', h]); say(h, r['code'], r['out'][:2500], r['err'][:600])
    def quotes_by_hand():
        x = r'C:\Windows\System32\OpenSSH\sftp.exe'
        for i, q in enumerate((r'"it\'s \"q\".txt"'.replace("\\'", "'"), """"it's "'"'"q"'"'".txt" """)):
            open(r'C:\bt\b.txt', 'w').write(f'get {q} C:/bt/q{i}.txt\n')
            r = agent(op='run', argv=[x, '-b', r'C:\bt\b.txt', '--', 'lin']); say(q, r['code'], r['out'][:600], r['err'][:600], os.path.exists(rf'C:\bt\q{i}.txt'))
    def browse():
        os.makedirs(HOME + r'\dl', exist_ok=True)
        a = App(argv=['-d', HOME + r'\dl'])
        a.run('sftp'); a.show('sftp palette'); chord('esc'); a.menu('sftp'); a.show('hosts'); typ('lin'); chord('enter'); time.sleep(4); a.show('listing'); a.shot('listing')
        def ls(): time.sleep(.2); say('downloaded', [(f, os.path.getsize(os.path.join(HOME, 'dl', f))) for f in os.listdir(HOME + r'\dl')])
        typ('plain'); chord('enter'); time.sleep(4); a.show('got plain'); ls()
        typ("it's"); chord('enter'); time.sleep(4); a.show('got quoted'); ls(); chord('esc')
        typ('a[1]'); chord('enter'); time.sleep(4); a.show('got glob'); ls(); chord('esc'); a.menu('sftp'); typ('lin'); chord('enter'); time.sleep(4)
        typ('مجلد'); a.show('filter arabic'); chord('enter'); time.sleep(4); a.show('arabic dir')
        typ('تقرير'); chord('enter'); time.sleep(4); a.show('got arabic'); ls(); chord('esc'); time.sleep(.3)
        a.close()
    def nested_and_upload():
        a = App(argv=['-d', HOME + r'\dl'])
        up = HOME + r'\رفع ملف.txt'; open(up, 'w', encoding='utf-8').write('رفع')
        a.menu('sftp'); typ('lin'); chord('enter'); time.sleep(4)
        typ('two'); chord('enter'); time.sleep(4); a.show('two words'); typ('my file'); chord('enter'); time.sleep(4); a.show('nested file'); say(os.listdir(HOME + r'\dl')); chord('esc'); chord('esc')
        a.menu('sftp'); typ('lin'); chord('enter'); time.sleep(4)
        typ('two'); chord('enter'); time.sleep(4)
        typ('upload'); chord('enter'); time.sleep(.5); typ(up); a.show('upload row'); chord('enter'); time.sleep(5); a.show('uploaded')
        say(subprocess.run(['wsl', '-d', 'lin', '--', 'bash', '-c', 'ls -R /home/lin | head -40'], capture_output=True).stdout.decode('utf-8', 'replace'))
        a.close()
    def big():
        a = App(argv=['-d', HOME + r'\dl'])
        a.menu('sftp'); typ('lin'); chord('enter'); time.sleep(4); typ('big'); chord('enter')
        for i in range(8): time.sleep(5); say(i, a.snap()[-300:], [(f, os.path.getsize(os.path.join(HOME, 'dl', f))) for f in os.listdir(HOME + r'\dl')])
        a.close()
    def win_files():
        os.makedirs(HOME + r'\dl', exist_ok=True)
        open(r'C:\Users\srv\عربي ملف.txt', 'w').write('w')
        a = App(argv=['-d', HOME + r'\dl']); a.menu('sftp'); typ('win'); chord('enter'); time.sleep(5); a.show('win listing'); typ('عربي'); chord('enter'); time.sleep(4); a.show('win got'); say(os.listdir(HOME + r'\dl')); a.close()
    for f in (raw_sftp, quotes_by_hand, win_files, browse, nested_and_upload, big): case(f)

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
        say(a.ctl(op='batch', hosts=['lin', 'win', 'dead'], command='echo BATCH "a b" $HOME')); time.sleep(7)
        for i in (2, 3, 4): a.ctl(op='focus', tab=i); time.sleep(.7); a.show(f'batch tab {i}')
        a.shot('batch'); chord('enter'); time.sleep(1); say(a.ctl(op='list')); a.close()
        say('no server', a.ctl(op='list'))
    def forwards():
        say(subprocess.run(['wsl', '-d', 'lin', '--', 'bash', '-c', 'cd /home/lin; (setsid python3 -m http.server 8011 --bind 127.0.0.1 >/dev/null 2>&1 &); sleep 1; echo up'], capture_output=True))
        import urllib.request
        def get(p):
            try: return urllib.request.build_opener(urllib.request.ProxyHandler({})).open(f'http://127.0.0.1:{p}/plain.txt', timeout=5).read()
            except Exception as e: return repr(e)
        f = lambda **k: {'host': 'lin', 'target_host': '127.0.0.1', 'target_port': 8011, **k}
        a = App({'ssh_forwards': [f(listen_port=9001, auto_start=True), f(listen_port=9002), f(listen_port=9003, remote=True), f(listen_port=9004, host='dead'), f(listen_port=22)]})
        time.sleep(3); say('auto', get(9001)); a.run('forward'); a.show('forward palette'); chord('esc'); a.menu('forward'); a.show('forwards menu')
        typ('9002'); chord('enter'); time.sleep(3); a.show('9002 on'); say('manual', get(9002)); chord('esc')
        for p in ('9003', '9004', ':22 '):
            a.menu('forward'); typ(p.strip()); chord('enter'); time.sleep(4); a.show(f'toggled {p}'); chord('esc')
        say('remote', get(9003)); a.shot('forward')
        a.menu('forward'); a.show('menu again'); typ('9002'); chord('enter'); time.sleep(1); say('after stop', get(9002)); a.close(); time.sleep(1); say('after kill', get(9001))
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
    def ctrl_c_by_hand():
        # the same keys from a plain client inside WSL: does telnetd itself hang up on Ctrl+C?
        code = r"""
import socket,threading,time
c=socket.create_connection(('127.0.0.1',2323)); c.setsockopt(socket.SOL_SOCKET,socket.SO_OOBINLINE,1)
def rd():
    while True:
        try: d=c.recv(4096)
        except OSError as e: print('ERR',e); return
        if not d: print('EOF'); return
        print('RX',d[-120:]); i=0
        while i<len(d):
            if d[i]==255 and i+2<len(d) and d[i+1] in (251,252,253,254):
                v,o=d[i+1],d[i+2]
                if v==253: c.sendall(bytes([255,251 if o==3 else 252,o]))
                if v==251: c.sendall(bytes([255,253 if o in (1,3) else 254,o]))
                i+=3
            else: i+=1
threading.Thread(target=rd,daemon=True).start()
for t,w in ((b'',2),(b'lin\r\0',2),(PW+b'\r\0',4),(b'sleep 30\r\0',1),(b'\x03',2),(b'echo STILL\r\0',2)): c.sendall(t); time.sleep(w)
""".replace('PW', repr(LINPASS.encode()), 1)
        out = subprocess.run(['wsl', '-d', 'lin', '--', 'python3', '-u', '-'], input=code.encode(), capture_output=True)
        say(out.stdout.decode('utf-8', 'replace').replace(LINPASS, '<pw>')[-1800:], out.stderr.decode('utf-8', 'replace')[-500:])
    def refused():
        a = App(); a.run('telnet'); chord('enter'); time.sleep(.5); typ('127.0.0.1:2998'); chord('enter'); time.sleep(5); a.show('refused'); a.shot('telnetrefused'); chord('esc'); time.sleep(1); say('closed by a key', a.ctl(op='list')['out'])
        import socket, threading
        l = socket.socket(); l.bind(('127.0.0.1', 0)); l.listen(1)
        def serve():
            c, _ = l.accept(); c.sendall(b'220 plain server\r\n'); say('server got', c.recv(200)); c.sendall(b'250 ok\r\n'); time.sleep(3); c.close()
        threading.Thread(target=serve, daemon=True).start()
        b = App(argv=['--telnet', '127.0.0.1', str(l.getsockname()[1])]); b.show('opened from the command line'); typ('HELOO'); chord('back'); typ(' مرحبا\n'); time.sleep(1); b.show('line mode'); time.sleep(4); say('window ends with the server', b.alive()); b.close()
        say([w.Name for w in U.GetRootControl().GetChildren()]); say(a.ctl(op='list')); a.close()
    for f in (ctrl_c_by_hand, linux_telnet, refused): case(f)

def ask_part():
    AN = 'Host *\n    StrictHostKeyChecking accept-new\n'
    os.makedirs(HOME + r'\dl', exist_ok=True)
    def forget():
        if os.path.exists(KNOWN): os.remove(KNOWN)
    def known(): return open(KNOWN).read()[:300] if os.path.exists(KNOWN) else 'none'
    def scan(pid):
        k = C.WinDLL('kernel32', use_last_error=True); k.OpenProcess.restype = W.HANDLE
        class MBI(C.Structure): _fields_ = [('b', C.c_void_p), ('ab', C.c_void_p), ('ap', W.DWORD), ('pi', W.DWORD), ('n', C.c_size_t), ('state', W.DWORD), ('prot', W.DWORD), ('type', W.DWORD)]
        h = W.HANDLE(k.OpenProcess(0x410, False, pid)); at = 0; hits = [0, 0]; size = 0; m = MBI()
        while k.VirtualQueryEx(h, C.c_void_p(at), C.byref(m), C.sizeof(m)):
            if m.state == 0x1000 and m.prot & 0xee and not m.prot & 0x100:
                buf = C.create_string_buffer(m.n); got = C.c_size_t()
                if k.ReadProcessMemory(h, C.c_void_p(at), buf, C.c_size_t(m.n), C.byref(got)):
                    size += got.value; hits[0] += buf.raw.count(LINPASS.encode()); hits[1] += buf.raw.count(LINPASS.encode('utf-16le'))
            at += m.n
        return f'copies utf8/utf16 {hits} in {size >> 20} MB'
    def listing(a): return a.wait(r'plain\.txt', 25)
    def sftp(a, h='lin'): a.menu('sftp'); typ(h); chord('enter')
    def password_sftp():
        ssh_config(key=False); forget(); a = App(argv=['-d', HOME + r'\dl']); say('before', scan(a.pid))
        sftp(a); a.wait('trust'); a.show('new server card'); a.shot('newhost', 800); time.sleep(1)
        chord('enter'); a.wait('Password for'); a.show('password card'); say('known_hosts', known())
        time.sleep(1); typ('wrong'); a.shot('typed', 800); typ('\n'); time.sleep(2); a.wait('Password for'); a.show('after a wrong one')
        time.sleep(1); typ(LINPASS); a.show('typed, nothing read out'); say('on screen:', LINPASS in a.snap()); typ('\n'); listing(a); a.show('listing')
        say('command lines hold it:', LINPASS in subprocess.run(['powershell', '-c', '(Get-CimInstance Win32_Process).CommandLine'], capture_output=True, text=True).stdout)
        say('while the browser is open', scan(a.pid))
        typ('two'); chord('enter'); a.wait(r'my file'); a.show('next folder, no question'); typ('my file'); chord('enter'); time.sleep(5); a.show('download'); say(os.listdir(HOME + r'\dl'))
        chord('esc'); chord('esc'); time.sleep(1.5); say('after Esc', scan(a.pid))
        sftp(a); a.wait('Password for'); a.show('a new browser asks again'); time.sleep(1); chord('esc'); time.sleep(2); a.show('Esc: no error, nothing open'); a.close()
        hits = []
        for d in (HOME + r'\.bayan', HOME + r'\AppData\Local\Temp', HOME + r'\AppData\Local\Bayan'):
            for r, _, fs in os.walk(d):
                for f in fs:
                    try: hits += [f] if LINPASS.encode() in open(os.path.join(r, f), 'rb').read() else []
                    except OSError: pass
        say('files that hold it', hits)
    def refuse_new_server():
        ssh_config(key=False); forget(); a = App(); sftp(a); a.wait('trust'); time.sleep(1); chord('esc'); time.sleep(3); a.show('refused'); say('known_hosts', known())
        r = [p for p in subprocess.run('tasklist', capture_output=True, text=True).stdout.splitlines() if re.search('sftp|ssh.exe', p)]; say('left running', r); a.close()
    def slow_and_pasted():
        ssh_config(key=False, extra=AN); a = App(); sftp(a); a.wait('Password for'); time.sleep(40); say('still asking after 40 s', 'Password for' in a.snap())
        subprocess.run(['powershell', '-c', f"Set-Clipboard '{LINPASS}'"]); chord('ctrl+v'); chord('enter'); listing(a); a.show('pasted'); subprocess.run(['powershell', '-c', "Set-Clipboard 'x'"]); a.close()
    def changed_key():
        ssh_config(key=False); k2 = r'C:\bt\k3'; subprocess.run([r'C:\Windows\System32\OpenSSH\ssh-keygen.exe', '-q', '-t', 'ed25519', '-N', '', '-f', k2])
        open(KNOWN, 'w').write('[127.0.0.1]:2200 ' + ' '.join(open(k2 + '.pub').read().split()[:2]) + '\n'); before = known()
        a = App({'ssh_forwards': [{'host': 'lin', 'target_host': '127.0.0.1', 'target_port': 8011, 'listen_port': 9001}]}); sftp(a); time.sleep(5); a.show('changed key, sftp'); a.shot('changed', 800)
        r = W.RECT(); u32.GetWindowRect(a.h, C.byref(r)); say('trust offered:', 'trust' in a.snap()); chord('esc'); chord('esc'); chord('esc')
        a.menu('forward'); typ('9001'); chord('enter'); time.sleep(5); a.show('changed key, forward'); say('trust offered:', 'trust' in a.snap(), 'file untouched:', known() == before); a.close(); forget()
    def password_forward():
        import urllib.request
        subprocess.run(['wsl', '-d', 'lin', '--', 'bash', '-c', 'cd /home/lin; (setsid python3 -m http.server 8011 --bind 127.0.0.1 >/dev/null 2>&1 &); sleep 1'], capture_output=True)
        def get(p):
            try: return urllib.request.build_opener(urllib.request.ProxyHandler({})).open(f'http://127.0.0.1:{p}/plain.txt', timeout=5).read()
            except Exception as e: return repr(e)
        ssh_config(key=False, extra=AN); f = lambda p, **k: {'host': 'lin', 'target_host': '127.0.0.1', 'target_port': 8011, 'listen_port': p, **k}
        a = App({'ssh_forwards': [f(9001, auto_start=True), f(9002, auto_start=True)]}); a.wait('Password for'); a.show('auto start asks'); time.sleep(1)
        typ(LINPASS + '\n'); time.sleep(1.5); a.show('second forward asks'); chord('esc'); time.sleep(3); a.show('after both'); say('one runs, one was refused', get(9001), get(9002)); say(scan(a.pid))
        a.menu('forward'); a.show('menu'); a.close()
    def click_and_shell():
        ssh_config(key=False, extra=AN); u32.GetForegroundWindow.restype = W.HWND
        def click(x, y): u32.SetCursorPos(x, y); time.sleep(.1); u32.mouse_event(2, 0, 0, 0, 0); u32.mouse_event(4, 0, 0, 0, 0); time.sleep(.5)
        for where in ('inside', 'low', 'inside'):
            a = App(); sftp(a); a.wait('Password for'); time.sleep(1); r = W.RECT(); u32.GetWindowRect(a.h, C.byref(r))
            y = r.top + 330 if where == 'inside' else r.bottom - 40
            say(where, (r.left, r.top, r.right, r.bottom), 'screen', u32.GetSystemMetrics(1)); click(r.left + 40, y)
            say('Bayan in front after the click:', u32.GetForegroundWindow() == a.h, '| card still up:', 'Password for' in a.snap()); a.focus()
            typ(LINPASS); a.shot('dots_' + where, 500); typ('\n'); say('listed', a.wait(r'plain\.txt', 15)); click(r.left + 40, y if where == 'inside' else r.top + 330); time.sleep(1); say('closed by a click beside it', 'plain.txt' not in a.snap(), scan(a.pid)); a.close()
    def failed(): return subprocess.run(['wsl', '-d', 'lin', '-u', 'root', '--', 'bash', '-c', 'grep -c "Failed password" /tmp/sshd.log'], capture_output=True, text=True).stdout.strip()
    def esc_sends_nothing():
        ssh_config(key=False, extra=AN); a = App({'ssh_forwards': [{'host': 'lin', 'target_host': '127.0.0.1', 'target_port': 8011, 'listen_port': 9001}]}); n = failed()
        sftp(a); a.wait('Password for'); time.sleep(1); t = time.time(); chord('esc')
        while 'Command palette' in a.snap() and time.time() - t < 20: time.sleep(.2)
        a.show('after Esc'); say('list closed after', round(time.time() - t, 1), 's'); time.sleep(4)
        a.menu('forward'); typ('9001'); chord('enter'); a.wait('Password for'); time.sleep(1); chord('esc'); time.sleep(5); a.show('forward refused')
        say('failed logins before and after', n, failed(), subprocess.run('tasklist | findstr /i "ssh.exe sftp.exe"', shell=True, capture_output=True, text=True).stdout); a.close()
    def closed_while_connecting():
        a = App(); sftp(a); chord('esc'); time.sleep(6); a.show('Esc before the question: no card'); a.close()
    def forbidden_folder():
        a = App(); sftp(a); a.wait('Password for'); time.sleep(1); typ(LINPASS + '\n'); listing(a); typ('locked'); chord('enter'); a.wait('failed'); a.show('forbidden'); a.shot('forbidden', 700); chord('enter'); time.sleep(1)
        typ('two'); chord('enter'); a.wait('my file'); a.show('next folder after it: no question'); a.close()
    def slow_jump_host():
        ssh_config(key=False, extra='Host far\n    HostName 127.0.0.1\n    Port 2200\n    User lin\n    ProxyJump lin\n' + AN)
        a = App(); a.menu('sftp'); typ('far'); chord('enter'); a.wait('Password for'); a.show('jump host asks'); time.sleep(25); say('still up', 'Password for' in a.snap()); typ(LINPASS + '\n'); time.sleep(3); a.wait('Password for'); a.show('the far one asks'); time.sleep(1); typ(LINPASS + '\n'); listing(a); a.show('listing behind a jump host'); a.close()
    def windows_server():
        ssh_config(key=False, extra=AN); a = App(argv=['-d', HOME + r'\dl']); sftp(a, 'win'); a.wait('Password for'); a.show('win'); time.sleep(1); typ(USERS['srv'] + '\n'); time.sleep(5); a.show('win listing'); a.close()
    def keys_still_work():
        ssh_config(extra=AN); a = App(); sftp(a); listing(a); a.show('key: no question'); chord('esc'); a.menu('sftp'); typ('win'); chord('enter'); time.sleep(5); a.show('win by key'); a.close()
    def win_key_tab():
        a = App(); ssh_config(extra=AN); a.menu('win'); time.sleep(5); a.show('win shell by key'); typ('echo مرحبا & whoami\ndir\n'); time.sleep(2); a.show('win dir'); typ('exit\n'); time.sleep(3); a.show('after exit'); a.close()
    def lin(c): return subprocess.run(['wsl', '-d', 'lin', '-u', 'root', '--', 'bash', '-c', c], capture_output=True).stdout.decode('utf-8', 'replace').strip()
    def port_and_names():
        import threading
        ssh_config(key=False, extra=AN); dl = HOME + r'\dl2'; os.makedirs(dl, exist_ok=True); os.makedirs(HOME + r'\up', exist_ok=True)
        lin('cd /home/lin; ln -sfn plain.txt linkfile'); before = lin('cat /home/lin/plain.txt')
        a = App({'ssh_hosts': ['lin@127.0.0.1:2200']}, argv=['-d', dl]); a.menu('sftp'); typ('127.0.0.1:2200'); a.show('saved host with a port'); chord('enter'); a.wait('Password for')
        if 'Password for' not in a.snap(): a.close(); return
        time.sleep(1); typ(LINPASS + '\n'); say('listed', listing(a))
        for n in ('linkfile', 'PLAIN.txt'):
            f = HOME + '\\up\\' + n; open(f, 'w').write('MINE'); typ('upload'); chord('enter'); time.sleep(.5); typ(f); chord('enter'); time.sleep(6)
        a.show('after two uploads'); say('plain.txt before/after', before, '/', lin('cat /home/lin/plain.txt')); say(lin('ls -l /home/lin'))
        def race():
            for _ in range(3000):
                if os.path.exists(dl + r'\big.bin.part'): time.sleep(.2); open(dl + r'\big.bin', 'w').write('USER'); say('put a file there during the download, part is', os.path.getsize(dl + r'\big.bin.part')); return
                time.sleep(.01)
        t = threading.Thread(target=race); t.start(); typ('big.bin'); chord('enter'); t.join(); time.sleep(25)
        a.show('after the download'); say([(f, os.path.getsize(dl + '\\' + f)) for f in os.listdir(dl)], open(dl + r'\big.bin', 'rb').read(10)); a.close()
    for f in (port_and_names,): case(f)

def extra_part():
    ssh_config(extra='Host *\n    StrictHostKeyChecking accept-new\n')
    B = os.path.join(HOME, '.bayan')
    def docs(a): return [v for t, n, v in a.nodes() if t == 'Document']
    def broadcast():
        a = App(); say(a.ctl(op='split', tab=0, pane=0)); time.sleep(2); a.run('all panes'); a.show('palette'); chord('enter'); time.sleep(.5)
        typ('echo BOTH\n'); time.sleep(1.5); a.show('two panes'); say('panes with output', sum('\nBOTH' in d.replace('\r', '') for d in docs(a)))
        a.run('all panes'); chord('enter'); typ('echo ONE\n'); time.sleep(1); say('after off', sum('\nONE' in d.replace('\r', '') for d in docs(a))); a.close()
    def images():
        import zlib, struct
        from PIL import Image, ImageGrab
        im = Image.new('RGB', (120, 60), (255, 0, 255)); b = io.BytesIO(); im.save(b, 'PNG'); png = base64.b64encode(b.getvalue()).decode()
        rng = os.urandom(200 * 200 * 3); im2 = Image.frombytes('RGB', (200, 200), rng); im2.paste((255, 0, 255), (0, 0, 120, 60)); b = io.BytesIO(); im2.save(b, 'PNG'); big = base64.b64encode(b.getvalue()).decode()
        raw = base64.b64encode(bytes((255, 0, 255)) * 7200).decode(); ch = [raw[i:i + 4096] for i in range(0, len(raw), 4096)]
        kit = ''.join(f"\x1b_G{'a=T,f=24,s=120,v=60,' if i == 0 else ''}m={int(i < len(ch) - 1)};{c}\x1b\\" for i, c in enumerate(ch))
        f = {'iterm': f'\x1b]1337;File=inline=1;size={len(png)}:{png}\x07', 'itermbig': f'\x1b]1337;File=inline=1:{big}\x07', 'kitty': kit, 'sixel': '\x1bPq#1;2;100;0;100' + '-'.join(['#1!120~'] * 10) + '\x1b\\'}
        for n, d in f.items():
            open(rf'C:\bt\{n}.img', 'w', newline='').write('\r\nBEFORE\r\n' + d + '\r\n' * 5 + 'AFTER\r\n')
        subprocess.run(['wsl', '-d', 'lin', '-u', 'root', '--', 'bash', '-c', 'cp /mnt/c/bt/*.img /home/lin/; chmod a+r /home/lin/*.img'])
        def pink():
            r = W.RECT(); a.focus(); u32.GetWindowRect(a.h, C.byref(r)); g = ImageGrab.grab().crop((max(r.left, 0), max(r.top, 0), r.right, r.bottom)); g = g.convert('RGB')
            return sum(1 for p in g.getdata() if p[0] > 235 and p[1] < 20 and p[2] > 235)
        for where in ('cmd', 'ssh'):
            for n in f:
                a = App()
                if where == 'ssh': a.menu('lin'); a.wait('lin@')
                typ(('type C:\\bt\\' if where == 'cmd' else 'cat ') + n + '.img\n'); time.sleep(3); say(where, n, 'bytes', len(f[n]), 'pink pixels', pink(), 'of 7200'); say(a.snap()[-400:]); a.close()
    def plugins():
        os.makedirs(B + r'\plugins', exist_ok=True); os.makedirs(B + r'\lua', exist_ok=True)
        json.dump({'name': 'mine', 'actions': [{'label': 'Say plugin', 'send': 'echo PLUGIN-OK\r'}]}, open(B + r'\plugins\mine.json', 'w'))
        open(B + r'\plugins\bad.json', 'w').write('{oops')
        open(B + r'\lua\hello.lua', 'w', encoding='utf-8').write('bayan.bind("ctrl+shift+f8", function() bayan.send("echo LUA-مرحبا\\r") end)\nbayan.on("tab-opened", function() end)\n')
        open(B + r'\config.lua', 'w').write('config.font_size = 18\nreturn config\n')
        a = App({'lua_plugins_dir': 'lua', 'lua_plugins': [{'name': 'hello', 'spawn': False}]}); a.show('start: cards'); chord('enter'); time.sleep(1); a.show('card 2'); chord('enter'); time.sleep(1); a.show('after cards')
        a.run('say plugin'); a.show('palette'); chord('enter'); time.sleep(.5); a.show('plugin card'); chord('enter'); time.sleep(1); a.show('plugin ran')
        chord('ctrl+shift+f8'); time.sleep(1); a.show('lua card'); chord('enter'); time.sleep(1); a.show('lua ran'); a.close()
        for n in ('plugins.log', 'lua.log'): say(n, open(B + '\\' + n, encoding='utf-8').read()[-500:] if os.path.exists(B + '\\' + n) else 'none')
        os.remove(B + r'\config.lua')
    def export():
        a = App(); typ('echo مرحبا بالعالم\nfor /l %i in (1,1,300) do @echo line %i\n'); time.sleep(3)
        for q in ('export pane', 'export history'):
            a.run(q); a.show(q); chord('enter'); time.sleep(2); a.show('exported')
        d = B + r'\exports'
        for f in sorted(os.listdir(d)) if os.path.isdir(d) else []:
            t = open(d + '\\' + f, encoding='utf-8').read(); say(f, len(t.splitlines()), 'lines, missing', [i for i in range(1, 301) if f'line {i}\n' not in t.replace('\r', '') + '\n'][:5]); say(t[:400])
        a.close()
    def detach():
        c = {'mux': {'enabled': True}}
        a = App(c); a.menu('lin'); a.wait('lin@'); typ('echo KEEP-مرحبا; for i in $(seq 200); do sleep 1; echo tick $i; done\n'); time.sleep(3); a.show('in mux'); a.run('detach'); a.show('palette'); chord('enter'); time.sleep(1.5); a.show('detached')
        a.run('reconnect'); chord('enter'); time.sleep(1); a.show('list'); chord('enter'); time.sleep(2); a.show('reattached'); time.sleep(.3); chord('ctrl+c'); typ('stty size; echo ALIVE\n'); time.sleep(1.5); a.show('typed after reattach')
        a.run('detach'); chord('enter'); time.sleep(1); a.close(); say(subprocess.run('tasklist /fi "imagename eq bayan.exe"', capture_output=True, text=True).stdout)
        a = App(c); a.run('reconnect'); chord('enter'); time.sleep(1); a.show('new window: list'); chord('enter'); time.sleep(2); a.show('new window: reattached'); a.shot('mux')
        a.run('detach'); chord('enter'); time.sleep(1); a.run('reconnect'); chord('enter'); time.sleep(1); a.show('rows'); typ('end s'); a.show('end row'); chord('enter'); time.sleep(1); a.run('reconnect'); chord('enter'); time.sleep(1); a.show('after kill'); a.close()
        say(subprocess.run('tasklist /fi "imagename eq bayan.exe"', capture_output=True, text=True).stdout)
    for f in (broadcast, images, plugins, export, detach): case(f)

{'extra': extra_part, 'ssh': ssh_part, 'files': files_part, 'remote': remote_part, 'telnet': telnet_part, 'ask': ask_part}[part]()
