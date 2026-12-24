# Swap "card/button-like Rectangle + click-only TouchArea" for a std Button behind the content.
import glob, re, collections
SKIP = ('probe', 'gallery', 'sections', 'specimen', 'smoke', 'canvas', 'stage', 'timeline', 'handle',
        'ruler', 'shield', 'grid', 'editor', 'spectrum', 'window_chrome', 'local_menu')
ALLOWED = {'enabled', 'clicked', 'accessible-role', 'accessible-label', 'mouse-cursor', 'width', 'height',
           'accessible-action-default'}

def mask(s):  # blank comments and strings so braces can be matched
    return re.sub(r'//[^\n]*|/\*.*?\*/|"(?:\\.|[^"\\\n])*"', lambda m: re.sub(r'[^\n]', ' ', m[0]), s, flags=re.S)

def blocks(m):
    st, out = [], []
    for i, c in enumerate(m):
        if c == '{': st.append(i)
        elif c == '}' and st: out.append((st.pop(), i))
    return out

def top_keys(body):
    keys, depth, i = [], 0, 0
    for mm in re.finditer(r'[{}]|([A-Za-z][\w-]*)\s*(?::(?!=)|=>|<=>)', body):
        if mm[0] == '{': depth += 1
        elif mm[0] == '}': depth -= 1
        elif depth == 0: keys.append(mm[1])
    return keys

done = collections.Counter(); why = collections.Counter()
files = glob.glob('loom-*/crates/*-app/ui/*.slint') + glob.glob('loom-core/crates/loom-ui/ui/**/*.slint', recursive=True)
for f in files:
    if any(x in f.replace('\\', '/').split('/')[-1] for x in SKIP): continue
    s = open(f, encoding='utf-8', newline='').read()
    n = 0; skip_at = set()
    while True:
        m = mask(s)
        hit = None
        for t in re.finditer(r'(?:([A-Za-z][\w-]*)\s*:=\s*)?\bTouchArea\s*\{', m):
            if m[:t.start()].rstrip().endswith('inherits'): continue
            key = (t[1], m[:t.start()].count('TouchArea'))
            if key in skip_at: continue
            a = t.end() - 1
            bl = blocks(m)
            b = next(e for st, e in bl if st == a)
            body = m[a+1:b]
            keys = top_keys(body)
            reason = None
            if 'clicked' not in keys: reason = 'not-click'
            elif set(keys) - ALLOWED: reason = 'gesture:' + ','.join(sorted(set(keys) - ALLOWED))
            elif re.search(r'clicked\s*=>\s*\{\s*\}', body): reason = 'swallow'
            elif re.search(r'\b(width|height)\s*:(?!\s*(100%|parent\.(width|height)|root\.(width|height))\s*;)', body): reason = 'partial-size'
            if not reason:
                par = max(((st, e) for st, e in bl if st < t.start() and e > b), key=lambda p: p[0])
                head = re.search(r'([A-Za-z][\w-]*)(\s+inherits\s+[\w-]+)?\s*$', m[:par[0]])
                kind = (head[2] or head[1]).split()[-1] if head else '?'
                inner = m[par[0]+1:par[1]]
                flat, d = '', 0
                for c in inner:
                    if c == '{': d += 1
                    elif c == '}': d -= 1
                    elif d == 0: flat += c
                if kind != 'Rectangle' and not (head and head[2]): reason = 'parent-' + kind
                elif head and head[2] and kind not in ('Rectangle', 'FocusScope'): reason = 'root-' + kind
                elif 'border-radius' not in flat: reason = 'not-card'
            if reason:
                why[reason] += 1; skip_at.add(key); continue
            hit = (t, a, b, par); break
        if not hit: break
        t, a, b, par = hit
        real = s[a+1:b]
        real = re.sub(r'\r?\n\s*(width|height|mouse-cursor)\s*:[^;]*;', '', real)
        real = re.sub(r'\b(width|height|mouse-cursor)\s*:[^;]*;', '', real)
        if 'accessible-role' not in real: real = ' accessible-role: none;' + real
        name = t[1]
        btn = (name + ' := ' if name else '') + 'Button { width: 100%; height: 100%;' + real.rstrip() + ' }'
        s = s[:t.start()] + s[b+1:]
        s = s[:par[0]+1] + ' ' + btn + s[par[0]+1:]
        if name: s = re.sub(r'\b%s\.has-hover\b' % re.escape(name), 'false', s)
        n += 1
    if n:
        if not re.search(r'import\s*\{[^}]*\bButton\b[^}]*\}\s*from\s*"std-widgets', s):
            s = 'import { Button } from "std-widgets.slint";\n' + s
        open(f, 'w', encoding='utf-8', newline='').write(s)
        done[f.replace('\\', '/')] = n
print('converted', sum(done.values()), 'in', len(done), 'files')
print('left', sum(why.values()), dict(why.most_common(20)))
