def run():
    ps=[]
    for i in range(200000): ps.append({"x":i,"y":i*2,"name":"p"})
    s=0
    for p in ps: s+=p["x"]+p["y"]
    return s
print(run())
