"""Generate the native iconset without an image dependency."""
import pathlib
import struct
import sys
import zlib

out = pathlib.Path(sys.argv[1])
out.mkdir(parents=True)

def chunk(kind, payload):
    return struct.pack(">I", len(payload)) + kind + payload + struct.pack(">I", zlib.crc32(kind + payload))

def png(size):
    rows = []
    for row in range(size):
        y = (row + .5) * 64 / size
        pixels = bytearray([0])
        for column in range(size):
            x = (column + .5) * 64 / size
            dx, dy = abs(x - 32), abs(y - 32)
            corner_x, corner_y = max(dx - 20, 0), max(dy - 20, 0)
            if corner_x ** 2 + corner_y ** 2 > 110:
                color = (0, 0, 0, 0)
            elif ((18 <= dx <= 20 and 10 <= dy <= 15)
                  or (14 <= dy <= 16 and 12 <= dx <= 20)
                  or (28 <= x <= 43 and dy <= (43 - x) / 2)):
                color = (201, 250, 105, 255)
            else:
                color = (19, 26, 28, 255)
            pixels.extend(color)
        rows.append(pixels)
    return (b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(b"".join(rows)))
            + chunk(b"IEND", b""))

cache = {size: png(size) for size in (16, 32, 64, 128, 256, 512, 1024)}
for size in (16, 32, 128, 256, 512):
    (out / f"icon_{size}x{size}.png").write_bytes(cache[size])
    (out / f"icon_{size}x{size}@2x.png").write_bytes(cache[size * 2])
