# GitHub shows at most 10 notices, 10 warnings and 10 errors a step.
import sys, os
n = int(sys.argv[1]); size = 3800
p = r'C:\bt\report.txt'
t = open(p, encoding='utf-8', errors='replace').read() if os.path.exists(p) else 'no report'
c = [t[i:i+size] for i in range(0, len(t), size)][n*20:(n+1)*20]
for i, m in enumerate(c):
    m = m.replace('%', '%25').replace('\r', '%0D').replace('\n', '%0A')
    print(f"::{'notice' if i < 10 else 'warning'} title=R{n*20+i:03d}::{m}")
