# Key to pixel, by how the finished frame is handed to Windows. Same probe as bench.py.
# usage: python lat5.py <bayan-present.exe with conpty.dll and OpenConsole.exe beside it>
import sys; sys.path.insert(0,r"C:\Users\Admin\Bayan\target\rivals\h"); from bench import *
os.environ["BAYAN_EXE"]=sys.argv[1]; R={}; M={}
for rnd in range(3):
    for lab,n,p in (("ala","alacritty",None),)+tuple((x or "warp-flip","bayan",x) for x in ("","gdi","gdi-flush","hw-blt","hw-blt-crop","hw-blt-crop-lean","hw-blt-crop-lean-trim","hw-blt-crop-fl9")):
        a,e=terms(n)
        if p is not None: e["BAYAN_PRESENT"]=p
        t=T(lab,a,e); t.place(); time.sleep(.5); x=t.latency(); M[lab]=mem(t.p.pid)["TOTAL"]; t.close()
        R.setdefault(lab,[]).append(x); print(rnd,lab,x,M[lab],flush=True); time.sleep(.3)
for n,v in R.items(): print(n,"p50",[x["p50"] for x in v],"p95",[x["p95"] for x in v],"MB",M[n])
