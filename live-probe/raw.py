# A bare MCP client run inside a tab. raw.py <log> <modern|legacy> <steps as JSON>; $0, $1 are the tabs opened.
import json, subprocess, sys, time
log = open(sys.argv[1], 'w', encoding='utf-8'); modern = sys.argv[2] == 'modern'
p = subprocess.Popen([r'C:\bt\app\bayan.exe', '--mcp'], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
n = 0
def ask(method, params):
    global n; n += 1
    if modern: params = {**params, '_meta': {'io.modelcontextprotocol/protocolVersion': '2026-07-28', 'io.modelcontextprotocol/clientInfo': {'name': 'raw-modern', 'version': '1'}, 'io.modelcontextprotocol/clientCapabilities': {}}}
    p.stdin.write((json.dumps({'jsonrpc': '2.0', 'id': n, 'method': method, 'params': params}) + '\n').encode()); p.stdin.flush()
    return json.loads(p.stdout.readline())
def say(*a): print(*a, file=log, flush=True)
if modern: say(json.dumps(ask('server/discover', {})['result'])[:300])
else:
    say(json.dumps(ask('initialize', {'protocolVersion': '2025-11-25', 'capabilities': {}, 'clientInfo': {'name': 'raw client', 'version': '1'}}))[:200]); p.stdin.write(b'{"jsonrpc":"2.0","method":"notifications/initialized"}\n'); p.stdin.flush()
say('tools', [t['name'] for t in ask('tools/list', {})['result']['tools']])
tabs = []
for tool, args in json.loads(open(sys.argv[3], encoding='utf-8').read()):
    if isinstance(args.get('tab'), str): args['tab'] = tabs[int(args['tab'][1:])] if tabs else 0
    t = time.time(); r = ask('tools/call', {'name': tool, 'arguments': args}); r = r.get('result') or r
    text = r['content'][0]['text'] if 'content' in r else str(r)
    if tool == 'open_tab' and not r.get('isError'): tabs.append(json.loads(text)['tab'])
    say(f'-- {tool} {json.dumps(args, ensure_ascii=False)} error={r.get("isError")} {time.time()-t:.1f}s\n{text}')
p.stdin.close(); say('exit', p.wait(10)); say('END')
