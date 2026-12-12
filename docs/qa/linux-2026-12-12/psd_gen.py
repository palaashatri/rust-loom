import struct, sys
def pascal(name):
    b = bytes([len(name)]) + name.encode(); b += b"\0" * ((4 - len(b) % 4) % 4); return b
def rle_rows(width, height, value=0):
    packets = []
    n = width
    while n > 0:
        k = min(128, n); packets.append(bytes([(257 - k) & 0xFF, value])); n -= k
    row = b"".join(packets)
    return struct.pack(">" + "H" * height, *([len(row)] * height)) + row * height
def psd(path, mask_w, mask_h, layers=1, layer_w=10, layer_h=10):
    W = H = 10
    recs = b""; chan = b""
    for _ in range(layers):
        chans = [(i, b"\0\0" + bytes(layer_w * layer_h)) for i in (0, 1, 2)]
        if mask_w:
            chans.append((-2, b"\0\1" + rle_rows(mask_w, mask_h, 255)))
        else:
            chans.append((-1, b"\0\0" + bytes([255]) * (layer_w * layer_h)))
        r = struct.pack(">iiiiH", 0, 0, layer_h, layer_w, len(chans))
        for cid, data in chans: r += struct.pack(">hI", cid, len(data))
        r += b"8BIMnorm" + bytes([255, 0, 0, 0])
        mask = struct.pack(">iiiiBBH", 0, 0, mask_h, mask_w, 0, 0, 0) if mask_w else b""
        extra = struct.pack(">I", len(mask)) + mask + struct.pack(">I", 0) + pascal("L")
        r += struct.pack(">I", len(extra)) + extra
        recs += r; chan += b"".join(d for _, d in chans)
    layer_info = struct.pack(">h", layers) + recs + chan
    if len(layer_info) % 2: layer_info += b"\0"
    lmi = struct.pack(">I", len(layer_info)) + layer_info + struct.pack(">I", 0)
    out = b"8BPS" + struct.pack(">H", 1) + b"\0" * 6 + struct.pack(">HIIHH", 3, H, W, 8, 3)
    out += struct.pack(">I", 0) + struct.pack(">I", 0) + struct.pack(">I", len(lmi)) + lmi
    out += b"\0\0" + bytes(W * H * 3)
    open(path, "wb").write(out)
d = sys.argv[1]
psd(f"{d}/ok_small.psd", 0, 0)
psd(f"{d}/mask_20000.psd", 20000, 20000)
psd(f"{d}/layers_40x4000.psd", 0, 0, layers=1)
print("ok")
