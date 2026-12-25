def run():
    s=0;i=0
    while i<5000000:
        s=(s+i*3)%1000003
        i+=1
    return s
print(run())
