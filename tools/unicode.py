#!/usr/bin/env python3
"""Writes the table of fux-vt/src/width.rs from Unicode's data files.

  tools/unicode.py fetch DIR    download the five files of the pinned release into DIR
  tools/unicode.py table DIR    print the table (paste it over the one in fux-vt/src/width.rs)
  tools/unicode.py test DIR     print fux-vt/tests/GraphemeBreakTest.txt, as kept in this repository

Run by hand when Unicode moves on: change RELEASE and the checksums here, fetch, paste, test.
Nothing is downloaded or read when fux is built or tested.
"""
import hashlib, pathlib, sys, urllib.request

RELEASE = "17.0.0"
FILES = {
    "ucd/auxiliary/GraphemeBreakProperty.txt": "d6b51d1d2ae5c33b451b7ed994b48f1f4dc62b2272a5831e7fd418514a6bae89",
    "ucd/auxiliary/GraphemeBreakTest.txt": "e2d134d2c52919bace503ebb6a551c1855fe1a1faec18478c78fff254a1793ec",
    "ucd/emoji/emoji-data.txt": "2cb2bb9455cda83e8481541ecf5b6dfda66a3bb89efa3fa7c5297eccf607b72b",
    "ucd/DerivedCoreProperties.txt": "24c7fed1195c482faaefd5c1e7eb821c5ee1fb6de07ecdbaa64b56a99da22c08",
    "ucd/EastAsianWidth.txt": "ea7ce50f3444a050333448dffef1cadd9325af55cbb764b4a2280faf52170a33",
}
# The order is fux-vt/src/width.rs's: a character's kind is the low four bits of its table entry.
KINDS = "Other CR LF Control Extend ZWJ Regional_Indicator Prepend SpacingMark L V T LV LVT".split()
CONSONANT, LINKER, EXTEND, PICTURE, EMOJI, COLUMN = 0x10, 0x20, 0x30, 0x40, 0x80, 0x100
WIDE, ROOM = 0x1000, 0x2000  # known while the table is made, and in it only as columns
SYLLABLES = range(0xAC00, 0xD7A4)  # LV and LVT, computed in fux-vt/src/width.rs


def read(folder, name):
    data = (pathlib.Path(folder) / name.split("/")[-1]).read_bytes()
    if hashlib.sha256(data).hexdigest() != FILES[name]:
        raise SystemExit(f"{name}: not the file of Unicode {RELEASE} this tool is pinned to")
    return data.decode()


def properties(text, wanted):
    """(first, last, value) for each line `first..last ; [property ;] value # category …` that
    `wanted` keeps; it is given the fields after the first, and the general category last."""
    for line in text.split("\n"):
        data, _, comment = line.partition("#")
        fields = [field.strip() for field in data.split(";")] + comment.split()[:1]
        if len(fields) >= 3 and (value := wanted(fields[1:])):
            first, _, last = fields[0].partition("..")
            yield int(first, 16), int(last or first, 16), value


