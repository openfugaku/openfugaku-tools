"""Outlines of Geist as compact tables for the camera (needs fontTools).

  font.py Geist-variable.ttf font.generated.h

The regular weight holds the outlines. The bold one exists for a few characters only and is stored as the difference of
each point, so both weights must have the same points.
"""

import pathlib
import sys
from typing import Any

from fontTools.pens.recordingPen import DecomposingRecordingPen  # ty: ignore[import-not-found]
from fontTools.ttLib import TTFont  # ty: ignore[import-not-found]
from fontTools.varLib.instancer import instantiateVariableFont  # ty: ignore[import-not-found]

Point = tuple[float, float]
Flagged = tuple[
    Point, int
]  # flag: 0 start, 1 point on the line, 2 control point of the curve

WEIGHTS = [500, 640]
# Only these characters exist in bold (shutter speed, aperture, ISO, program, FS1); their points come first.
BOLD = set('0123456789/.,fFISOAHLPMCTBUEs+-\u00b1"')
GERMAN = "\u00c4\u00d6\u00dc\u00e4\u00f6\u00fc\u00df"
OTHERS = "ÄÖÜäöüßéèêàâçôûùîïëñóíáú°±×µ²³·–—…•’‘“”„«»©®™∞→←↑↓−÷¿¡"
LATIN = {chr(code) for code in range(0x20, 0x7F)} | set(OTHERS)
CHARACTERS = sorted(BOLD) + sorted(LATIN - BOLD)
KERNING_FROM = 26  # smaller pairs are dropped, in 1/1000 em


def tables(font: TTFont, tag: str, feature: str) -> list[Any]:
    """The lookup tables of a feature of GSUB or GPOS."""
    table: Any = getattr(font[tag], "table")  # noqa: B009
    found = []
    for record in table.FeatureList.FeatureRecord:
        if record.FeatureTag == feature:
            for number in record.Feature.LookupListIndex:
                found += [
                    getattr(t, "ExtSubTable", t)
                    for t in table.LookupList.Lookup[number].SubTable
                ]
    return found


def outline(value: list[tuple[str, Any]]) -> list[Flagged]:
    points: list[Flagged] = []
    start = (0.0, 0.0)
    for operation, arguments in value:
        if operation == "moveTo":
            start = arguments[0]
            points.append((start, 0))
        elif operation == "lineTo":
            points.append((arguments[0], 1))
        elif operation == "qCurveTo":
            curve = list(arguments)
            if curve[-1] is None:  # contour without a point on the curve
                curve.pop()
                last, first = curve[-1], curve[0]
                start = ((last[0] + first[0]) / 2, (last[1] + first[1]) / 2)
                points.append((start, 0))
                curve.append(start)
            points += [(point, 2) for point in curve[:-1]]
            points.append((curve[-1], 1))
        elif operation == "closePath":
            if points[-1][0] != start:
                points.append((start, 1))
        else:
            raise SystemExit(f"unexpected outline command {operation}")
    return points


def pair_kerning(font: TTFont, names: dict[int, str]) -> list[tuple[int, int, int]]:
    characters: dict[str, str] = {}
    for character in CHARACTERS:
        characters.setdefault(names[ord(character)], character)
    pairs: dict[tuple[str, str], int] = {}

    def add(first: str, second: str, value: object) -> None:
        if first in characters and second in characters:
            pairs.setdefault(
                (characters[first], characters[second]),
                getattr(value, "XAdvance", 0) or 0,
            )

    for table in tables(font, "GPOS", "kern"):
        if table.LookupType != 2:
            continue
        for index, first in enumerate(table.Coverage.glyphs):
            if table.Format == 1:
                for record in table.PairSet[index].PairValueRecord:
                    add(first, record.SecondGlyph, record.Value1)
            elif first in characters:
                row = table.Class1Record[table.ClassDef1.classDefs.get(first, 0)]
                for second in characters:
                    add(
                        first,
                        second,
                        row.Class2Record[
                            table.ClassDef2.classDefs.get(second, 0)
                        ].Value1,
                    )

    def wanted(first: str, second: str, value: int) -> bool:
        # no kerning for other accents: saves 1 KB
        known = all(ord(c) < 128 or c in GERMAN for c in (first, second))
        letters = first.isalpha() and (second.isalpha() or second in ".,-")
        return known and letters and abs(value) >= KERNING_FROM

    return sorted(
        (ord(a), ord(b), int(v)) for (a, b), v in pairs.items() if wanted(a, b, v)
    )


