import glob,re
for f in glob.glob('loom-*/crates/*-app/ui/*.slint')+glob.glob('loom-core/crates/loom-ui/ui/**/*.slint',recursive=True):
    s=open(f,encoding='utf-8',newline='').read()
    names=set(re.findall(r'([A-Za-z][\w-]*) := Button \{ width: 100%',s))-set(re.findall(r'([A-Za-z][\w-]*)\s*:=\s*TouchArea',s))
    s2=s
    for n in names: s2=re.sub(r'(?<![\w.-])(?:root\.)?%s\.has-hover\b'%re.escape(n),'false',s2)
    if s2!=s: open(f,'w',encoding='utf-8',newline='').write(s2); print('hover',f)
