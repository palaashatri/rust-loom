# Swap Flickable for the std ScrollView (native scrollbars).
import glob,re
for f in glob.glob('loom-*/crates/*-app/ui/*.slint')+glob.glob('loom-core/crates/loom-ui/ui/**/*.slint',recursive=True):
    s=open(f,encoding='utf-8',newline='').read()
    s2,n=re.subn(r'(?<!inherits )\bFlickable(\s*\{)',r'ScrollView\1',s)
    if not n: continue
    imp=re.search(r'import\s*\{([^}]*)\}\s*from\s*"std-widgets\.slint"',s2)
    if not imp: s2='import { ScrollView } from "std-widgets.slint";\n'+s2
    elif not re.search(r'\bScrollView\b',imp[1]): s2=s2[:imp.start(1)]+' ScrollView,'+s2[imp.start(1):]
    open(f,'w',encoding='utf-8',newline='').write(s2); print(f,n)
