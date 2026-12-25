def run():
    m={}
    i=0
    while i<400000:
        k="w"+str(i%5000)
        if k in m: m[k]+=1
        else: m[k]=1
        i+=1
    t=0
    for k,v in m.items(): t+=v
    return [len(m),t]
print(run())
