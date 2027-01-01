# Plays the model for Claude Code: a fixed list of tool calls, one a turn. No network, no account.
import http.server, json, re, sys, time
LOG = r'C:\bt\mock.txt'
T = 'mcp__bayan__'
def log(*a): open(LOG, 'a', encoding='utf-8').write(' '.join(map(str, a)) + '\n')
def steps(tabs):
    a = tabs[0] if tabs else 0; b = tabs[1] if len(tabs) > 1 else 0
    return [('open_tab', {}), ('run_command', {'tab': a, 'command': 'echo FROM-AGENT مرحبا'}), ('run_command', {'tab': a, 'command': 'cd'}),
        ('run_command', {'tab': a, 'command': 'dir C:\\nope-nope'}), ('open_tab', {'folder': 'C:\\Windows\\Fonts'}),
        ('run_command', {'tab': b, 'command': 'ping -n 40 127.0.0.1', 'wait_seconds': 3}), ('run_command', {'tab': b, 'command': 'echo no'}),
        ('send_key', {'tab': b, 'key': 'ctrl+c'}), ('read_tab', {'tab': b, 'wait_seconds': 5, 'lines': 5}),
        ('run_command', {'tab': b, 'command': 'cmd /c "set /p X=Name? & call echo got-%X%"', 'wait_seconds': 2}), ('send_text', {'tab': b, 'text': 'Ali', 'enter': True}), ('run_command', {'tab': b, 'command': 'echo AFTER'}), ('read_tab', {'tab': b, 'wait_seconds': 3, 'lines': 6}),
        ('read_tab', {'tab': 0}), ('run_command', {'tab': 0, 'command': 'echo INTRUDER'}), ('send_text', {'tab': b, 'text': 'a\nb'}), ('open_tab', {'folder': '\\\\127.0.0.1\\c$'}),
        ('list_tabs', {}), ('close_tab', {'tab': b}), ('read_tab', {'tab': b}), ('list_tabs', {})]
class H(http.server.BaseHTTPRequestHandler):
    def log_message(s, *a): pass
    def do_GET(s): s.out(b'{}', 'application/json')
    def do_HEAD(s): s.out(b'', 'application/json')
    def out(s, b, t):
        s.send_response(200); s.send_header('content-type', t); s.send_header('content-length', str(len(b))); s.end_headers(); s.wfile.write(b)
    def do_POST(s):
        q = json.loads(s.rfile.read(int(s.headers.get('content-length', 0))) or b'{}')
        if 'count_tokens' in s.path: return s.out(b'{"input_tokens":10}', 'application/json')
        if '/v1/messages' not in s.path: return s.out(b'{}', 'application/json')
        names = [t.get('name') for t in q.get('tools', [])]
        mine = [n for n in names if n and n.startswith(T)]
        res = []; found = []
        for m in q.get('messages', []):
            if isinstance(m['content'], list):
                for c in m['content']:
                    if c.get('type') == 'tool_result':
                        x = c['content']; (found if c['tool_use_id'].startswith('toolu_s') else res).append((c.get('is_error', False), x if isinstance(x, str) else ''.join(y.get('text') or json.dumps(y) for y in x)))
        tabs = [json.loads(x)['tab'] for e, x in res if not e and re.fullmatch(r'\{"tab":\d+\}', x)]
        plan = steps(tabs)
        if res and mine: log(f'-- {len(res)} {plan[len(res)-1] if len(res) <= len(plan) else ""} error={res[-1][0]}\n{res[-1][1]}')
        call = None
        if mine and len(res) < len(plan) and not (res and 'did not allow' in res[-1][1]): call = plan[len(res)]
        elif names and not mine: log('no bayan tools among', len(names), [n for n in names if 'earch' in n])
        # Claude Code keeps MCP tools back until they are searched for
        name = T + call[0] if call else ''
        if not mine and 'ToolSearch' in names and len(found) < 4:
            if found: log('found', found[-1])
            call = ('', {'query': 'select:' + ','.join(T + n for n in ('open_tab', 'run_command', 'read_tab', 'send_text', 'send_key', 'list_tabs', 'close_tab')), 'max_results': 10}); name = 'ToolSearch'; time.sleep(1)
        block = {'type': 'tool_use', 'id': f'toolu_s{len(found)}' if name == 'ToolSearch' else f'toolu_{len(res):04}', 'name': name, 'input': {}} if call else {'type': 'text', 'text': ''}
        ev = [('message_start', {'message': {'id': 'msg_1', 'type': 'message', 'role': 'assistant', 'model': q.get('model', 'm'), 'content': [], 'stop_reason': None, 'stop_sequence': None, 'usage': {'input_tokens': 1, 'output_tokens': 1}}}),
            ('content_block_start', {'index': 0, 'content_block': block}),
            ('content_block_delta', {'index': 0, 'delta': {'type': 'input_json_delta', 'partial_json': json.dumps(call[1])} if call else {'type': 'text_delta', 'text': 'ALL-DONE'}}),
            ('content_block_stop', {'index': 0}), ('message_delta', {'delta': {'stop_reason': 'tool_use' if call else 'end_turn', 'stop_sequence': None}, 'usage': {'output_tokens': 5}}), ('message_stop', {})]
        if q.get('stream'): s.out(''.join(f'event: {n}\ndata: {json.dumps({"type": n, **d})}\n\n' for n, d in ev).encode(), 'text/event-stream')
        else:
            c = {**block, 'input': call[1]} if call else {'type': 'text', 'text': 'ALL-DONE'}
            s.out(json.dumps({**ev[0][1]['message'], 'content': [c], 'stop_reason': 'tool_use' if call else 'end_turn'}).encode(), 'application/json')
http.server.ThreadingHTTPServer(('127.0.0.1', 8899), H).serve_forever()
