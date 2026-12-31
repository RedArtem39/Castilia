"""Generate src/js/unicode_tables.rs from ICU's ppucd.txt (Unicode 17) for RegExp property escapes."""
import sys, re
D = sys.argv[1]
OUT = sys.argv[2]
N = 0x110000
BINARY = ["ASCII_Hex_Digit","Alphabetic","Bidi_Control","Bidi_Mirrored","Case_Ignorable","Cased","Changes_When_Casefolded","Changes_When_Casemapped","Changes_When_Lowercased","Changes_When_NFKC_Casefolded","Changes_When_Titlecased","Changes_When_Uppercased","Dash","Default_Ignorable_Code_Point","Deprecated","Diacritic","Emoji","Emoji_Component","Emoji_Modifier","Emoji_Modifier_Base","Emoji_Presentation","Extended_Pictographic","Extender","Grapheme_Base","Grapheme_Extend","Hex_Digit","IDS_Binary_Operator","IDS_Trinary_Operator","ID_Continue","ID_Start","Ideographic","Join_Control","Logical_Order_Exception","Lowercase","Math","Noncharacter_Code_Point","Pattern_Syntax","Pattern_White_Space","Quotation_Mark","Radical","Regional_Indicator","Sentence_Terminal","Soft_Dotted","Terminal_Punctuation","Unified_Ideograph","Uppercase","Variation_Selector","White_Space","XID_Continue","XID_Start"]
lines = open(f"{D}/ppucd.txt", encoding="utf-8").read().split("\n")
short2long = {}
long2short = {}
gc_alias = {}   # alias -> short
sc_alias = {}
for l in lines:
    p = l.split(";")
    if p[0] == "property" and p[1] == "Binary":
        if p[2]:
            short2long[p[2]] = p[3]
        long2short[p[3]] = p[2] or p[3]
    if p[0] == "value" and p[1] == "gc":
        for a in p[2:]:
            gc_alias[a] = p[2]
    if p[0] == "value" and p[1] == "sc":
        for a in p[2:]:
            sc_alias[a] = p[2]
binset = set(BINARY)
def blong(name):
    return short2long.get(name, name)

def parse_props(fields):
    d = {}
    for f in fields:
        if not f:
            continue
        if "=" in f:
            k, v = f.split("=", 1)
            d[k] = v
        elif f.startswith("-"):
            d[blong(f[1:])] = False
        else:
            d[blong(f)] = True
    return d

defaults = {}
gc = ["Cn"] * N
sc = ["Zzzz"] * N
scx = [None] * N
bins = {b: bytearray(N) for b in BINARY}
def apply(lo, hi, props, base):
    full = dict(base)
    full.update(props)
    g = full.get("gc", "Cn"); s = full.get("sc", "Zzzz"); x = full.get("scx")
    xs = None if x is None or x == "<script>" else x
    for cp in range(lo, hi + 1):
        gc[cp] = g; sc[cp] = s; scx[cp] = xs
    for b in BINARY:
        v = 1 if full.get(b, False) else 0
        arr = bins[b]
        if hi - lo > 64:
            arr[lo:hi + 1] = bytes([v]) * (hi - lo + 1)
        else:
            for cp in range(lo, hi + 1):
                arr[cp] = v
def rng(r):
    if ".." in r:
        a, b = r.split("..")
        return int(a, 16), int(b, 16)
    return int(r, 16), int(r, 16)
block = {}
for l in lines:
    p = l.split(";")
    t = p[0]
    if t == "defaults":
        defaults = parse_props(p[2:])
        apply(0, N - 1, {}, defaults)
    elif t == "block":
        lo, hi = rng(p[1])
        block = dict(defaults); block.update(parse_props(p[2:]))
        apply(lo, hi, {}, block)
        blockrange = (lo, hi)
    elif t == "cp":
        lo, hi = rng(p[1])
        apply(lo, hi, parse_props(p[2:]), block if blockrange[0] <= lo <= blockrange[1] else defaults)
    elif t == "unassigned":
        lo, hi = rng(p[1])
        base = dict(defaults)
        # block-level values other than gc/sc remain (e.g. Noncharacter, Default_Ignorable)
        apply(lo, hi, parse_props(p[2:]), base)

def ranges(pred):
    out = []
    start = None
    for cp in range(N):
        if pred(cp):
            if start is None:
                start = cp
        elif start is not None:
            out.append((start, cp - 1)); start = None
    if start is not None:
        out.append((start, N - 1))
    return out
def ranges_from(arr):
    return ranges(lambda cp: arr[cp])

tables = {}
GROUPS = {"L": ["Lu","Ll","Lt","Lm","Lo"], "LC": ["Lu","Ll","Lt"], "M": ["Mn","Mc","Me"], "N": ["Nd","Nl","No"], "P": ["Pc","Pd","Ps","Pe","Pi","Pf","Po"], "S": ["Sm","Sc","Sk","So"], "Z": ["Zs","Zl","Zp"], "C": ["Cc","Cf","Cs","Co","Cn"]}
gcvals = sorted(set(gc))
for v in gcvals:
    tables["gc=" + v] = ranges(lambda cp, v=v: gc[cp] == v)
for g, members in GROUPS.items():
    ms = set(members)
    tables["gc=" + g] = ranges(lambda cp: gc[cp] in ms)
