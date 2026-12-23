"""Writes the tag fixtures: audio from two base files, tags from the bytes built here.

Usage: python3 generate.py BASE.flac BASE.mp3 OUTPUT_DIR

Standard library only. The output is byte-identical across runs. `no-tags.flac` and
`no-tags.mp3` serve as the base files too.
"""

import base64
import struct
import sys
import zlib
from pathlib import Path


def syncsafe(n):
    return bytes([(n >> 21) & 0x7F, (n >> 14) & 0x7F, (n >> 7) & 0x7F, n & 0x7F])


def frame(version, frame_id, payload):
    size = syncsafe(len(payload)) if version == 4 else struct.pack(">I", len(payload))
    return frame_id.encode("ascii") + size + b"\x00\x00" + payload


def id3v2(version, frames, declared_extra=0):
    body = b"".join(frames)
    return b"ID3" + bytes([version, 0, 0]) + syncsafe(len(body) + declared_extra) + body


def frame22(frame_id, payload):
    return frame_id.encode("ascii") + len(payload).to_bytes(3, "big") + payload


def text(enc, value):
    if enc == 1:
        return b"\xff\xfe" + value.encode("utf-16-le")
    return value.encode({0: "latin-1", 3: "utf-8"}[enc])


def terminator(enc):
    return b"\x00\x00" if enc == 1 else b"\x00"


def text_frame(version, frame_id, value, enc=3):
    return frame(version, frame_id, bytes([enc]) + text(enc, value))


def user_text(version, description, value, enc=3):
    payload = bytes([enc]) + text(enc, description) + terminator(enc) + text(enc, value)
    return frame(version, "TXXX", payload)


def comment(version, value, description="", enc=3):
    payload = bytes([enc]) + b"eng" + text(enc, description) + terminator(enc) + text(enc, value)
    return frame(version, "COMM", payload)


def id3v1(title, artist, album, year, note, track, genre):
    def field(value, width):
        return value.encode("latin-1").ljust(width, b"\x00")

    return (
        b"TAG"
        + field(title, 30)
        + field(artist, 30)
        + field(album, 30)
        + field(year, 4)
        + field(note, 28)
        + b"\x00"
        + bytes([track, genre])
    )


def mp3_audio(base):
    data = base.read_bytes()
    if data[:3] == b"ID3":
        size = ((data[6] & 0x7F) << 21) | ((data[7] & 0x7F) << 14) | ((data[8] & 0x7F) << 7) | (data[9] & 0x7F)
        data = data[10 + size :]
    return data


def vorbis_block(comments, vendor=b"aeri fixtures"):
    body = struct.pack("<I", len(vendor)) + vendor + struct.pack("<I", len(comments))
    for entry in comments:
        entry = entry.encode("utf-8") if isinstance(entry, str) else entry
        body += struct.pack("<I", len(entry)) + entry
    return body


def png():
    """A 2x2 red PNG: a real image, so a viewer can open the fixture's picture."""

    def chunk(kind, body):
        crc = zlib.crc32(kind + body) & 0xFFFFFFFF
        return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", crc)

    rows = b"".join(b"\x00" + b"\xff\x00\x00" * 2 for _ in range(2))
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", 2, 2, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(rows, 9))
        + chunk(b"IEND", b"")
    )


def flac_picture(kind, image, mime=b"image/png"):
    body = struct.pack(">I", kind) + struct.pack(">I", len(mime)) + mime
    body += struct.pack(">I", 0)  # an empty description
    body += struct.pack(">IIII", 2, 2, 24, 0)
    return body + struct.pack(">I", len(image)) + image


def apic(version, kind, image, mime=b"image/png"):
    payload = b"\x00" + mime + b"\x00" + bytes([kind]) + b"\x00" + image
    return frame(version, "APIC", payload)


def flac(base, comments=None, pictures=(), padding=0):
    data = base.read_bytes()
    assert data[:4] == b"fLaC"
    position = 4
    blocks = []
    while True:
        header = data[position]
        length = int.from_bytes(data[position + 1 : position + 4], "big")
        blocks.append((header & 0x7F, data[position + 4 : position + 4 + length]))
        position += 4 + length
        if header & 0x80:
            break
    kept = [block for block in blocks if block[0] == 0]
    if comments is not None:
        kept.append((4, vorbis_block(comments)))
    kept.extend((6, picture) for picture in pictures)
    if padding:
        kept.insert(1, (1, bytes(padding)))
    out = b"fLaC"
    for index, (kind, body) in enumerate(kept):
        last = 0x80 if index == len(kept) - 1 else 0
        out += bytes([last | kind]) + len(body).to_bytes(3, "big") + body
    return out + data[position:]


def ape(items):
    """An APE version 2 tag with a header and a footer."""
    body = b"".join(
        struct.pack("<II", len(value), 0) + key.encode("ascii") + b"\x00" + value.encode("utf-8")
        for key, value in items
    )

    def block(flags):
        fields = struct.pack("<IIII", 2000, len(body) + 32, len(items), flags)
        return b"APETAGEX" + fields + bytes(8)

    return block(0xA0000000) + body + block(0x80000000)


