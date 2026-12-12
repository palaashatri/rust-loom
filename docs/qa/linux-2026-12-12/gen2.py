"""Corpus v2: tracked changes, structural hostility, zip/XML bombs (DOCX/PPTX/XLSX)."""
import sys, os, zipfile, re, io
from docx import Document
from pptx import Presentation
from pptx.util import Inches
import openpyxl
out = sys.argv[1]; os.makedirs(out, exist_ok=True)
W = 'xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"'

def base_docx(path, n=1):
    d = Document()
    for i in range(n): d.add_paragraph(f"Para {i}")
    d.save(path)

def patch(src, dst, fn, extra=None, compress=zipfile.ZIP_DEFLATED):
    zin = zipfile.ZipFile(src)
    zout = zipfile.ZipFile(dst, "w", compress)
    for it in zin.infolist():
        data = zin.read(it.filename)
        new = fn(it.filename, data)
        if new is not None: zout.writestr(it.filename, new)
    for name, data in (extra or {}).items(): zout.writestr(name, data)
    zout.close()

def body_replace(name, inner):
    def f(fn, data):
        if fn == "word/document.xml":
            s = data.decode()
            s = re.sub(r"<w:body>.*?(<w:sectPr)", lambda m: "<w:body>" + inner + m.group(1), s, flags=re.S)
            return s.encode()
        return data
    base_docx("/tmp/_b.docx"); patch("/tmp/_b.docx", f"{out}/{name}.docx", f)

