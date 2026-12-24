"""Turns ECMA-376's presetShapeDefinitions.xml into the compact text that Bex embeds.

    python presets.py presetShapeDefinitions.xml > presets.txt

The XML file belongs to the standard: ECMA-376, 5th edition, part 1, "OfficeOpenXML-DrawingMLGeometries.zip". The copy
used here is the one that Apache POI carries under the Apache Licence 2.0
(poi-ooxml/src/main/resources/org/apache/poi/sl/draw/geom/presetShapeDefinitions.xml).

One shape per line, fields separated by '|':
    name | adjust values "name value;..." | guides "name formula;..." | text rectangle "l t r b" | path | path ...
A path is "w h fill stroke" (0 where absent; fill: n(orm), 0 (none), l(ighten), L(ightenLess), d(arken), D(arkenLess);
stroke: 1 or 0), then commands: M x y, L x y, A wR hR stAng swAng, Q 2 points, C 3 points, Z.
"""
import sys
import xml.etree.ElementTree as ET

NS = "{http://schemas.openxmlformats.org/drawingml/2006/main}"
FILL = {None: "n", "norm": "n", "none": "0", "lighten": "l", "lightenLess": "L", "darken": "d", "darkenLess": "D"}
COMMANDS = {"moveTo": "M", "lnTo": "L", "quadBezTo": "Q", "cubicBezTo": "C"}


def guides(parent):
    if parent is None:
        return []
    return [(g.get("name"), " ".join(g.get("fmla").split())) for g in parent.findall(NS + "gd")]


def path(p):
    out = [p.get("w", "0"), p.get("h", "0"), FILL[p.get("fill")], "0" if p.get("stroke") in ("0", "false") else "1"]
    for c in p:
        tag = c.tag.removeprefix(NS)
        if tag == "close":
            out.append("Z")
        elif tag == "arcTo":
            out += ["A", c.get("wR"), c.get("hR"), c.get("stAng"), c.get("swAng")]
        else:
            out.append(COMMANDS[tag])
            for pt in c.findall(NS + "pt"):
                out += [pt.get("x"), pt.get("y")]
    return " ".join(out)


seen = set()
for shape in ET.parse(sys.argv[1]).getroot():
    name = shape.tag
    if name in seen:
        continue
    seen.add(name)
    rect = shape.find(NS + "rect")
    if name == "pie":
        # The standard's file has the names of these two sides swapped, which leaves no room for text.
        rect.set("t", "it")
        rect.set("r", "ir")
    fields = [
        name,
        ";".join(f"{n} {f.removeprefix('val ')}" for n, f in guides(shape.find(NS + "avLst"))),
        ";".join(f"{n} {f}" for n, f in guides(shape.find(NS + "gdLst"))),
        " ".join(rect.get(k) for k in "ltrb") if rect is not None else "l t r b",
    ] + [path(p) for p in shape.find(NS + "pathLst")]
    print("|".join(fields))