def stream(points: list[Flagged], short: int) -> str:
    """One bit stream per character: 2 bits flag, then per axis the distance to the point before: 0 = none, 10 + short
    bits, 11 + 11 bits."""
    bits = ""
    before = (0, 0)
    for (x, y), flag in points:
        point = (round(x), round(y))
        bits += f"{flag:02b}"
        for delta in (point[0] - before[0], point[1] - before[1]):
            if not delta:
                bits += "0"
            elif -(1 << short - 1) <= delta < 1 << short - 1:
                bits += "10" + format(delta & (1 << short) - 1, f"0{short}b")
            else:
                bits += "11" + format(delta & 2047, "011b")
        before = point
    return bits


def header(source: str) -> str:
    outlines: list[list[list[Flagged]]] = []
    widths: list[list[int]] = []
    kerning: list[tuple[int, int, int]] = []
    for weight in WEIGHTS:
        font = instantiateVariableFont(TTFont(source), {"wght": weight})
        names, glyphs = font.getBestCmap(), font.getGlyphSet()
        tabular = {}
        for table in tables(font, "GSUB", "tnum"):
            tabular.update(getattr(table, "mapping", {}))
        shapes, advances = [], []
        for character in CHARACTERS:
            name = names[ord(character)]
            if character.isdigit():
                name = tabular.get(name, name)
            pen = DecomposingRecordingPen(glyphs)
            glyphs[name].draw(pen)
            shapes.append(outline(pen.value))
            advances.append(font["hmtx"][name][0])
        outlines.append(shapes)
        widths.append(advances)
        kerning = kerning or pair_kerning(font, names)
    regular, bold = outlines
    for character, a, b in zip(CHARACTERS, regular, bold, strict=True):
        if [flag for _, flag in a] != [flag for _, flag in b]:
            raise SystemExit(f"the weights of {character!r} have different points")

    rows, start = [], 0
    for index, character in enumerate(CHARACTERS):
        width = (widths[0][index], widths[1 if character in BOLD else 0][index])
        rows.append((ord(character), width, start, regular[index]))
        start += len(regular[index])
    rows.sort(key=lambda row: row[0])
    short = min(
        range(4, 10),
        key=lambda k: sum((len(stream(row[3], k)) + 7) // 8 for row in rows),
    )

    lines = [
        "// generated by font.py from Geist (SIL OFL 1.1, see Geist-OFL.txt); do not edit"
    ]
    # start: number of the first point, stream: place in PB
    lines.append(
        "typedef struct { unsigned short code, width[2], start, count, stream; } Glyph;"
    )
    lines.append(f"static const Glyph GL[{len(rows)}]={{")
    packed = bytearray()
    for code, width, first, points in rows:
        lines.append(
            f"{{{code},{{{width[0]},{width[1]}}},{first},{len(points)},{len(packed)}}},"
        )
        bits = stream(points, short)
        bits += "0" * (-len(bits) % 8)
        packed += bytes(int(bits[i : i + 8], 2) for i in range(0, len(bits), 8))
    lines.append("};")
    lines.append("// points: see stream() in font.py")
    lines.append(f"#define SHORT {short}")
    lines.append(f"#define MAX_POINTS {max(len(row[3]) for row in rows)}")
    lines.append(f"static const unsigned char PB[{len(packed)}]={{")
    lines.append(",".join(map(str, packed)))
    lines.append("};")
    lines.append("// difference of the bold weight")
    differences = [
        (round(b[0]) - round(a[0]), round(b[1]) - round(a[1]))
        for index in range(len(BOLD))
        for (a, _), (b, _) in zip(regular[index], bold[index], strict=True)
    ]
    if any(abs(value) > 127 for pair in differences for value in pair):
        raise SystemExit("a point of the bold weight is too far away")
    lines.append(f"#define DKN {len(differences)}")
    lines.append("static const signed char DK[DKN][2]={")
    lines.append(",".join(f"{{{x},{y}}}" for x, y in differences))
    lines.append("};")
    pairs = ",".join(f"{{{a},{b},{max(-127, min(127, v))}}}" for a, b, v in kerning)
    lines.append("typedef struct { unsigned char a,b; signed char v; } Kern;")
    lines.append(f"static const Kern KERN[{len(kerning)}]={{{pairs}}};")
    return "\n".join(lines) + "\n"


def main() -> None:
    pathlib.Path(sys.argv[2]).write_text(header(sys.argv[1]))


if __name__ == "__main__":
    main()
