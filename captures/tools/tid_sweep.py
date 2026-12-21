"""Read-only: GET firmware (00/81) under every transaction id; group by status."""
import fcntl, sys, time
N = 90
ST = {0: "new", 1: "busy", 2: "ok", 3: "failure", 4: "timeout", 5: "not supported"}
def ioc(d, t, nr, sz): return (d << 30) | (sz << 16) | (ord(t) << 8) | nr
def query(fd, tid):
    r = bytearray(N); r[1] = tid; r[5] = 0x02; r[6] = 0x00; r[7] = 0x81
    c = 0
    for b in r[2:88]: c ^= b
    r[88] = c
    buf = bytearray(b"\x00") + r
    t0 = time.monotonic()
    fcntl.ioctl(fd, ioc(3, "H", 6, len(buf)), buf)
    polls = 0
    for _ in range(50):
        time.sleep(0.001)
        resp = bytearray(N + 1)
        fcntl.ioctl(fd, ioc(3, "H", 7, len(resp)), resp)
        resp = resp[1:]
        polls += 1
        if resp[0] != 1: break
    return resp, polls, (time.monotonic() - t0) * 1000
groups = {}
with open(sys.argv[1], "rb+", buffering=0) as f:
    for tid in range(256):
        resp, polls, ms = query(f.fileno(), tid)
        key = (ST.get(resp[0], hex(resp[0])), resp[8:10].hex(" "))
        groups.setdefault(key, []).append((tid, polls, ms, resp[1]))
        time.sleep(0.003)
for (status, fw), rows in sorted(groups.items()):
    tids = [t for t, *_ in rows]
    echo_same = all(t == e for t, _, _, e in rows)
    print(f"{status:8} fw=[{fw}]  {len(tids):3} tids  echo={'same' if echo_same else 'DIFFERS'}  "
          f"polls max {max(p for _, p, _, _ in rows)}  ms max {max(m for _, _, m, _ in rows):.1f}")
    print("   ", " ".join(f"{t:02x}" for t in tids))
