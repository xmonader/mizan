class Body:
    __slots__ = ("x", "vx")
    def __init__(self, x, vx): self.x = x; self.vx = vx
class State:
    def __init__(self, bodies): self.bodies = bodies; self.ticks = 0
    def step(self):
        i = 0
        while i < len(self.bodies):
            b = self.bodies[i]
            x = b.x
            self.bodies[i].x += b.vx
            if x > 1000: self.bodies[i] = Body(0, b.vx)
            i += 1
        self.ticks += 1
s = State([Body(i, i % 7) for i in range(100)])
for t in range(2000): s.step()
print(sum(b.x for b in s.bodies), s.ticks)
