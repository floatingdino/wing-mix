"""Minimal stdlib WAV reader/writer for float32 / PCM16 / PCM24 (used by the mock backend; no numpy)."""

import array
import struct


def read_wav(path):
    """Returns (sample_rate, channels, [list of float per channel])."""
    with open(path, "rb") as f:
        data = f.read()
    if data[:4] != b"RIFF" or data[8:12] != b"WAVE":
        raise ValueError("not a RIFF/WAVE file")
    pos, fmt, pcm = 12, None, None
    while pos + 8 <= len(data):
        cid, size = data[pos : pos + 4], struct.unpack("<I", data[pos + 4 : pos + 8])[0]
        body = data[pos + 8 : pos + 8 + size]
        if cid == b"fmt ":
            fmt = struct.unpack("<HHIIHH", body[:16])
            if fmt[0] == 0xFFFE and len(body) >= 26:  # WAVE_FORMAT_EXTENSIBLE: real tag is the sub-format's
                fmt = (struct.unpack("<H", body[24:26])[0],) + fmt[1:]
        elif cid == b"data":
            pcm = body
        pos += 8 + size + (size & 1)
    if fmt is None or pcm is None:
        raise ValueError("missing fmt/data chunk")
    tag, ch, sr, _, _, bits = fmt
    if tag == 3 and bits == 32:
        a = array.array("f")
        a.frombytes(pcm[: len(pcm) // 4 * 4])
        vals = list(a)
    elif tag == 1 and bits == 16:
        a = array.array("h")
        a.frombytes(pcm[: len(pcm) // 2 * 2])
        vals = [x / 32768.0 for x in a]
    else:
        raise ValueError("unsupported WAV format tag=%s bits=%s" % (tag, bits))
    chans = [vals[c::ch] for c in range(ch)]
    return sr, ch, chans


def write_wav_f32(path, sr, chans):
    n = len(chans[0])
    inter = array.array("f", [0.0]) * (n * len(chans))
    for c, ch in enumerate(chans):
        inter[c :: len(chans)] = array.array("f", ch)
    payload = inter.tobytes()
    ch = len(chans)
    hdr = b"RIFF" + struct.pack("<I", 36 + len(payload)) + b"WAVE"
    hdr += b"fmt " + struct.pack("<IHHIIHH", 16, 3, ch, sr, sr * ch * 4, ch * 4, 32)
    hdr += b"data" + struct.pack("<I", len(payload))
    with open(path, "wb") as f:
        f.write(hdr + payload)


def _layout(f):
    """(tag, channels, sample_rate, bits, data_offset, data_bytes) of an open WAV file, without reading the data."""
    head = f.read(12)
    if head[:4] != b"RIFF" or head[8:12] != b"WAVE":
        raise ValueError("not a RIFF/WAVE file")
    fmt = None
    while True:
        h = f.read(8)
        if len(h) < 8:
            raise ValueError("missing fmt/data chunk")
        cid, size = h[:4], struct.unpack("<I", h[4:])[0]
        if cid == b"fmt ":
            body = f.read(size + (size & 1))
            fmt = struct.unpack("<HHIIHH", body[:16])
            if fmt[0] == 0xFFFE and len(body) >= 26:
                fmt = (struct.unpack("<H", body[24:26])[0],) + fmt[1:]
        elif cid == b"data":
            if fmt is None:
                raise ValueError("data before fmt")
            return fmt[0], fmt[1], fmt[2], fmt[5], f.tell(), size
        else:
            f.seek(size + (size & 1), 1)


def wav_info(path):
    """Returns (sample_rate, channels, frames)."""
    with open(path, "rb") as f:
        tag, ch, sr, bits, _, size = _layout(f)
    return sr, ch, size // (ch * bits // 8)


def read_wav_range(path, start, stop):
    """Frames [start, stop) as (sample_rate, channels, [list of float per channel]) (float32 / PCM16)."""
    with open(path, "rb") as f:
        tag, ch, sr, bits, off, size = _layout(f)
        width = bits // 8
        n = size // (ch * width)
        start, stop = max(0, min(start, n)), max(0, min(stop, n))
        f.seek(off + start * ch * width)
        raw = f.read(max(0, stop - start) * ch * width)
    if tag == 3 and bits == 32:
        a = array.array("f")
        a.frombytes(raw)
        vals = list(a)
    elif tag == 1 and bits == 16:
        a = array.array("h")
        a.frombytes(raw)
        vals = [x / 32768.0 for x in a]
    else:
        raise ValueError("unsupported WAV format tag=%s bits=%s" % (tag, bits))
    return sr, ch, [vals[c::ch] for c in range(ch)]


class WavWriter:
    """Streams float32 frames to a WAV file; the header sizes are patched on close()."""

    def __init__(self, path, sr, channels):
        self.f = open(path, "wb")
        self.sr, self.ch, self.frames = sr, channels, 0
        self._header()

    def _header(self):
        payload = self.frames * self.ch * 4
        self.f.write(b"RIFF" + struct.pack("<I", 36 + payload) + b"WAVE")
        self.f.write(b"fmt " + struct.pack("<IHHIIHH", 16, 3, self.ch, self.sr, self.sr * self.ch * 4, self.ch * 4, 32))
        self.f.write(b"data" + struct.pack("<I", payload))

    def write(self, chans):
        n = len(chans[0]) if chans else 0
        inter = array.array("f", [0.0]) * (n * self.ch)
        for c, x in enumerate(chans):
            inter[c :: self.ch] = array.array("f", x)
        self.f.write(inter.tobytes())
        self.frames += n

    def close(self):
        self.f.seek(0)
        self._header()
        self.f.close()