def table(folder):
    bits = [0] * 0x110000

    def mark(name, wanted):
        for first, last, value in properties(read(folder, name), wanted):
            for c in range(first, last + 1):
                bits[c] |= value

    mark("ucd/auxiliary/GraphemeBreakProperty.txt", lambda f: KINDS.index(f[0]))
    # A mark that is no nonspacing or enclosing mark and no format character (the halfwidth
    # voiced marks, some Indic vowel signs) has a column of its own in every terminal.
    mark("ucd/auxiliary/GraphemeBreakProperty.txt", lambda f: f[0] == "Extend" and f[-1] not in ("Mn", "Me", "Cf") and ROOM)
    mark("ucd/DerivedCoreProperties.txt", lambda f: f[0] == "InCB" and {"Consonant": CONSONANT, "Linker": LINKER, "Extend": EXTEND}[f[1]])
    mark("ucd/emoji/emoji-data.txt", lambda f: {"Extended_Pictographic": PICTURE, "Emoji_Presentation": WIDE, "Emoji": EMOJI}.get(f[0]))
    mark("ucd/EastAsianWidth.txt", lambda f: f[0] in ("W", "F") and WIDE)
    # A regional indicator is half a flag: one column, so that a flag is two wherever it is drawn.
    for c in range(0x110000):
        if bits[c] & 0xF == KINDS.index("Regional_Indicator"):
            bits[c] &= ~WIDE
    # The columns a character adds to its cluster. Marks and joiners take no room, wide ones
    # neither (the voiced marks of kana), but for the few with ROOM (a skin tone too); nor do
    # the vowel and the final consonant of a Hangul syllable.
    none = [KINDS.index(kind) for kind in ("CR", "LF", "Control", "ZWJ", "V", "T")]
    for c, b in enumerate(bits):
        mark = b & 0xF == KINDS.index("Extend") and not b & ROOM
        bits[c] = b & 0xFF | COLUMN * (0 if mark else 2 if b & WIDE else 0 if b & 0xF in none else 1)
    for c in SYLLABLES:
        if bits[c] != (KINDS.index("LVT" if (c - 0xAC00) % 28 else "LV") | 2 * COLUMN):
            raise SystemExit(f"U+{c:04X} is not the syllable fux-vt/src/width.rs computes")
        bits[c] = COLUMN  # (shares the uniform COLUMN block)
    # Planes 2-16 have only CJK Ext B-I (0x20000..0x2fffe, 0x30000..0x3fffe) and Tags/VS (0xe0000..0xe1000).
    for c in range(0x20000, 0x110000):
        expected = (
            512 if (0x20000 <= c < 0x2FFFE or 0x30000 <= c < 0x3FFFE)
            else 52 if (0xE0020 <= c < 0xE0080 or 0xE0100 <= c < 0xE01F0)
            else 3 if 0xE0000 <= c < 0xE1000
            else 256
        )
        if bits[c] != expected:
            raise SystemExit(f"U+{c:04X}: unexpected plane >= 2 class {bits[c]} != {expected}")
    raw = bits[:0x20000]
    vals = sorted(set(raw))
    v2i = {v: i for i, v in enumerate(vals)}
    blocks, stage1, stage2 = {}, [], []
    for base in range(0, 0x20000, 64):
        blk = tuple(v2i[raw[base + j]] for j in range(64))
        if blk not in blocks:
            blocks[blk] = len(blocks)
            stage2.extend(blk)
        stage1.append(blocks[blk])
    if len(vals) > 256 or len(blocks) > 256:
        raise SystemExit(f"2-level table overflow: vals={len(vals)}, blocks={len(blocks)}")

    def emit(name, ty, items, per_line, comment):
        print(f"// A table written by tools/unicode.py from Unicode {RELEASE}: {comment}")
        print("#[rustfmt::skip]")
        print(f"const {name}: [{ty}; {len(items)}] = [")
        for i in range(0, len(items), per_line):
            print("    " + ", ".join(str(x) for x in items[i : i + per_line]) + ",")
        print("];")

    emit("VALS", "u16", vals, 16, "distinct character classes in planes 0 and 1.")
    emit("STAGE1", "u8", stage1, 32, "64-codepoint block index for planes 0 and 1.")
    emit("STAGE2", "u8", stage2, 32, "deduplicated 64-codepoint blocks of indices into VALS.")


if __name__ == "__main__":
    if len(sys.argv) != 3 or sys.argv[1] not in ("fetch", "table", "test"):
        raise SystemExit(__doc__)
    if sys.argv[1] == "fetch":
        pathlib.Path(sys.argv[2]).mkdir(parents=True, exist_ok=True)
        for name in FILES:
            data = urllib.request.urlopen(f"https://www.unicode.org/Public/{RELEASE}/{name}").read()
            (pathlib.Path(sys.argv[2]) / name.split("/")[-1]).write_bytes(data)
            read(sys.argv[2], name)
    elif sys.argv[1] == "table":
        table(sys.argv[2])
    else:
        sys.stdout.write(read(sys.argv[2], "ucd/auxiliary/GraphemeBreakTest.txt"))
