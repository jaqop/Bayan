# Plays the model for Claude Code: writes one file, then answers. No network, no account.
import http.server, json
LOG = r'C:\bt\mock.txt'
NEW = '/// What a coupon takes off, never more than the price.\npub fn off(price: u32, coupon: u32) -> u32 {\n    coupon.min(price)\n}\n'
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
        names = [t.get('name') for t in q.get('tools', [])]; said = []; done = False
        for m in q.get('messages', []):
            c = m['content']
            for x in [{'type': 'text', 'text': c}] if isinstance(c, str) else c:
                if x.get('type') == 'tool_result': done = True
                if m['role'] == 'user' and x.get('type') == 'text' and '<system-reminder>' not in x['text']: said.append(x['text'])
        open(LOG, 'a', encoding='utf-8').write(json.dumps({'tools': len(names), 'said': said}, ensure_ascii=False) + '\n')
        call = {'file_path': r'C:\Projects\shop\src\discount.rs', 'content': NEW} if 'Write' in names and not done else None
        text = 'أضفت حساب الخصم في src/discount.rs ولا ينزل السعر عن صفر.' if names else 'Shop'
        block = {'type': 'tool_use', 'id': 'toolu_1', 'name': 'Write', 'input': {}} if call else {'type': 'text', 'text': ''}
        ev = [('message_start', {'message': {'id': 'msg_1', 'type': 'message', 'role': 'assistant', 'model': q.get('model', 'm'), 'content': [], 'stop_reason': None, 'stop_sequence': None, 'usage': {'input_tokens': 1, 'output_tokens': 1}}}),
            ('content_block_start', {'index': 0, 'content_block': block}),
            ('content_block_delta', {'index': 0, 'delta': {'type': 'input_json_delta', 'partial_json': json.dumps(call)} if call else {'type': 'text_delta', 'text': text}}),
            ('content_block_stop', {'index': 0}), ('message_delta', {'delta': {'stop_reason': 'tool_use' if call else 'end_turn', 'stop_sequence': None}, 'usage': {'output_tokens': 5}}), ('message_stop', {})]
        if q.get('stream'): s.out(''.join(f'event: {n}\ndata: {json.dumps({"type": n, **d})}\n\n' for n, d in ev).encode(), 'text/event-stream')
        else: s.out(json.dumps({**ev[0][1]['message'], 'content': [{'type': 'text', 'text': text}], 'stop_reason': 'end_turn'}).encode(), 'application/json')
http.server.ThreadingHTTPServer(('127.0.0.1', 8899), H).serve_forever()
