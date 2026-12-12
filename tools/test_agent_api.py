#!/usr/bin/env python3
"""End-to-end live agent API checks against a local fixture; never uses a user profile."""
import argparse
import base64
import http.server
import json
import os
from pathlib import Path
import queue
import secrets
import statistics
import subprocess
import tempfile
import threading
import time
import urllib.error
import urllib.request

TEXT_TYPES = dict(text="Alex Morgan", search="search phrase", email="alex@example.com",
                 url="https://example.com", tel="312-555-0142", password="demo-password",
                 number="42", range="65", date="1990-06-15", month="1990-06", week="1990-W24",
                 time="14:30", **{"datetime-local":"1990-06-15T14:30", "color":"#12ab34"})
HTML = """<!doctype html><meta charset=utf-8><title>Agent controls fixture</title>
<style>body{font:16px sans-serif;margin:24px}label{display:inline-block;margin:8px;width:270px}input,select{max-width:160px}
#visual{display:block;background:#0b9c46;width:180px;height:70px;color:white}#spacer{height:1500px}</style>
<h1>Agent controls fixture</h1><form action=/submitted method=post>
""" + "".join(f'<label>{kind}<input id="{kind}" name="{kind}" type="{kind}"></label>' for kind in TEXT_TYPES) + """
<label>Notes<textarea id=notes name=notes></textarea></label>
<label>Month<select id=month_select name=month_select><option value=0>Month</option><option value=6>June</option><option disabled value=7>Disabled July</option></select></label>
<label>Days<select id=multiple multiple><option value=a>Alpha</option><option value=b>Beta</option><option value=c>Gamma</option></select></label>
<label>Checkbox<input id=check type=checkbox name=check></label>
<label>Radio A<input id=radio_a type=radio name=choice value=a></label>
<label>Radio B<input id=radio_b type=radio name=choice value=b></label>
<label>Upload<input id=upload type=file multiple name=upload></label>
<input id=hidden type=hidden name=hidden value=preserved>
<input id=disabled disabled value=unchanged><input id=readonly readonly value=unchanged>
<div id=editable contenteditable=true role=textbox aria-label="Editable message">Before</div>
<button id=submit type=submit>Send form</button><button id=reset type=reset>Reset</button>
<button id=button type=button onclick="document.getElementById('result').textContent='Button clicked'">Action button</button></form>
<div id=result>Waiting for actions</div>
<a id=visual href=/next><img alt="Clickable image" width=40 height=40 src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='40' height='40'%3E%3Crect width='40' height='40' fill='white'/%3E%3C/svg%3E">Visual link</a>
<div id=custom role=button tabindex=0 onclick="document.getElementById('result').textContent='Custom clicked'">Custom clickable div</div>
<div id=shadow></div><iframe src=/frame title="Same-origin frame"></iframe>
<div id=spacer></div><p id=bottom>Distinctive bottom search phrase</p>
<script>document.getElementById('shadow').attachShadow({mode:'open'}).innerHTML='<label>Shadow value<input name="shadow_text"></label>';</script>
"""

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary',default='target/release/cyberdog')
    parser.add_argument('--visible',action='store_true')
    parser.add_argument('--screenshot',default='/tmp/cyberdog-agent-fixture.png')
    args=parser.parse_args()
    submissions=[]
    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self,*_): pass
        def do_GET(self):
            if self.path.startswith('/frame'): body='<label>Frame value<input name="frame_text"></label>'
            elif self.path.startswith('/next'): body='<title>Next page</title><h1>Navigation succeeded</h1>'
            else: body=HTML
            payload=body.encode()
            self.send_response(200);self.send_header('Content-Type','text/html; charset=utf-8');self.send_header('Content-Length',str(len(payload)));self.end_headers();self.wfile.write(payload)
        def do_POST(self):
            submissions.append(self.rfile.read(int(self.headers.get('Content-Length',0))))
            self.send_response(200);self.end_headers();self.wfile.write(b'<h1>Submitted</h1>')
    server=http.server.ThreadingHTTPServer(('127.0.0.1',0),Handler)
    threading.Thread(target=server.serve_forever,daemon=True).start()
    fixture=f'http://127.0.0.1:{server.server_port}/fixture'
    token=secrets.token_hex(32)
    with tempfile.TemporaryDirectory(prefix='cyberdog-agent-test-') as temporary:
        log_path=Path('/tmp/cyberdog-agent-e2e.log')
        profile=Path(temporary)/'profile'
        command=[str(Path(args.binary).resolve()),'--profile',str(profile),'--port','0',fixture]
        if not args.visible:command.insert(1,'--headless')
        process=subprocess.Popen(command,env=dict(os.environ,CYBERDOG_TOKEN=token,CYBERDOG_ACTIVITY_DIR=str(Path(temporary)/'activity')),stdout=subprocess.DEVNULL,stderr=subprocess.PIPE,text=True)
        lines=queue.Queue()
        def logs():
            with log_path.open('w') as out:
                for line in process.stderr:out.write(line);out.flush();lines.put(line)
        threading.Thread(target=logs,daemon=True).start()
        base=None
        timings={}
        def api(path,data=None):
            start=time.perf_counter()
            request=urllib.request.Request(base+path,headers={'Authorization':'Bearer '+token,'Content-Type':'application/json'},data=None if data is None else json.dumps(data).encode())
            try:
                with urllib.request.urlopen(request,timeout=25) as response:
                    body=response.read()
                    timings.setdefault(path,[]).append((time.perf_counter()-start)*1000)
                    return json.loads(body) if response.headers.get_content_type()=='application/json' else (body,response.headers)
            except urllib.error.HTTPError as error:
                raise RuntimeError(f'{path}: {error.code}: {error.read().decode()}') from None
        def observe(screenshot=False):
            deadline=time.monotonic()+30
            while True:
                try:return api('/observe'+('?screenshot=true' if screenshot else ''))
                except RuntimeError as e:
                    if time.monotonic()>deadline:raise
                    time.sleep(.1)
        def element(obs,name):
            # IDs in API are opaque; use the name or inferred label to locate fields.
            for e in obs['elements']:
                if e.get('name')==name or e.get('label')==name or e.get('dom_id')==name:return e
            raise AssertionError(f'Missing {name}: '+str([(e['label'],e['name']) for e in obs['elements']]))
        def perform(action,name=None,**fields):
            obs=observe();data=dict(action=action,snapshot_id=obs['snapshot_id'],**fields)
            if name is not None:data['element_id']=element(obs,name)['id']
            return api('/actions',data)
        try:
            deadline=time.monotonic()+30
            while base is None:
                assert process.poll() is None,'Browser exited: '+log_path.read_text()
                assert time.monotonic()<deadline,'No API startup announcement'
                try:line=lines.get(timeout=.1)
                except queue.Empty:continue
                if 'CyberDog API at ' in line:base=line.split('CyberDog API at ',1)[1].strip()
            first=observe(True)
            assert first['headless']==(not args.visible),first
            assert first['title']=='Agent controls fixture',first['title']
            assert len(first['elements'])>20
            png=base64.b64decode(first['screenshot']['base64']);assert png.startswith(b'\x89PNG\r\n\x1a\n')
            assert int.from_bytes(png[16:20],'big')==first['viewport']['image_width']
            assert int.from_bytes(png[20:24],'big')==first['viewport']['image_height']
            Path(args.screenshot).write_bytes(png)
            print('PASS live snapshot and screenshot',first['viewport'],flush=True)
            api('/forms/fill',dict(generation=first['generation'],selector='input[name=text]',text='Native typed sample'))
            assert element(observe(),'text')['value']=='Native typed sample'
            print('PASS native typing in renderer mode',flush=True)
            for kind,value in TEXT_TYPES.items():
                result=perform('set',kind,value=value)
                if kind=='password':assert result['state']['value_redacted'] and result['state']['value'] is None
                else:assert result['state']['value']==value,(kind,result)
            assert perform('set','notes',value='First line\nSecond line')['state']['value']=='First line\nSecond line'
            assert perform('set','month_select',value='6')['state']['value']=='6'
            assert [o['value'] for o in perform('set','multiple',values=['a','c'])['state']['options'] if o['selected']]==['a','c']
            assert perform('set','check',checked=True)['state']['checked']
            perform('set','radio_a',checked=True);perform('set','radio_b',checked=True)
            assert not element(observe(),'radio_a')['checked']
            perform('set','Editable message',value='Editable sample')
            print('PASS text, temporal, numeric, select, checkbox, radio, contenteditable',flush=True)
            for action,name,fields in [('set','disabled',dict(value='bad')),('set','readonly',dict(value='bad')),('set','hidden',dict(value='bad')),('set','month_select',dict(value='7')),('click','Send form',{}),('click','Reset',{})]:
                try:perform(action,name,**fields)
                except RuntimeError:pass
                else:raise AssertionError(f'{name} should be rejected')
            obs=observe();perform('set','text',value='Updated')
            try:api('/actions',dict(action='move',snapshot_id=obs['snapshot_id'],x=20,y=20))
            except RuntimeError:pass
            else:raise AssertionError('Stale snapshot accepted')
            print('PASS disabled, readonly, hidden, disabled option, submit guard, stale snapshot',flush=True)
            perform('focus','text');perform('key',key='Tab')
            assert element(observe(),'search')['focused']
            print('PASS focus and native Tab key',flush=True)
            perform('focus','Send form')
            try:perform('key',key='Space')
            except RuntimeError:pass
            else:raise AssertionError('Space on submit must require explicit opt-in')
            perform('focus','upload')
            attachment=Path(temporary)/'sample.txt';attachment.write_text('Fictional attachment')
            result=perform('files','upload',paths=[str(attachment)])
            assert result['files_selected'],result
            assert element(observe(),'upload')['files'][0]['name']=='sample.txt'
            print('PASS native file attachment without submission',flush=True)
            obs=observe();api('/actions',dict(action='move',snapshot_id=obs['snapshot_id'],x=100,y=100))
            image=observe(True);Path(args.screenshot).with_name('cyberdog-agent-cursor.png').write_bytes(base64.b64decode(image['screenshot']['base64']))
            before=image['viewport']['scroll_y'];api('/actions',dict(action='scroll',snapshot_id=image['snapshot_id'],delta_y=600))
            time.sleep(.2)
            after=observe();assert after['viewport']['scroll_y']>before,(before,after['viewport'])
            found=api('/actions',dict(action='find',query='Distinctive bottom search phrase'));assert found['total']==1,found
            print('PASS agent cursor, scrolling, find',flush=True)
            assert not submissions,'Form was submitted unexpectedly'
            api('/javascript',dict(enabled=True))
            time.sleep(.5)
            live=observe();assert live['javascript_enabled']
            assert any(e['name']=='shadow_text' for e in live['elements'])
            assert any(e['name']=='frame_text' for e in live['elements'])
            perform('set','shadow_text',value='Shadow updated');perform('set','frame_text',value='Frame updated')
            perform('focus','Custom clickable div');perform('click','Custom clickable div')
            time.sleep(.1);assert 'Custom clicked' in observe()['text']
            perform('focus','Clickable image')
            visual=observe();box=element(visual,'Clickable image')['bounds']
            api('/actions',dict(action='click',snapshot_id=visual['snapshot_id'],x=box['x']+box['width']/2,y=box['y']+box['height']/2))
            time.sleep(.2);assert observe()['url'].endswith('/next')
            assert not submissions
            print('PASS JS-enabled custom click, shadow DOM, same-origin frame, screenshot-coordinate navigation; zero submissions',flush=True)
            print('TIMINGS_MS',json.dumps({name:{'count':len(values),'median':round(statistics.median(values),2),'max':round(max(values),2)} for name,values in timings.items()}),flush=True)
        finally:
            if base and process.poll() is None:
                try:api('/shutdown')
                except Exception:pass
            try:process.wait(timeout=5)
            except subprocess.TimeoutExpired:process.kill();process.wait()
            server.shutdown()

if __name__=='__main__':main()
