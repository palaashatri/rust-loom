"""Generate an 'ordinary documents' corpus for hostile import testing."""
import os, sys, datetime
from docx import Document
from docx.shared import Pt, Inches
from docx.enum.section import WD_ORIENT
from docx.enum.text import WD_BREAK
import openpyxl
from openpyxl.chart import BarChart, Reference
from openpyxl.formatting.rule import CellIsRule
from openpyxl.styles import PatternFill, Font
from openpyxl.worksheet.datavalidation import DataValidation
from pptx import Presentation
from pptx.util import Inches as PI, Pt as PPt
from pptx.chart.data import CategoryChartData
from pptx.enum.chart import XL_CHART_TYPE
from PIL import Image

out = sys.argv[1]
os.makedirs(out, exist_ok=True)
png = os.path.join(out, "pic.png")
Image.new("RGB", (320, 200), (40, 120, 200)).save(png)

# ---------- DOCX ----------
def d_basic():
    d = Document()
    d.core_properties.title = "Basic"
    d.add_heading("Quarterly report", 0)
    d.add_heading("Summary", 1)
    p = d.add_paragraph("Plain, ")
    p.add_run("bold").bold = True
    p.add_run(", ")
    p.add_run("italic").italic = True
    p.add_run(" and underline.").underline = True
    for i in range(3):
        d.add_paragraph(f"Bullet {i}", style="List Bullet")
    for i in range(3):
        d.add_paragraph(f"Number {i}", style="List Number")
    t = d.add_table(rows=3, cols=3)
    t.style = "Table Grid"
    for r in range(3):
        for c in range(3):
            t.cell(r, c).text = f"r{r}c{c}"
    d.save(f"{out}/basic.docx")

def d_image():
    d = Document(); d.add_paragraph("Image below"); d.add_picture(png, width=Inches(2)); d.save(f"{out}/image.docx")

def d_hyperlinks(n):
    d = Document()
    part = d.part
    import docx.oxml.shared as sh
    from docx.oxml.ns import qn
    for i in range(n):
        p = d.add_paragraph("See ")
        rid = part.relate_to(f"https://example.com/page/{i}", "http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink", is_external=True)
        h = sh.OxmlElement("w:hyperlink"); h.set(qn("r:id"), rid)
        r = sh.OxmlElement("w:r"); t = sh.OxmlElement("w:t"); t.text = f"link {i}"; r.append(t); h.append(r)
        p._p.append(h)
    d.save(f"{out}/hyperlinks_{n}.docx")

def d_landscape_section():
    d = Document(); d.add_paragraph("Portrait page")
    s = d.add_section(); s.orientation = WD_ORIENT.LANDSCAPE; s.page_width, s.page_height = s.page_height, s.page_width
    d.add_paragraph("Landscape page"); d.save(f"{out}/landscape_section.docx")

def d_even_odd():
    d = Document(); d.settings.odd_and_even_pages_header_footer = True
    s = d.sections[0]; s.header.paragraphs[0].text = "Odd header"; s.even_page_header.paragraphs[0].text = "Even header"
    for i in range(5):
        d.add_paragraph(f"Page {i}"); d.add_paragraph().add_run().add_break(WD_BREAK.PAGE)
    d.save(f"{out}/even_odd_headers.docx")

def d_header_footer():
    d = Document(); s = d.sections[0]
    s.header.paragraphs[0].text = "Company Confidential"; s.footer.paragraphs[0].text = "Footer text"
    d.add_paragraph("Body"); d.save(f"{out}/header_footer.docx")

def d_long(n):
    d = Document()
    for i in range(n):
        d.add_paragraph(f"Paragraph {i} " + "lorem ipsum dolor sit amet " * 10)
    d.save(f"{out}/long_{n}.docx")

def d_unicode():
    d = Document()
    d.add_paragraph("English, Français, Deutsch ß, 日本語, 中文, 한국어, emoji 👍🏽👨‍👩‍👧, עברית, العربية, हिन्दी, ไทย")
    d.save(f"{out}/unicode.docx")

