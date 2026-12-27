"""Across the nodes: what the last block of a round, for which all wait, spent its time on."""
import sys
def q(v):
    v=sorted(v);n=len(v); return "-" if not v else f"p50 {v[n//2]:.1f} p90 {v[n*9//10]:.1f} mean {sum(v)/n:.1f}"
M={};T={};R={};S={};F={}
for i in range(1,5):
    R[i]=[]
    for l in open(f"/tmp/led/nlog{i}",errors='replace'):
        f=l.split()
        if len(f)<3 or f[0] not in "MTRSF" or not f[1].isdigit(): continue
        t=int(f[1])/1000
        if f[0]=="M": M[(i,int(f[2]))]=(t,int(f[6])/1000,int(f[8])/1000,int(f[4])/1000)
        elif f[0]=="T": T.setdefault((i,int(f[3]),int(f[2])),t)
        elif f[0]=="S": S.setdefault((i,int(f[3]),int(f[2])),(t,int(f[4])/1000))
        elif f[0]=="F": F.setdefault((i,int(f[3]),int(f[2])),(t,int(f[4])/1000))
        else: R[i].append((t,int(f[3])/1000,int(f[5])/1000,int(f[7])))
rounds=sorted({r for _,r in M if all((i,r) in M and (i,r+1) in M for i in range(1,5)) and sum(M[(i,r)][3] for i in range(1,5))>5})
rounds=rounds[len(rounds)//5:len(rounds)*4//5]
import bisect
path=[];last=[];mk=[];wait=[];skew=[];rd=[];chk=[];trans=[];hold=[];enc=[];wire=[];queue=[];who={}
for r in rounds:
    ms=[M[(i,r)][0] for i in range(1,5)]; skew.append(max(ms)-min(ms)); rd.append(sum(M[(i,r+1)][0]-M[(i,r)][0] for i in range(1,5))/4)
    for i in range(1,5):
        got=[(T[(i,a,r)],a) for a in range(1,5) if (i,a,r) in T]
        if len(got)<3: continue
        for t,a in got:
            m=M[(a,r)]; sent=m[0]+m[1]+m[2]; path.append(t-sent)
            if (a,i,r) in S and (i,a,r) in F:
                hold.append(S[(a,i,r)][0]-sent); enc.append(S[(a,i,r)][1]); wire.append(F[(i,a,r)][0]-S[(a,i,r)][0])
            k=bisect.bisect_right([x[0] for x in R[i]],t)-1
            if k>=0: chk.append(R[i][k][1]); trans.append(R[i][k][0]-sent); queue.append(R[i][k][0]-F[(i,a,r)][0] if (i,a,r) in F else 0)
        t,a=max(got); m=M[(a,r)]; last.append(t-m[0]-m[1]-m[2]); mk.append(m[1]+m[2]); wait.append(M[(i,r+1)][0]-t); who[a]=who.get(a,0)+1
print(len(rounds),"rounds; round",q(rd),"| own blocks of a round made apart",q(skew))
print("sent to taken in",q(path),"| of it before the inlet takes it",q(trans),"| check",q(chk))
print("the last: core+keep",q(mk),"| sent to taken in",q(last),"| then own block after",q(wait),"| whose",who)
print("written to handed to the host",q(hold),"| frames",q(enc),"| to the whole frame read",q(wire),"| in the queue",q(queue))
