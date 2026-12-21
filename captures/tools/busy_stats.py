"""Read-only: repeat GET stages (04/86) under one tid; count busy polls and time each answer."""
import fcntl, statistics, sys, time
N = 90
def ioc(d, t, nr, sz): return (d << 30) | (sz << 16) | (ord(t) << 8) | nr
tid, reps = int(sys.argv[2], 16), int(sys.argv[3])
r = bytearray(N); r[1] = tid; r[5] = 0x26; r[6] = 0x04; r[7] = 0x86; r[8] = 0x01
c = 0
for b in r[2:88]: c ^= b
r[88] = c
busy_counts, times, bad = {}, [], 0
with open(sys.argv[1], "rb+", buffering=0) as f:
    fd = f.fileno()
    for _ in range(reps):
        buf = bytearray(b"\x00") + r
        t0 = time.monotonic()
        fcntl.ioctl(fd, ioc(3, "H", 6, len(buf)), buf)
        busy = 0
        for _ in range(100):
            time.sleep(0.001)
            resp = bytearray(N + 1)
            fcntl.ioctl(fd, ioc(3, "H", 7, len(resp)), resp)
            resp = resp[1:]
            if resp[0] != 1: break
            busy += 1
        times.append((time.monotonic() - t0) * 1000)
        if resp[0] != 2: bad += 1
        busy_counts[busy] = busy_counts.get(busy, 0) + 1
        time.sleep(0.01)
print(f"tid {tid:02x}, {reps} reads of 04/86: not ok {bad}")
print("busy polls before the answer (count: reads):", dict(sorted(busy_counts.items())))
print(f"answer time ms: median {statistics.median(times):.1f}, max {max(times):.1f}")