def d_page_break_and_styles():
    d = Document(); d.add_paragraph("Quote style", style="Quote"); d.add_paragraph("Intense", style="Intense Quote")
    d.add_paragraph("Caption", style="Caption"); d.add_page_break(); d.add_paragraph("Title", style="Title")
    p = d.add_paragraph("Sized"); p.runs[0].font.size = Pt(28); p.runs[0].font.name = "Courier New"
    d.save(f"{out}/styles.docx")

def d_merged_table():
    d = Document(); t = d.add_table(rows=3, cols=3); t.style = "Table Grid"
    a = t.cell(0, 0).merge(t.cell(0, 1)); a.text = "merged"
    t.cell(1, 0).merge(t.cell(2, 0)).text = "vmerge"
    d.save(f"{out}/merged_table.docx")

for f in (d_basic, d_image, d_landscape_section, d_even_odd, d_header_footer, d_unicode, d_page_break_and_styles, d_merged_table):
    f()
d_hyperlinks(10); d_hyperlinks(400); d_long(2000)

# ---------- XLSX ----------
def x_basic():
    wb = openpyxl.Workbook(); ws = wb.active; ws.title = "Data"
    ws.append(["Item", "Qty", "Price", "Total", "Date"])
    for i in range(1, 21):
        ws.append([f"Item {i}", i, 1.5 * i, f"=B{i+1}*C{i+1}", datetime.date(2026, 1, i)])
    ws["F1"] = "Sum"; ws["F2"] = "=SUM(D2:D21)"
    ws["G2"] = "=AVERAGE(B2:B21)"; ws["H2"] = '=IF(F2>100,"big","small")'
    ws["I2"] = "=VLOOKUP(\"Item 3\",A2:D21,4,FALSE)"; ws["J2"] = "=Sheet2!A1*2"
    ws["C2"].number_format = "$#,##0.00"; ws["E2"].number_format = "yyyy-mm-dd"
    ws.merge_cells("A23:C23"); ws["A23"] = "Merged"
    ws["A24"] = "Bold red"; ws["A24"].font = Font(bold=True, color="FF0000")
    ws["A25"].fill = PatternFill("solid", fgColor="FFFF00"); ws["A25"] = "fill"
    ws.freeze_panes = "A2"; ws.column_dimensions["A"].width = 30
    ws2 = wb.create_sheet("Sheet2"); ws2["A1"] = 21
    wb.save(f"{out}/basic.xlsx")

def x_features():
    wb = openpyxl.Workbook(); ws = wb.active
    for i in range(1, 11): ws.append([f"c{i}", i * 3])
    ch = BarChart(); ch.add_data(Reference(ws, min_col=2, min_row=1, max_row=10)); ws.add_chart(ch, "D2")
    ws.conditional_formatting.add("B1:B10", CellIsRule(operator="greaterThan", formula=["10"], fill=PatternFill("solid", fgColor="FFC7CE")))
    dv = DataValidation(type="list", formula1='"a,b,c"'); ws.add_data_validation(dv); dv.add("C1:C10")
    ws["E20"] = "=XLOOKUP(1,B1:B10,A1:A10)"; ws["E21"] = "=TODAY()"; ws["E22"] = "=SUMIFS(B1:B10,A1:A10,\"c1\")"
    ws["E23"] = "=TEXT(1234.5,\"#,##0.00\")"; ws["E24"] = "=IFERROR(1/0,\"err\")"; ws["E25"] = "=INDEX(B1:B10,MATCH(9,B1:B10,0))"
    wb.save(f"{out}/features.xlsx")

def x_large(n):
    wb = openpyxl.Workbook(write_only=True); ws = wb.create_sheet()
    for i in range(n): ws.append([i, i * 2, f"row {i}", f"=A{i+1}+B{i+1}"])
    wb.save(f"{out}/large_{n}.xlsx")

