"""Read-only: timestamp input reports on a hidraw node while the mouse moves."""
import os, select, statistics, sys, time
fd = os.open(sys.argv[1], os.O_RDONLY | os.O_NONBLOCK)
p = select.poll(); p.register(fd, select.POLLIN)
stamps, start, deadline = [], None, time.monotonic() + 30
while time.monotonic() < deadline:
    if not p.poll(100):
        continue
    while True:
        try:
            os.read(fd, 64)
        except BlockingIOError:
            break
        now = time.monotonic_ns()
        stamps.append(now)
        if start is None:
            start = now
            deadline = time.monotonic() + 12
os.close(fd)
if len(stamps) < 50:
    sys.exit(f"only {len(stamps)} reports: was the mouse moving?")
gaps = [(b - a) / 1e6 for a, b in zip(stamps, stamps[1:])]
moving = [g for g in gaps if g < 20]  # a pause in motion isn't a poll interval
med = statistics.median(moving)
print(f"reports {len(stamps)}, gaps while moving {len(moving)}")
print(f"interval median {med:.3f} ms, p10 {statistics.quantiles(moving, n=10)[0]:.3f}, p90 {statistics.quantiles(moving, n=10)[-1]:.3f}")
print(f"=> about {1000 / med:.0f} Hz")
buckets = {}
for g in moving:
    k = round(g)
    buckets[k] = buckets.get(k, 0) + 1
print("gap histogram (ms: count):", dict(sorted(buckets.items())[:10]))
