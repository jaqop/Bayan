import subprocess, os, time, statistics
log=os.path.join(os.environ['TEMP'],'bayan_profile.log')
marks=['renderer ready','session spawned','BT begin','BT panes','BT c-start','BT c-icon','BT c-fit','BT c-tabs','BT c-plus','BT c-label','BT bar','BT notice','BT ime','BT built','BT paint','BT painted','BT done','first pty output']
res={}
for i in range(26):
    for k in ('new',):
        if os.path.exists(log): os.remove(log)
        p=subprocess.Popen([f'C:/bt/{k}/bayan.exe','--','cmd.exe','/k','echo READYREADY'],env=dict(os.environ,BAYAN_PROFILE='1')); time.sleep(2.2); p.kill(); p.wait(); time.sleep(.2)
        if i<2: continue
        for l in open(log,errors='replace'):
            for m in marks:
                if l.rstrip().endswith(m) and ' ms' in l: res.setdefault((k,m),[]).append(float(l.split(' ms')[0].split()[-1]))
for k in ('new',):
    prev=None
    for m in marks:
        x=res.get((k,m),[]); y=statistics.median(x) if x else None
        step=round(statistics.median(b-a for a,b in zip(res[k,prev],x)),1) if prev and x and len(x)==len(res.get((k,prev),[])) else ''
        print('MARK',k,m,'n',len(x),'median',y,'step',step); prev=m