R = lambda t: f'<w:r><w:t xml:space="preserve">{t}</w:t></w:r>'
A = 'w:id="{i}" w:author="Reviewer" w:date="2026-01-01T00:00:00Z"'
# --- tracked changes as Word writes them
body_replace("tc_ins_del", f'<w:p>{R("Kept ")}<w:ins {A.format(i=1)}>{R("inserted")}</w:ins><w:del {A.format(i=2)}><w:r><w:delText>deleted</w:delText></w:r></w:del></w:p>')
body_replace("tc_new_paragraph", f'<w:p><w:pPr><w:rPr><w:ins {A.format(i=1)}/></w:rPr></w:pPr>{R("first")}</w:p><w:p><w:ins {A.format(i=2)}>{R("typed after Enter")}</w:ins></w:p>')
body_replace("tc_para_format", f'<w:p><w:pPr><w:jc w:val="center"/><w:pPrChange {A.format(i=1)}><w:pPr/></w:pPrChange></w:pPr>{R("centred with tracking")}</w:p>')
body_replace("tc_run_format", f'<w:p><w:r><w:rPr><w:b/><w:rPrChange {A.format(i=1)}><w:rPr/></w:rPrChange></w:rPr><w:t>bolded with tracking</w:t></w:r></w:p>')
body_replace("tc_move", f'<w:p><w:moveFromRangeStart {A.format(i=1)} w:name="move1"/><w:moveFrom {A.format(i=2)}>{R("moved text")}</w:moveFrom><w:moveFromRangeEnd w:id="1"/></w:p><w:p><w:moveToRangeStart {A.format(i=3)} w:name="move1"/><w:moveTo {A.format(i=4)}>{R("moved text")}</w:moveTo><w:moveToRangeEnd w:id="3"/></w:p>')
body_replace("tc_style_change", f'<w:p><w:pPr><w:pStyle w:val="Heading1"/><w:pPrChange {A.format(i=1)}><w:pPr><w:pStyle w:val="Normal"/></w:pPr></w:pPrChange></w:pPr>{R("made a heading with tracking")}</w:p>')
body_replace("tc_table_row_ins", f'<w:tbl><w:tblPr><w:tblW w:w="0" w:type="auto"/></w:tblPr><w:tblGrid><w:gridCol w:w="4000"/></w:tblGrid><w:tr><w:tc><w:p>{R("r1")}</w:p></w:tc></w:tr><w:tr><w:trPr><w:ins {A.format(i=1)}/></w:trPr><w:tc><w:p><w:ins {A.format(i=2)}>{R("new row")}</w:ins></w:p></w:tc></w:tr></w:tbl><w:p/>')
body_replace("tc_numbering_change", f'<w:p><w:pPr><w:pStyle w:val="ListBullet"/><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/><w:ins {A.format(i=1)}/></w:numPr></w:pPr>{R("bulleted with tracking")}</w:p>')
# --- other everyday constructs
body_replace("sdt_toc", '<w:sdt><w:sdtPr><w:docPartObj><w:docPartGallery w:val="Table of Contents"/><w:docPartUnique/></w:docPartObj></w:sdtPr><w:sdtContent><w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> TOC \\o "1-3" \\h \\z \\u </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r>'+R("Heading 1\t1")+'<w:r><w:fldChar w:fldCharType="end"/></w:r></w:p></w:sdtContent></w:sdt><w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr>'+R("Heading 1")+'</w:p>')
body_replace("sdt_plain", '<w:sdt><w:sdtPr><w:alias w:val="Name"/><w:text/></w:sdtPr><w:sdtContent><w:p>'+R("content control text")+'</w:p></w:sdtContent></w:sdt><w:p><w:sdt><w:sdtPr><w:date/></w:sdtPr><w:sdtContent>'+R("1/1/2026")+'</w:sdtContent></w:sdt></w:p>')
body_replace("fields_page", '<w:p><w:fldSimple w:instr=" PAGE ">'+R("1")+'</w:fldSimple>'+R(" of ")+'<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText> NUMPAGES </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r>'+R("3")+'<w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>')
body_replace("tabs_leaders", '<w:p><w:pPr><w:tabs><w:tab w:val="right" w:leader="dot" w:pos="9000"/></w:tabs></w:pPr>'+R("Chapter")+'<w:r><w:tab/></w:r>'+R("12")+'</w:p>')
body_replace("columns2", '<w:p>'+R("two column text "*200)+'</w:p><w:p><w:pPr><w:sectPr><w:cols w:num="2" w:space="720"/></w:sectPr></w:pPr></w:p>')
body_replace("bookmarks_xref", '<w:p><w:bookmarkStart w:id="0" w:name="_Ref1"/>'+R("Target")+'<w:bookmarkEnd w:id="0"/></w:p><w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText> REF _Ref1 \\h </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r>'+R("Target")+'<w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>')
body_replace("softhyphen_nbsp", '<w:p><w:r><w:t>co</w:t><w:softHyphen/><w:t>operate</w:t><w:noBreakHyphen/><w:t>x</w:t><w:sym w:font="Wingdings" w:char="F0FC"/><w:br w:type="column"/><w:cr/><w:t>after</w:t></w:r></w:p>')
body_replace("textbox_vml", '<w:p><w:r><w:pict><v:shape xmlns:v="urn:schemas-microsoft-com:vml" style="width:100pt;height:50pt"><v:textbox><w:txbxContent><w:p>'+R("in textbox")+'</w:p></w:txbxContent></v:textbox></v:shape></w:pict></w:r></w:p>')
# --- structural hostility
def nested_tbl(depth):
    s = '<w:p>' + R("core") + '</w:p>'
    for _ in range(depth):
        s = f'<w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w="2000"/></w:tblGrid><w:tr><w:tc>{s}<w:p/></w:tc></w:tr></w:tbl>'
    return s + '<w:p/>'