# A damaged tag the fuzzer found, kept byte for byte: its indexed PNG cover declares a chunk
# length near 2**32.
PNG_COVER_OVERFLOW = (
    "L0QzBAAAjAMAAMkAAAIbVElUMgAAAB8AAAH//kMAYQBmAAAAAAAAAAAAAABEMwQAAAAAAV5UUEUxAAAABgBAAANBAEIAQ1RJ"
    "VGlzdHNURFJDAAAACwAAAzIw/wAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAD/AP//////////////"
    "//////////////////////////////////////////8CMzMzMzMzNQAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAASUQz"
    "AwAAAAAAclRJVDIAAAAIAAADQ292ZXJlZEFQSUMAAABWAAAAaW1hZ2UvcGVnAAMAiVBORw0KGgr+/wANSUhEUgAAAAIAAAAC"
    "CAMAiIiIiIiIAAAAAHL///////////////8bAAAAAAAAAAAAAAAAAAAAAAAAAAACMzMzMzMzNQAAAAAAAAAAAAAAAAAzMzM1"
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAABJRDMDAAAAAAByVElUMgAAAAgAAANDb3ZlcmVkQVBJQwAAAFYAAABpbWVn"
    "ZS9wZWcAAwCJUE5HDQoaCv7/AA1JSERSAAAAAgAAAAIIAwCIiIiIiIgAAAAAclRJVDIAAAD9///8Q292ZXJlZEFQSUMAAABW"
    "AAAAaW1hZ2UvcG5nAAMAiVBORw0KGgr+/wANSUhEUgAAAAIAAAACCAACCAIAAABQ1JoAAAAAAAAAHOHO20Pa/yiRUipeIkHE"
    "WMSdLpkXmklEMwMAAAAAAhtUSVQyAAAAHwAAAf/+QwBhAGYA6QAgANwAbgDvAGMAbwBkAGUAIABqJlRQRTEAAABBAAAAAAAA"
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
)


