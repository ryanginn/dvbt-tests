import sys, collections
d=open(sys.argv[1],'rb').read(); rate=float(sys.argv[2]); n=len(d)//188
cc={}; ccerr=collections.Counter(); pids=collections.Counter(); pcrdev=collections.defaultdict(list); first={}
for i in range(n):
    p=d[i*188:(i+1)*188]; assert p[0]==0x47
    pid=((p[1]&0x1f)<<8)|p[2]; pids[pid]+=1
    afc=(p[3]>>4)&3
    if pid!=0x1fff and afc&1:
        c=p[3]&15
        if pid in cc and c!=(cc[pid]+1)%16: ccerr[pid]+=1
        cc[pid]=c
    if afc&2 and p[4]>=7 and p[5]&0x10:
        b=p[6:12]; base=(b[0]<<25)|(b[1]<<17)|(b[2]<<9)|(b[3]<<1)|(b[4]>>7); pcr=base*300+(((b[4]&1)<<8)|b[5])
        t=i*1504/rate*27e6
        if pid not in first: first[pid]=pcr-t
        pcrdev[pid].append((pcr-t-first[pid])/27.0)
print("packets",n,"secs",n*1504/rate)
for pid,c in sorted(pids.items()): print(f"pid 0x{pid:04x} {c*1504/(n*1504/rate)/1e3:9.1f} kb/s cc_err {ccerr[pid]}")
for pid,v in pcrdev.items():
    v2=v[len(v)//10:]  # skip startup
    print(f"PCR pid 0x{pid:04x}: {len(v)} PCRs, drift/jitter range after startup {min(v2):.1f}..{max(v2):.1f} us")
