import sys, numpy as np
mode, guard, a, b = sys.argv[1:5]
N = {'2k':2048,'8k':8192}[mode]; L = N + N//int(guard.split('/')[1])
x = np.fromfile(a, np.complex64); y = np.fromfile(b, np.complex64)
n = min(len(x), len(y)) // L
print(f"ours {len(x)//L} syms, gr {len(y)//L} syms, comparing {n}")
worst = 1.0; bad = []
for s in range(n):
    u = x[s*L:(s+1)*L]; v = y[s*L:(s+1)*L]
    c = abs(np.vdot(u, v)) / (np.linalg.norm(u)*np.linalg.norm(v) + 1e-30)
    worst = min(worst, c)
    if c < 0.9999: bad.append((s, round(float(c),4)))
print("worst correlation", worst, "bad symbols", bad[:10], len(bad))
