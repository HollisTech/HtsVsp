"""Minimal RFB (VNC) client: grab one framebuffer frame and write a PNG.

Used to look at a Xen guest's console without a GUI: the QEMU VNC endpoint is a
unix socket on the hypervisor, reached through `ssh -L <port>:<socket>`.
Read-only: it requests a framebuffer update and closes; it sends no key events.
"""
import socket
import struct
import sys
import zlib

host = sys.argv[1] if len(sys.argv) > 1 else "127.0.0.1"
port = int(sys.argv[2]) if len(sys.argv) > 2 else 5907
out = sys.argv[3] if len(sys.argv) > 3 else "screen.png"

s = socket.create_connection((host, port), timeout=20)
s.settimeout(20)


def recv_exact(n):
    buf = b""
    while len(buf) < n:
        chunk = s.recv(n - len(buf))
        if not chunk:
            raise RuntimeError("eof after %d of %d bytes" % (len(buf), n))
        buf += chunk
    return buf


ver = recv_exact(12)
print("server version:", ver.strip().decode(errors="replace"))
s.sendall(b"RFB 003.008\n")
n = recv_exact(1)[0]
types = recv_exact(n)
print("security types:", list(types))
if 1 not in types:
    raise SystemExit("server does not offer the None security type")
s.sendall(bytes([1]))
result = struct.unpack(">I", recv_exact(4))[0]
print("security result:", result)
if result != 0:
    raise SystemExit("security handshake failed")

s.sendall(bytes([1]))  # ClientInit: shared
width, height = struct.unpack(">HH", recv_exact(4))
pf = recv_exact(16)
name_len = struct.unpack(">I", recv_exact(4))[0]
name = recv_exact(name_len)
print("desktop:", width, "x", height, "name:", name.decode(errors="replace"))

# Normalise the pixel format: 32bpp true colour, 8 bits per channel, red high.
s.sendall(bytes([0]) + bytes([0, 0, 0]) + struct.pack(">BBBBHHHBBBBBB", 32, 24, 0, 1, 255, 255, 255, 16, 8, 0, 0, 0, 0))
s.sendall(struct.pack(">BxH", 2, 1) + struct.pack(">i", 0))  # SetEncodings: Raw

# Optional: press and release one keysym first (e.g. shift 0xFFE1) to wake a blanked
# guest display, so the frame shows the session instead of a black screen.
if len(sys.argv) > 4:
    import time
    keysym = int(sys.argv[4], 16)
    for down in (1, 0):
        s.sendall(struct.pack(">BBHI", 4, down, 0, keysym))
    print("sent key", hex(keysym))
    time.sleep(2)

s.sendall(struct.pack(">BBHHHH", 3, 0, 0, 0, width, height))

pixels = {}
while len(pixels) < 1:
    msg = recv_exact(1)[0]
    if msg == 0:
        recv_exact(1)
        nrects = struct.unpack(">H", recv_exact(2))[0]
        for _ in range(nrects):
            x, y, w, h = struct.unpack(">HHHH", recv_exact(8))
            enc = struct.unpack(">i", recv_exact(4))[0]
            if enc != 0:
                raise SystemExit("unexpected encoding %d (only Raw was requested)" % enc)
            data = recv_exact(w * h * 4)
            pixels[(x, y, w, h)] = data
            print("rect", x, y, w, h, "raw", len(data), "bytes")
    elif msg == 1:  # SetColourMapEntries
        recv_exact(1)
        recv_exact(2)
        ncol = struct.unpack(">H", recv_exact(2))[0]
        recv_exact(6 * ncol)
    elif msg == 2:  # Bell
        continue
    elif msg == 3:  # ServerCutText
        recv_exact(3)
        ln = struct.unpack(">I", recv_exact(4))[0]
        recv_exact(ln)
    else:
        raise SystemExit("unexpected server message %d" % msg)

# Compose an RGB image (opaque black background) from the raw rects.
import array
img = array.array("B", bytes(width * height * 3))
for (x, y, w, h), data in pixels.items():
    row_bytes = w * 4
    for row in range(h):
        src = data[row * row_bytes:(row + 1) * row_bytes]
        dst_off = ((y + row) * width + x) * 3
        for col in range(w):
            r, g, b = src[col * 4 + 2], src[col * 4 + 1], src[col * 4]
            img[dst_off + col * 3] = r
            img[dst_off + col * 3 + 1] = g
            img[dst_off + col * 3 + 2] = b


def write_png(path, w, h, rgb):
    raw = b"".join(b"\x00" + bytes(rgb[y * w * 3:(y + 1) * w * 3]) for y in range(h))

    def chunk(tag, payload):
        return (struct.pack(">I", len(payload)) + tag + payload +
                struct.pack(">I", zlib.crc32(tag + payload) & 0xFFFFFFFF))

    png = (b"\x89PNG\r\n\x1a\n" +
           chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) +
           chunk(b"IDAT", zlib.compress(raw, 6)) +
           chunk(b"IEND", b""))
    with open(path, "wb") as fh:
        fh.write(png)
    print("wrote", path, len(png), "bytes")


write_png(out, width, height, img)
s.close()