body_replace("nested_tables_8", nested_tbl(8))
body_replace("nested_tables_200", nested_tbl(200))
body_replace("nested_tables_5000", nested_tbl(5000))
body_replace("deep_xml_100k", "<w:p>" + "<w:hyperlink>"*100000 + R("deep") + "</w:hyperlink>"*100000 + "</w:p>")
body_replace("many_runs", "<w:p>" + R("x ")*300000 + "</w:p>")
body_replace("huge_table", '<w:tbl><w:tblPr/><w:tblGrid>' + '<w:gridCol w:w="200"/>'*60 + '</w:tblGrid>' + ('<w:tr>' + ('<w:tc><w:p>'+R("c")+'</w:p></w:tc>')*60 + '</w:tr>')*3000 + '</w:tbl><w:p/>')
body_replace("gridspan_hostile", '<w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w="2000"/></w:tblGrid><w:tr><w:tc><w:tcPr><w:gridSpan w:val="2147483647"/></w:tcPr><w:p/></w:tc></w:tr><w:tr><w:tc><w:tcPr><w:vMerge/></w:tcPr><w:p/></w:tc></w:tr></w:tbl><w:p/>')
# styles: cyclic basedOn
def style_cycle(fn, data):
    if fn == "word/styles.xml":
        s = data.decode()
        s = s.replace("</w:styles>", '<w:style w:type="paragraph" w:styleId="CycA"><w:name w:val="CycA"/><w:basedOn w:val="CycB"/></w:style><w:style w:type="paragraph" w:styleId="CycB"><w:name w:val="CycB"/><w:basedOn w:val="CycA"/></w:style><w:style w:type="paragraph" w:styleId="Self"><w:name w:val="Self"/><w:basedOn w:val="Self"/><w:next w:val="Self"/><w:link w:val="Self"/></w:style></w:styles>')
        return s.encode()
    if fn == "word/document.xml":
        s = data.decode()
        return re.sub(r"<w:body>.*?(<w:sectPr)", lambda m: '<w:body><w:p><w:pPr><w:pStyle w:val="CycA"/></w:pPr>'+R("cyc")+'</w:p><w:p><w:pPr><w:pStyle w:val="Self"/></w:pPr>'+R("self")+'</w:p>'+m.group(1), s, flags=re.S).encode()
    return data
base_docx("/tmp/_b.docx"); patch("/tmp/_b.docx", f"{out}/style_cycle.docx", style_cycle)
# billion laughs
lol = '<?xml version="1.0"?><!DOCTYPE w:document [<!ENTITY a "aaaaaaaaaa">' + ''.join(f'<!ENTITY {chr(98+i)} "' + f'&{chr(97+i)};'*10 + '">' for i in range(9)) + ']>'
def laughs(fn, data):
    if fn == "word/document.xml":
        s = data.decode().split("?>",1)[1]
        s = re.sub(r"<w:body>.*?(<w:sectPr)", r"<w:body><w:p><w:r><w:t>&j;</w:t></w:r></w:p>\1", s, flags=re.S)
        return (lol + s).encode()
    return data
base_docx("/tmp/_b.docx"); patch("/tmp/_b.docx", f"{out}/billion_laughs.docx", laughs)
# zip bomb: 400 MiB document.xml of one paragraph repeated
def bomb(fn, data):
    if fn == "word/document.xml":
        s = data.decode()
        para = "<w:p>" + R("bomb") + "</w:p>"
        n = (400*1024*1024)//len(para)
        head, tail = re.split(r"<w:body>.*?(?=<w:sectPr)", s, flags=re.S)
        return (head + "<w:body>" + para*n + tail).encode()
    return data
base_docx("/tmp/_b.docx"); patch("/tmp/_b.docx", f"{out}/zipbomb_400m.docx", bomb)
print("docx done")
# ---------------- PPTX
pr = Presentation(); s = pr.slides.add_slide(pr.slide_layouts[6]); s.shapes.add_textbox(Inches(1),Inches(1),Inches(2),Inches(1)).text_frame.text="x"; pr.save("/tmp/_p.pptx")
def grp_nest(depth):
    g = '<p:sp><p:nvSpPr><p:cNvPr id="2" name="t"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="914400" cy="914400"/></a:xfrm></p:spPr><p:txBody><a:bodyPr/><a:p><a:r><a:t>deep</a:t></a:r></a:p></p:txBody></p:sp>'
    for i in range(depth):
        g = f'<p:grpSp><p:nvGrpSpPr><p:cNvPr id="{i+10}" name="g{i}"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="914400" cy="914400"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr>{g}</p:grpSp>'
    return g
