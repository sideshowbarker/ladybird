"""Takes a picture of the screen, and compares it with another one.

Usage: python picture.py take <file>; python picture.py compare <file> <other file>; python picture.py show <file>
"""

import base64
import ctypes
import struct
import sys
import zlib
from ctypes import wintypes


def take(path):
    user32, gdi32 = ctypes.WinDLL("user32"), ctypes.WinDLL("gdi32")
    user32.GetDC.restype = gdi32.CreateCompatibleDC.restype = gdi32.CreateCompatibleBitmap.restype = wintypes.HANDLE
    user32.GetDC.argtypes = [wintypes.HWND]
    gdi32.CreateCompatibleDC.argtypes = [wintypes.HDC]
    gdi32.CreateCompatibleBitmap.argtypes = [wintypes.HDC, ctypes.c_int, ctypes.c_int]
    gdi32.SelectObject.argtypes = [wintypes.HDC, wintypes.HANDLE]
    gdi32.BitBlt.argtypes = [wintypes.HDC, *[ctypes.c_int] * 4, wintypes.HDC, ctypes.c_int, ctypes.c_int, wintypes.DWORD]
    gdi32.GetDIBits.argtypes = [wintypes.HDC, wintypes.HANDLE, wintypes.UINT, wintypes.UINT, ctypes.c_void_p, ctypes.c_void_p, wintypes.UINT]
    user32.SetProcessDPIAware()
    width, height = user32.GetSystemMetrics(0), user32.GetSystemMetrics(1)
    screen = user32.GetDC(None)
    memory = gdi32.CreateCompatibleDC(screen)
    bitmap = gdi32.CreateCompatibleBitmap(screen, width, height)
    previous = gdi32.SelectObject(memory, bitmap)
    copied = gdi32.BitBlt(memory, 0, 0, width, height, screen, 0, 0, 0x00CC0020 | 0x40000000)
    gdi32.SelectObject(memory, previous)
    header = struct.pack("<IiiHHIIiiII", 40, width, -height, 1, 32, 0, 0, 0, 0, 0, 0)
    pixels = ctypes.create_string_buffer(width * height * 4)
    lines = gdi32.GetDIBits(memory, bitmap, 0, height, pixels, ctypes.create_string_buffer(header, 64), 0)
    if not copied or lines != height:
        raise SystemExit("FAILED: no picture of the screen")
    with open(path, "wb") as file:
        file.write(struct.pack("<II", width, height) + pixels.raw)


def read(path):
    with open(path, "rb") as file:
        content = file.read()
    return *struct.unpack("<II", content[:8]), content[8:]


def compare(path, other_path):
    width, height, pixels = read(path)
    other_width, other_height, other = read(other_path)
    if (width, height) != (other_width, other_height):
        raise SystemExit("FAILED: pictures of different sizes")
    different, largest, left, top, right, bottom = 0, 0, width, height, 0, 0
    for y in range(height):
        row, other_row = pixels[y * width * 4:(y + 1) * width * 4], other[y * width * 4:(y + 1) * width * 4]
        if row == other_row:
            continue
        for x in range(width):
            difference = max(abs(row[x * 4 + i] - other_row[x * 4 + i]) for i in range(3))
            if difference:
                different += 1
                largest = max(largest, difference)
                left, top, right, bottom = min(left, x), min(top, y), max(right, x), max(bottom, y)
    where = f", within ({left}, {top}) to ({right}, {bottom})" if different else ""
    print(f"  {different} of {width * height} pixels differ, by at most {largest} of 255{where}")


def show(path):
    """Prints the picture as a PNG in base64, so that it can be read from the log."""
    width, height, pixels = read(path)
    rows = bytearray()
    for y in range(height):
        row = pixels[y * width * 4:(y + 1) * width * 4]
        rgb = bytearray(width * 3)
        rgb[0::3], rgb[1::3], rgb[2::3] = row[2::4], row[1::4], row[0::4]
        rows += b"\0" + rgb

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(bytes(rows), 9)) + chunk(b"IEND", b"")
    text = base64.b64encode(png).decode()
    for start in range(0, len(text), 4000):
        print("PNG " + text[start:start + 4000])


{"take": take, "compare": compare, "show": show}[sys.argv[1]](*sys.argv[2:])