scs = sorted(set(sc_alias.values()))
# build per-script lists in one pass
from collections import defaultdict
scpos = defaultdict(list); scxpos = defaultdict(list)
for cp in range(N):
    scpos[sc[cp]].append(cp)
    xs = scx[cp].split() if scx[cp] else [sc[cp]]
    for x in xs:
        scxpos[x].append(cp)
def to_ranges(cps):
    out = []
    for cp in cps:
        if out and out[-1][1] == cp - 1:
            out[-1][1] = cp
        else:
            out.append([cp, cp])
    return [tuple(r) for r in out]
for s in scs:
    tables["sc=" + s] = to_ranges(scpos.get(s, []))
    tables["scx=" + s] = to_ranges(scxpos.get(s, []))
for b in BINARY:
    tables[b] = ranges_from(bins[b])
# case folding (C + S): simple case folding
fold = {}
for l in open(f"{D}/CaseFolding.txt", encoding="utf-8"):
    l = l.split("#")[0].strip()
    if not l:
        continue
    c, st, m = [x.strip() for x in l.split(";")[:3]]
    if st in ("C", "S"):
        fold[int(c, 16)] = int(m, 16)
# emoji properties of strings
strprops = defaultdict(list)
def emoji_file(path):
    for l in open(path, encoding="utf-8"):
        l = l.split("#")[0].strip()
        if not l:
            continue
        f = [x.strip() for x in l.split(";")]
        cps, prop = f[0], f[1]
        if ".." in cps:
            a, b = rng(cps)
            for cp in range(a, b + 1):
                strprops[prop].append((cp,))
        else:
            strprops[prop].append(tuple(int(x, 16) for x in cps.split()))
emoji_file(f"{D}/emoji-sequences.txt")
emoji_file(f"{D}/emoji-zwj-sequences.txt")
allrgi = []
for k in ["Basic_Emoji","Emoji_Keycap_Sequence","RGI_Emoji_Flag_Sequence","RGI_Emoji_Modifier_Sequence","RGI_Emoji_Tag_Sequence","RGI_Emoji_ZWJ_Sequence"]:
    allrgi += strprops[k]
strprops["RGI_Emoji"] = allrgi

# ---- emit ----
flat = []
index = []
for name in sorted(tables):
    rs = tables[name]
    index.append((name, len(flat) // 2, len(rs)))
    for a, b in rs:
        flat += [a, b]
o = open(OUT, "w")
o.write("//! Unicode 17.0 property tables for RegExp property escapes and case folding.\n//! Generated from ICU 78 `ppucd.txt`, `CaseFolding.txt` and the emoji sequence files by tools/gen_unicode.py; do not edit.\n\n")
o.write("pub static RANGES: [u32; %d] = [\n" % len(flat))
for i in range(0, len(flat), 16):
    o.write("    " + ", ".join("0x%x" % x for x in flat[i:i+16]) + ",\n")
o.write("];\n\n")
o.write("/// (property, first range, range count); names are `gc=Lu`, `sc=Latn`, `scx=Latn` or a binary property's long name.\n")
o.write("pub static INDEX: [(&str, u32, u32); %d] = [\n" % len(index))
for n, s, c in index:
    o.write('    ("%s", %d, %d),\n' % (n, s, c))
o.write("];\n\n")
def alias_table(name, d):
    o.write("pub static %s: [(&str, &str); %d] = [\n" % (name, len(d)))
    for k in sorted(d):
        o.write('    ("%s", "%s"),\n' % (k, d[k]))
    o.write("];\n\n")
alias_table("GC_ALIASES", gc_alias)
alias_table("SC_ALIASES", sc_alias)
bal = {}
for b in BINARY:
    bal[b] = b
    s = long2short.get(b)
    if s and s != b:
        bal[s] = b
bal["Any"] = "Any"; bal["ASCII"] = "ASCII"; bal["Assigned"] = "Assigned"
alias_table("BINARY_ALIASES", bal)
fl = sorted(fold.items())
o.write("/// Simple case folding (CaseFolding.txt statuses C and S).\npub static FOLD: [(u32, u32); %d] = [\n" % len(fl))
for i in range(0, len(fl), 8):
    o.write("    " + ", ".join("(0x%x, 0x%x)" % p for p in fl[i:i+8]) + ",\n")
o.write("];\n\n")
# string properties: flattened sequences terminated by 0
names = ["Basic_Emoji","Emoji_Keycap_Sequence","RGI_Emoji","RGI_Emoji_Flag_Sequence","RGI_Emoji_Modifier_Sequence","RGI_Emoji_Tag_Sequence","RGI_Emoji_ZWJ_Sequence"]
seqflat = []
sidx = []
for n in names:
    start = len(seqflat)
    for s in strprops[n]:
        seqflat += list(s) + [0]
    sidx.append((n, start, len(seqflat) - start))
o.write("/// Properties of strings: code point sequences, each followed by 0.\npub static SEQS: [u32; %d] = [\n" % len(seqflat))
for i in range(0, len(seqflat), 16):
    o.write("    " + ", ".join("0x%x" % x for x in seqflat[i:i+16]) + ",\n")
o.write("];\n\npub static STRING_PROPS: [(&str, u32, u32); %d] = [\n" % len(sidx))
for n, s, c in sidx:
    o.write('    ("%s", %d, %d),\n' % (n, s, c))
o.write("];\n")
o.close()
print(len(flat)//2, "ranges", len(index), "tables", len(fl), "folds", len(seqflat), "seq words")