def ptree(name, inner):
    def f(fn, data):
        if fn == "ppt/slides/slide1.xml":
            s = data.decode()
            return re.sub(r"(<p:grpSpPr>.*?</p:grpSpPr>|<p:grpSpPr/>).*?(</p:spTree>)", lambda m: m.group(1)+inner+m.group(2), s, count=1, flags=re.S).encode()
        return data
    patch("/tmp/_p.pptx", f"{out}/{name}.pptx", f)
ptree("pptx_groups_10", grp_nest(10)); ptree("pptx_groups_300", grp_nest(300)); ptree("pptx_groups_20000", grp_nest(20000))
ptree("pptx_zero_group_ext", grp_nest(3))
ptree("pptx_huge_coords", '<p:sp><p:nvSpPr><p:cNvPr id="2" name="t"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm rot="2147483647"><a:off x="9223372036854775807" y="-9223372036854775808"/><a:ext cx="99999999999999" cy="0"/></a:xfrm></p:spPr><p:txBody><a:bodyPr/><a:p><a:r><a:rPr sz="400000"/><a:t>huge</a:t></a:r></a:p></p:txBody></p:sp>')
def pcycle(fn, data):
    if fn == "ppt/slideLayouts/_rels/slideLayout7.xml.rels":
        return data.decode().replace("../slideMasters/slideMaster1.xml","../slideLayouts/slideLayout7.xml").encode()
    return data
patch("/tmp/_p.pptx", f"{out}/pptx_layout_cycle.pptx", pcycle)
print("pptx done")
# ---------------- XLSX
wb = openpyxl.Workbook(); ws = wb.active; ws["A1"] = 1; ws["A2"] = "=A1+1"; wb.save("/tmp/_x.xlsx")
def xbomb(fn, data):
    if fn == "xl/worksheets/sheet1.xml":
        s = data.decode(); row = '<row r="{r}"><c r="A{r}"><v>1</v></c></row>'
        rows = "".join(row.format(r=r) for r in range(1, 1048577))
        return re.sub(r"<sheetData>.*</sheetData>", "<sheetData>"+rows+"</sheetData>", s, flags=re.S).encode()
    return data
patch("/tmp/_x.xlsx", f"{out}/xlsx_million_rows.xlsx", xbomb)
def xdims(fn, data):
    if fn == "xl/worksheets/sheet1.xml":
        s = data.decode()
        return re.sub(r"<sheetData>.*</sheetData>", '<sheetData><row r="1"><c r="XFD1048576"><v>1</v></c><c r="A1" t="s"><v>999999</v></c><c r="B1" t="e"><v>#BOGUS!</v></c><c r="C1" t="b"><v>7</v></c><c r="D1"><v>1e999</v></c><c r="E1"><f>'+"("*5000+"1"+")"*5000+'</f></c></row></sheetData><mergeCells count="1"><mergeCell ref="A1:XFD1048576"/></mergeCells>', s, flags=re.S).encode()
    return data
patch("/tmp/_x.xlsx", f"{out}/xlsx_hostile_cells.xlsx", xdims)
def xlaughs(fn, data):
    if fn == "xl/sharedStrings.xml" or fn == "xl/worksheets/sheet1.xml":
        s = data.decode().split("?>",1)[-1]
        return (lol.replace("w:document","worksheet") + s.replace("<v>1</v>","<v>1</v><is><t>&j;</t></is>")).encode()
    return data
patch("/tmp/_x.xlsx", f"{out}/xlsx_billion_laughs.xlsx", xlaughs)
print("xlsx done")
