"""Write XML-equivalent rewrites of an OOXML package: same infoset, different serialization."""
import sys, zipfile, re
src, outdir = sys.argv[1], sys.argv[2]
base = src.rsplit('/',1)[-1].rsplit('.',1)
PREFIXES = {"p":"pml","a":"dml","r":"rel","w":"wml","x":"sml"}
def reprefix(s):
    for old, new in PREFIXES.items():
        s = re.sub(rf'(</?){old}:', rf'\1{new}:', s)
        s = re.sub(rf'xmlns:{old}=', f'xmlns:{new}=', s)
        s = re.sub(rf'(\s){old}:([A-Za-z0-9]+=)', rf'\1{new}:\2', s)
    return s
def squote(s):
    return re.sub(r'(<[^!?][^>]*>)', lambda m: re.sub(r'="([^"\']*)"', r"='\1'", m.group(1)), s)
def spaced(s):
    # newline+tab between attributes, spaces around '='
    return re.sub(r'(<[^!?/][^>]*>)', lambda m: re.sub(r'"\s+(?=[A-Za-z_:])', '"\n\t', m.group(1).replace('="', ' = "')), s)
def comments(s):
    # comment before every element start (outside the prolog) and a fake element inside one comment
    s = re.sub(r'(<(?![?!/]))', r'<!-- c -->\1', s)
    return s.replace('<!-- c -->', '<!-- <p:sp><a:t>FAKE</a:t></p:sp> -->', 1)
def charref(s):
    # text content written as numeric character references
    return re.sub(r'(<(?:a|w|x|wml|dml):t(?:\s[^>]*)?>)([^<]+)(<)', lambda m: m.group(1)+''.join(f'&#{ord(c)};' for c in m.group(2))+m.group(3), s)
for name, fn in [("prefix", reprefix), ("squote", squote), ("spaced", spaced), ("comments", comments), ("charref", charref)]:
    zin = zipfile.ZipFile(src)
    dst = f"{outdir}/{base[0]}__{name}.{base[1]}"
    z = zipfile.ZipFile(dst, "w", zipfile.ZIP_DEFLATED)
    for it in zin.infolist():
        data = zin.read(it.filename)
        if it.filename.endswith(".xml") and not it.filename.endswith(".rels") and "[Content_Types]" not in it.filename:
            s = data.decode("utf-8")
            head = ""
            if s.startswith("<?xml"):
                head, s = s.split("?>", 1); head += "?>"
            data = (head + fn(s)).encode("utf-8")
        z.writestr(it, data)
    z.close()
    print(dst)
