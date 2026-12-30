import subprocess, os, time, statistics, sys
sys.argv=['x', 'warm=C:/bt/app/bayan.exe', 'cold=C:/bt/app/bayan.exe']
exe='C:/bt/app/bayan.exe'; log=os.path.join(os.environ['TEMP'],'bayan_profile.log')
marks=['renderer ready','BT warm','BT frame begins','BT frame done','session spawned','first pty output','first frame presented']
res={}
for i in range(26):
    for k in (('warm','cold') if i%2 else ('cold','warm')):
        env=dict(os.environ, BAYAN_PROFILE='1'); env.pop('BT_COLD',None)
        if k=='cold': env['BT_COLD']='1'
        if os.path.exists(log): os.remove(log)
        p=subprocess.Popen([exe,'--','cmd.exe','/k','echo READYREADY'],env=env); time.sleep(2.2); p.kill(); p.wait(); time.sleep(.2)
        if i<2: continue
        for l in open(log,errors='replace'):
            for m in marks:
                if m in l: res.setdefault((k,m),[]).append(float(l.split(' ms')[0].split()[-1]))
if ('warm','renderer ready') not in res: print(open(log,errors='replace').read()[:2000])
for m in marks:
    for k in ('warm','cold'):
        x=res.get((k,m),[]); print('MARK',m,k,'n',len(x),'median',round(statistics.median(x),1) if x else None)
for k in ('warm','cold'):
    d=[b-a for a,b in zip(res[k,'BT frame begins'],res[k,'BT frame done'])]; print('MARK first full frame',k,round(statistics.median(d),1))
