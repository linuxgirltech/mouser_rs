"""Read-only: GET brightness (0F/84) and effect (0F/82) for LED ids 00..2f."""
import fcntl, sys, time
N = 90
def ioc(d, t, nr, sz): return (d << 30) | (sz << 16) | (ord(t) << 8) | nr
TID = int(sys.argv[2], 16) if len(sys.argv) > 2 else 0xff
def build(cls, cmd, size, args):
    r = bytearray(N); r[1] = TID; r[5] = size; r[6] = cls; r[7] = cmd
    r[8:8 + len(args)] = args
    c = 0
    for b in r[2:88]: c ^= b
    r[88] = c
    return r
def query(fd, cls, cmd, size, args):
    assert cmd & 0x80, "reads only"
    buf = bytearray(b"\x00") + build(cls, cmd, size, args)
    fcntl.ioctl(fd, ioc(3, "H", 6, len(buf)), buf)
    for _ in range(10):
        time.sleep(0.001)
        resp = bytearray(N + 1)
        fcntl.ioctl(fd, ioc(3, "H", 7, len(resp)), resp)
        resp = resp[1:]
        if resp[0] != 1: break
    return resp
ST = {2: "ok", 3: "failure", 5: "not supported"}
with open(sys.argv[1], "rb+", buffering=0) as f:
    fd = f.fileno()
    for led in range(0x30):
        b = query(fd, 0x0f, 0x84, 0x03, bytes([0x01, led]))
        e = query(fd, 0x0f, 0x82, 0x0c, bytes([0x01, led]))
        if b[0] == 3 and e[0] == 3:
            continue
        print(f"led {led:02x}  bright {ST.get(b[0], hex(b[0])):8} [{b[8:8+b[5]].hex(' ')}]  "
              f"effect {ST.get(e[0], hex(e[0])):8} [{e[8:8+e[5]].hex(' ')}]")
        time.sleep(0.005)
    print("(ids where both reads were 'failure' are left out)")
