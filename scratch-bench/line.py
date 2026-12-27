"""Where a round and a command's time goes, from one node's diagnostic log."""
import sys,re,statistics as st
def q(v): 
    v=sorted(v); n=len(v)
    return "-" if not v else f"p50 {v[n//2]:.1f} p90 {v[n*9//10]:.1f} mean {sum(v)/n:.1f} n {n}"
G=[];M=[];C={};A={};T={};R=[];W={}
for l in open(sys.argv[1],errors='replace'):
    f=l.split()
    if not f or f[0] not in "GMCATRW" or len(f)<3 or not f[1].isdigit(): continue
    t=int(f[1])/1000
    if f[0]=="G":G.append((t,int(f[2])))
    elif f[0]=="M":M.append((t,int(f[2]),int(f[3]),int(f[4]),int(f[6])/1000,int(f[8])/1000))
    elif f[0]=="C":C[int(f[2])]=t
    elif f[0]=="A":A[int(f[2])]=t
    elif f[0]=="T":T.setdefault(int(f[2]),{}).setdefault(f[3],t)
    elif f[0]=="R":R.append((t,int(f[3])/1000,int(f[5])/1000,int(f[7])))
    elif f[0]=="W":W.setdefault(int(f[2]),[]).append((t,' '.join(f[3:])))
lo,hi=M[0][0],M[-1][0]
# the busy part: from the first block with 3 commands or more
busy=[m for m in M if m[2]>=1]; lo,hi=busy[len(busy)//5][0],busy[len(busy)*4//5][0]
IN=lambda t: lo<=t<=hi
m=[x for x in M if IN(x[0])]; by={x[1]:x for x in m}
print("round ms",q([b[0]-a[0] for a,b in zip(m,m[1:])]))
print("commands a block",q([x[2] for x in m]),"KB",q([x[3]/1000 for x in m]))
print("core ms",q([x[4] for x in m]),"| keep ms",q([x[5] for x in m]))
print("receive: check ms",q([r[1] for r in R if IN(r[0])]),"| lock ms",q([r[2] for r in R if IN(r[0])]),"| gathered",q([r[3] for r in R if IN(r[0])]))
first=[];sec=[];third=[];last=[]
for r,x in by.items():
    a=sorted(v-x[0] for v in T.get(r,{}).values())
    if len(a)==3: first.append(a[0]);sec.append(a[1]);third.append(a[2])
    if r+1 in by and len(a)>=2: last.append(by[r+1][0]-x[0]-a[1])
print("others' block of the round after own: 1st",q(first),"2nd",q(sec),"3rd",q(third)); print("next own after the 2nd",q(last))
kinds={}
for r,ws in W.items():
    for t,k in ws:
        if IN(t): kinds[k]=kinds.get(k,0)+1
print("waits",kinds,"rounds",len(m))
print("commit to applied ms",q([A[h]-C[h] for h in C if h in A and IN(C[h])]),"| heights a round",round(sum(IN(t) for t in C.values())/len(m),2))
