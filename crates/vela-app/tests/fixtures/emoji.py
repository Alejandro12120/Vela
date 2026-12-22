#!/usr/bin/env python3
"""Writes emoji.ttf, the colour emoji font of `src/font_tests.rs`.

It has the glyphs that matter there: a few emoji and, as in Noto Color Emoji,
the digits, the space, `#` and `*`. Every glyph is a square. Rune looks for its
Linux emoji font by the name Noto Color Emoji, so the test font takes it, and
contains nothing of the real one. Needs fontTools:

    python3 crates/vela-app/tests/fixtures/emoji.py
"""

from pathlib import Path

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen

CHARACTERS = [*map(ord, "0123456789 #*"), 0x200D, 0x20E3, 0xFE0F, 0x1F600, 0x1F680]
NAMES = {code: f"u{code:04X}" for code in CHARACTERS}


def square(size):
    pen = TTGlyphPen(None)
    if size:
        pen.moveTo((100, 0))
        pen.lineTo((100, size))
        pen.lineTo((100 + size, size))
        pen.lineTo((100 + size, 0))
        pen.closePath()
    return pen.glyph()


font = FontBuilder(1000, isTTF=True)
font.setupGlyphOrder([".notdef", *NAMES.values()])
font.setupCharacterMap(NAMES)
font.setupGlyf(
    {".notdef": square(500)}
    | {name: square(0 if code == 0x20 else 800) for code, name in NAMES.items()}
)
font.setupHorizontalMetrics({name: (1250, 100) for name in font.font.getGlyphOrder()})
font.setupHorizontalHeader(ascent=950, descent=-250)
font.setupNameTable({"familyName": "Noto Color Emoji", "styleName": "Regular"})
font.setupOS2(sTypoAscender=950, sTypoDescender=-250, usWinAscent=950, usWinDescent=250)
font.setupPost(isFixedPitch=1)
font.setupCOLR({name: [(name, 0)] for code, name in NAMES.items() if code != 0x20})
font.setupCPAL([[(1.0, 0.8, 0.0, 1.0)]])
font.font["head"].created = font.font["head"].modified = 0
font.font.recalcTimestamp = False
font.save(Path(__file__).with_name("emoji.ttf"))
