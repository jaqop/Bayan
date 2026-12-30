# Runs as the ordinary user: starts what it is told, answers on localhost.
import json, os, socket, subprocess, sys
import ctypes
kids = {}
ctypes.windll.kernel32.SetConsoleCtrlHandler(None, False)
s = socket.create_server(('127.0.0.1', 47811))
while True:
    c, _ = s.accept()
    try:
        q = json.loads(c.makefile('r', encoding='utf-8').readline())
        env = {**os.environ, **q.get('env', {})}
        if q['op'] == 'spawn':
            p = subprocess.Popen(q['argv'], env=env, cwd=q.get('cwd') or os.environ['USERPROFILE'])
            kids[p.pid] = p; r = {'pid': p.pid}
        elif q['op'] == 'poll':
            r = {'code': kids[q['pid']].poll()}
        elif q['op'] == 'kill':
            kids[q['pid']].kill(); r = {}
        elif q['op'] == 'run':
            try:
                p = subprocess.run(q['argv'], env=env, capture_output=True, timeout=q.get('t', 60), input=b'')
                r = {'code': p.returncode, 'out': p.stdout.decode('utf-8', 'replace'), 'err': p.stderr.decode('utf-8', 'replace')}
            except subprocess.TimeoutExpired:
                r = {'code': 'timeout', 'out': '', 'err': ''}
        elif q['op'] == 'home':
            r = {'home': os.environ['USERPROFILE']}
    except Exception as e:
        r = {'error': repr(e)}
    c.sendall((json.dumps(r) + '\n').encode()); c.close()
