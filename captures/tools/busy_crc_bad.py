"""Read-only: like busy_crc.py, but print the bad-CRC busy answers and check every final answer too."""
import fcntl, sys, time
N = 90
def ioc(d, t, nr, sz): return (d << 30) | (sz << 16) | (ord(t) << 8) | nr
def crc(b):
    x = 0
    for v in b[2:88]: x ^= v
    return x
r = bytearray(N); r[1] = 0x1f; r[5] = 0x26; r[6] = 0x04; r[7] = 0x86; r[8] = 0x01
r[88] = crc(r)
busy = bad_busy = finals = bad_final = 0
shown = 0
with open(sys.argv[1], "rb+", buffering=0) as f:
    fd = f.fileno()
    for _ in range(int(sys.argv[2])):
        buf = bytearray(b"\x00") + r
        fcntl.ioctl(fd, ioc(3, "H", 6, len(buf)), buf)
        k = 0
        for _ in range(100):
            time.sleep(0.001)
            resp = bytearray(N + 1)
            fcntl.ioctl(fd, ioc(3, "H", 7, len(resp)), resp)
            resp = resp[1:]
            k += 1
            if resp[0] != 1:
                finals += 1
                if crc(resp) != resp[88]:
                    bad_final += 1
                break
            busy += 1
            if crc(resp) != resp[88]:
                bad_busy += 1
                if shown < 4:
                    shown += 1
                    nz = [(i, f"{v:02x}") for i, v in enumerate(resp) if v]
                    print(f"  bad busy (poll {k}): crc {resp[88]:02x} calc {crc(resp):02x}; non-zero bytes {nz[:24]}")
        time.sleep(0.01)
print(f"busy {busy}, bad CRC {bad_busy}; final answers {finals}, bad CRC {bad_final}")
