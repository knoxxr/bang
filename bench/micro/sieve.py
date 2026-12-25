def sieve(n):
    p=[]
    for i in range(n+1): p.append(True)
    i=2
    while i*i<=n:
        if p[i]:
            j=i*i
            while j<=n:
                p[j]=False
                j+=i
        i+=1
    c=0
    for k in range(2,n+1):
        if p[k]: c+=1
    return c
print(sieve(1000000))
