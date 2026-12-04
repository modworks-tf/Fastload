"""Builds assets/icons.ttf: the Font Awesome Free solid glyphs Fastload uses,
renamed (the OFL reserves "Font Awesome" for the original), with its
copyright and license notices kept."""
import sys
from fontTools import subset
from fontTools.ttLib import TTFont

source, output, unicodes = sys.argv[1], sys.argv[2], sys.argv[3]
options = subset.Options()
options.flavor = None
options.name_IDs = ["*"]
options.name_languages = ["*"]
options.layout_features = []
options.hinting = False
options.notdef_outline = True
font = TTFont(source)
subsetter = subset.Subsetter(options)
subsetter.populate(unicodes=[int(u, 16) for u in unicodes.split(",")])
subsetter.subset(font)
name = "Fastload Icons"
for record in font["name"].names:
    if record.nameID in (1, 4, 16):
        record.string = name
    elif record.nameID == 3:
        record.string = name + " (subset of Font Awesome Free 7.3.1)"
    elif record.nameID == 6:
        record.string = "FastloadIcons"
font.flavor = None
font.save(output)
print(sorted(hex(c) for c in font.getBestCmap()))
for record in font["name"].names:
    if record.nameID in (0, 1, 3, 13, 14):
        print(record.nameID, str(record)[:120])