def main():
    base_flac, base_mp3, out = Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3])
    out.mkdir(parents=True, exist_ok=True)
    audio = mp3_audio(base_mp3)

    def write(name, data):
        (out / name).write_bytes(data)

    write("no-tags.mp3", audio)
    write("no-tags.flac", flac(base_flac))

    write(
        "id3v1-only.mp3",
        audio + id3v1("Old Song", "Old Artist", "Old Album", "1999", "old comment", 7, 17),
    )

    v23 = [
        text_frame(3, "TIT2", "Café Ünïcode ♪", 1),
        text_frame(3, "TPE1", "Björk", 1),
        text_frame(3, "TALB", "Médúlla", 1),
        text_frame(3, "TPE2", "Björk", 1),
        text_frame(3, "TYER", "2004", 1),
        text_frame(3, "TRCK", "3/12", 1),
        text_frame(3, "TPOS", "1/2", 1),
        text_frame(3, "TCON", "Electronic", 1),
        user_text(3, "REPLAYGAIN_TRACK_GAIN", "-4.20 dB", 1),
    ]
    write("id3v23-utf16.mp3", id3v2(3, v23) + audio)

    v24 = [
        text_frame(4, "TPE1", "A\0B\0C"),
        text_frame(4, "TIT2", "Trio"),
        text_frame(4, "TALB", "Album"),
        text_frame(4, "TPE2", "Various Artists"),
        user_text(4, "ALBUMARTIST", "Other Artists"),
        text_frame(4, "TDRC", "2020-05-17"),
        text_frame(4, "TRCK", "5"),
        user_text(4, "MOOD", "calm"),
        comment(4, "a plain comment"),
        comment(4, "-7.1 dB", description="iTunNORM"),
    ]
    write("id3v24-multi-artist.mp3", id3v2(4, v24) + audio)

    three_letter = [
        frame22("TT2", b"\x00Old Title"),
        frame22("TP1", b"\x00Old Artist"),
        frame22("TP2", b"\x00Old Band"),
        frame22("TAL", b"\x00Old Album"),
        frame22("TRK", b"\x003/10"),
        frame22("TPA", b"\x001/2"),
        frame22("TYE", b"\x001999"),
        frame22("TDA", b"\x000304"),
        frame22("TIM", b"\x001230"),
        frame22("TCO", b"\x00(17)"),
        frame22("TOR", b"\x001980"),
        frame22("COM", b"\x00eng\x00an old comment"),
        frame22("TXX", b"\x00MOOD\x00calm"),
        frame22("ULT", b"\x00eng\x00la la"),
        frame22("PIC", b"\x00PNG\x03\x00" + png()),
    ]
    write("id3v22.mp3", id3v2(2, three_letter) + audio)

    legacy = [
        text_frame(3, "TYER", "1999", 1),
        text_frame(3, "TDAT", "0304", 1),
        text_frame(3, "TIME", "1230", 1),
        text_frame(3, "TCON", "(17)(31)", 1),
        text_frame(3, "TSOP", "Sort Artist", 1),
        text_frame(3, "TRDA", "4th March", 1),
        text_frame(3, "TSIZ", "4096", 1),
    ]
    write("id3v23-legacy.mp3", id3v2(3, legacy) + audio)
    write("id3v24-genres.mp3", id3v2(4, [text_frame(4, "TCON", "17\0(4)Eurodisco\0Synthwave")]) + audio)

    both = [text_frame(4, "TIT2", "Real Title"), text_frame(4, "TPE1", "Real Artist")]
    write(
        "id3-v1-and-v2-disagree.mp3",
        id3v2(4, both) + audio + id3v1("Wrong Title", "Wrong Artist", "V1 Album", "1980", "", 1, 0),
    )

    good = text_frame(4, "TIT2", "Survivor")
    corrupt = b"TPE1" + syncsafe(900) + b"\x00\x00" + b"\x03partial"
    write("corrupt-frame.mp3", id3v2(4, [good, corrupt]) + audio)

    whole = id3v2(4, [good, text_frame(4, "TPE1", "Cut Off")]) + audio
    write("truncated-tag.mp3", whole[: len(id3v2(4, [good])) + 12])

    write(
        "flac-repeated-artist.flac",
        flac(
            base_flac,
            [
                "Title=Song",
                "artist=One",
                "ARTIST=Two",
                "Artist=Three",
                "ALBUM ARTIST=Band",
                "ALBUMARTIST=The Band",
                "TOTALTRACKS=10",
                "TRACKTOTAL=11",
                "TRACKNUMBER=2",
                "date=2001",
            ],
        ),
    )
    write(
        "custom-field.flac",
        flac(
            base_flac,
            [
                "MOOD=Calm",
                "MOOD=Peaceful",
                "Mood Ring=blue",
                "ReplayGain_Track_Gain=-1.00 dB",
                "COMMENT=hello",
            ],
        ),
    )
    write(
        "invalid-utf8.flac",
        flac(base_flac, ["TITLE=fine", b"ARTIST=bad\xff\xfename", "ALBUM=also fine"]),
    )

    image = png()
    write("cover-embedded.flac", flac(base_flac, ["TITLE=Covered"], [flac_picture(3, image)]))
    write("cover-back-only.flac", flac(base_flac, ["TITLE=Back"], [flac_picture(4, image)]))
    write(
        "cover-embedded.mp3",
        id3v2(3, [text_frame(3, "TIT2", "Covered"), apic(3, 3, image)]) + audio,
    )

    write(
        "mp3-v1-ape.mp3",
        id3v2(4, [text_frame(4, "TIT2", "Both Ends")])
        + audio
        + ape([("REPLAYGAIN_TRACK_GAIN", "-3.00 dB")])
        + id3v1("Both Ends", "", "", "2001", "", 1, 255),
    )
    write(
        "flac-picard-totals.flac",
        flac(base_flac, ["TITLE=Totals", "artist=One", "TRACKNUMBER=03", "TOTALTRACKS=10", "TRACKTOTAL=10"]),
    )
    write(
        "id3v24-variant-only.mp3",
        id3v2(4, [text_frame(4, "TIT2", "Variant"), user_text(4, "ALBUMARTIST", "Only Here")]) + audio,
    )

    unread = [
        text_frame(4, "TIT2", "Unread"),
        apic(4, 3, image),
        frame(4, "PRIV", b"aeri.example\x00\x01\x02\x03"),
        frame(4, "UFID", b"http://musicbrainz.org\x00" + b"f0f0f0f0-0000-4000-8000-000000000000"),
        frame(4, "POPM", b"listener@aeri.example\x00\xc4\x00\x00\x01\x00"),
        frame(4, "USLT", b"\x03eng\x00la la la"),
        frame(4, "WXXX", b"\x03home\x00http://aeri.example/"),
        frame(4, "GEOB", b"\x03text/plain\x00note.txt\x00a note\x00contents"),
    ]
    write("id3v24-unread-frames.mp3", id3v2(4, unread) + audio)

    in_front = id3v2(4, [text_frame(4, "TIT2", "From ID3v2"), text_frame(4, "TALB", "ID3v2 Album")])
    write("flac-with-id3v2.flac", in_front + flac(base_flac, ["TITLE=From FLAC"], [flac_picture(3, image)], padding=1024))

    picture = base64.b64encode(flac_picture(3, image)).decode("ascii")
    write("cover-in-comment.flac", flac(base_flac, ["TITLE=Comment Cover", "METADATA_BLOCK_PICTURE=" + picture]))

    write("png-cover-overflow.mp3", base64.b64decode(PNG_COVER_OVERFLOW))


main()