def x_xlsxwriter():
    import xlsxwriter
    wb = xlsxwriter.Workbook(f"{out}/xlsxwriter.xlsx"); ws = wb.add_worksheet("Rpt")
    ws.write_row(0, 0, ["a", "b"]); ws.write_formula(1, 0, "=1+1"); ws.write_datetime(1, 1, datetime.datetime(2026, 5, 4), wb.add_format({"num_format": "dd/mm/yy"}))
    ws.write_rich_string(2, 0, "plain ", wb.add_format({"bold": True}), "bold"); ws.write_url(3, 0, "https://example.com")
    ws.insert_image(5, 0, png); wb.close()

def x_unicode_names():
    wb = openpyxl.Workbook(); ws = wb.active; ws.title = "Données 2026"
    ws2 = wb.create_sheet("日本"); ws2["A1"] = 5; ws["A1"] = "='日本'!A1+1"; ws["A2"] = "Nan"; ws["A3"] = "inf"; ws["A4"] = "Infinity"
    wb.save(f"{out}/unicode_sheets.xlsx")

for f in (x_basic, x_features, x_xlsxwriter, x_unicode_names): f()
x_large(100000)

# ---------- PPTX ----------
def p_basic():
    pr = Presentation()
    s = pr.slides.add_slide(pr.slide_layouts[0]); s.shapes.title.text = "Hello deck"; s.placeholders[1].text = "Subtitle"
    s = pr.slides.add_slide(pr.slide_layouts[1]); s.shapes.title.text = "Bullets"
    tf = s.placeholders[1].text_frame; tf.text = "one"
    for t, lvl in (("two", 1), ("three", 0)):
        p = tf.add_paragraph(); p.text = t; p.level = lvl
    s.notes_slide.notes_text_frame.text = "Speaker notes here"
    s = pr.slides.add_slide(pr.slide_layouts[5]); s.shapes.title.text = "Picture"; s.shapes.add_picture(png, PI(1), PI(2))
    s = pr.slides.add_slide(pr.slide_layouts[5]); s.shapes.title.text = "Table"
    tb = s.shapes.add_table(3, 3, PI(1), PI(2), PI(6), PI(2)).table
    for r in range(3):
        for c in range(3): tb.cell(r, c).text = f"{r},{c}"
    s = pr.slides.add_slide(pr.slide_layouts[5]); s.shapes.title.text = "Chart"
    cd = CategoryChartData(); cd.categories = ["A", "B", "C"]; cd.add_series("S1", (1, 2, 3))
    s.shapes.add_chart(XL_CHART_TYPE.COLUMN_CLUSTERED, PI(1), PI(2), PI(6), PI(4), cd)
    s = pr.slides.add_slide(pr.slide_layouts[6]); from pptx.enum.shapes import MSO_SHAPE
    sh = s.shapes.add_shape(MSO_SHAPE.ROUNDED_RECTANGLE, PI(1), PI(1), PI(3), PI(2)); sh.text = "Shape"; sh.rotation = 30
    tb = s.shapes.add_textbox(PI(5), PI(1), PI(3), PI(1)); tb.text_frame.text = "Textbox 👍 العربية"
    pr.save(f"{out}/basic.pptx")

def p_many(n):
    pr = Presentation()
    for i in range(n):
        s = pr.slides.add_slide(pr.slide_layouts[1]); s.shapes.title.text = f"Slide {i}"; s.placeholders[1].text = "body"
    pr.save(f"{out}/many_{n}.pptx")

def p_widescreen():
    pr = Presentation(); pr.slide_width = PI(13.333); pr.slide_height = PI(7.5)
    s = pr.slides.add_slide(pr.slide_layouts[0]); s.shapes.title.text = "16:9"; pr.save(f"{out}/widescreen.pptx")

p_basic(); p_many(200); p_widescreen()
print("ok")
