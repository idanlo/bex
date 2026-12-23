# Writes tokens.css and the color tables pasted into design-language.md.
# python3 -I tokens.py <Common_themeresources_any.xaml from microsoft-ui-xaml> <tokens.css> <folder for the tables>
import re,sys
X,OUT,FRAG=sys.argv[1:4]
t=open(X,encoding='utf-8-sig').read()
def block(k):
    i=t.index(f'<ResourceDictionary x:Key="{k}">'); j=t.index('</ResourceDictionary>',i); return t[i:j]
def cols(b): return dict(re.findall(r'<Color x:Key="(\w+)">(#[0-9A-Fa-f]+)</Color>',b))
D,L=cols(block('Default')),cols(block('Light'))
def rgba(h):
    h=h.lstrip('#'); a='FF' if len(h)==6 else h[:2]; r=h[-6:]
    return tuple(int(r[i:i+2],16) for i in (0,2,4))+(int(a,16)/255,)
def css(h):
    r,g,b,a=rgba(h); return f'#{r:02X}{g:02X}{b:02X}' if a==1 else f'rgba({r}, {g}, {b}, {a:.3f})'
def md(h):
    r,g,b,a=rgba(h); return f'`#{r:02X}{g:02X}{b:02X}`'+('' if a==1 else f' {a*100:.1f}%')
kebab=lambda n: re.sub(r'(?<!^)(?=[A-Z])','-',n).lower()
groups=[('Text',[('TextFillColorPrimary','File names, labels, headings'),('TextFillColorSecondary','Dates, types, sizes, column headers, accelerators, status bar'),('TextFillColorTertiary','Pressed text and decoration only: 3.3:1 in light, so never the only copy of information'),('TextFillColorDisabled','Disabled text and icons'),('TextFillColorInverse','Text on inverse surfaces'),('TextOnAccentFillColorPrimary','Text and glyphs on accent fill'),('TextOnAccentFillColorSecondary','Pressed text on accent fill'),('TextOnAccentFillColorDisabled','Disabled text on accent fill')]),
('Control fill',[('ControlFillColorDefault','Button, address bar, search box, combo box at rest'),('ControlFillColorSecondary','Same, hover'),('ControlFillColorTertiary','Same, pressed'),('ControlFillColorDisabled','Same, disabled'),('ControlFillColorInputActive','Text box with focus, rename box'),('ControlStrongFillColorDefault','Scroll bar thumb'),('ControlStrongFillColorDisabled','Scroll bar thumb, disabled'),('ControlSolidFillColorDefault','Drag image backplate, toggle knob backplate'),('ControlAltFillColorSecondary','Check box and toggle, off'),('ControlAltFillColorTertiary','Check box and toggle, off, hover'),('ControlAltFillColorQuarternary','Usage meter and progress track'),('SubtleFillColorTransparent','Toolbar button, list row, nav row at rest'),('SubtleFillColorSecondary','Same, hover; nav row selected'),('SubtleFillColorTertiary','Same, pressed'),('AccentFillColorDisabled','Accent button, disabled')]),
('Stroke',[('ControlStrokeColorDefault','1 px control border'),('ControlStrokeColorSecondary','Bottom edge of the control border'),('ControlStrokeColorOnAccentDefault','Accent button border'),('ControlStrokeColorOnAccentSecondary','Bottom edge of the accent button border'),('ControlStrongStrokeColorDefault','Text box bottom edge, check box and toggle border'),('ControlStrongStrokeColorDisabled','Same, disabled'),('CardStrokeColorDefault','Edge of the content layer, settings group border'),('SurfaceStrokeColorDefault','Window and dialog outline'),('SurfaceStrokeColorFlyout','Menu, flyout and tooltip outline'),('DividerStrokeColorDefault','All hairline dividers'),('FocusStrokeColorOuter','Focus ring, outer'),('FocusStrokeColorInner','Focus ring, inner')]),
('Layer and background',[('SolidBackgroundFillColorBaseAlt','Backdrop when Mica Alt is unavailable'),('SolidBackgroundFillColorBase','Backdrop when Mica is unavailable; dialog button row'),('SolidBackgroundFillColorTertiary','Dragged tab'),('SolidBackgroundFillColorQuarternary','Opaque menu, dialog and Quick Look surface'),('LayerOnMicaBaseAltFillColorDefault','Commanding layer: selected tab, navigation row, command bar, nav pane, status bar'),('LayerOnMicaBaseAltFillColorSecondary','Unselected tab, hover'),('LayerFillColorDefault','Content layer: file list, preview pane'),('LayerFillColorAlt','Dialog content area'),('CardBackgroundFillColorDefault','Settings group'),('CardBackgroundFillColorSecondary','Settings group row, hover'),('SmokeFillColorDefault','Behind modal dialogs only')]),
('System',[('SystemFillColorSuccess','Finished'),('SystemFillColorCaution','Warning icon'),('SystemFillColorCritical','Error icon, nearly full drive meter'),('SystemFillColorNeutral','Neutral badge'),('SystemFillColorSuccessBackground','Success info bar'),('SystemFillColorCautionBackground','Warning info bar'),('SystemFillColorCriticalBackground','Error info bar')])]
ramp={'light3':'#99EBFF','light2':'#4CC2FF','light1':'#0091F8','base':'#0078D4','dark1':'#0067C0','dark2':'#003E92','dark3':'#001A68'}
acc=[('SystemAccentColor',ramp['base'],ramp['base'],'`SystemAccentColor`','User accent; selected text background'),
('AccentFillColorDefault',ramp['dark1'],ramp['light2'],'`SystemAccentColorDark1` / `Light2`','Primary button, check, indicator pill, progress and meter fill'),
('AccentFillColorSecondary',ramp['dark1']+'@.9',ramp['light2']+'@.9','same at 90%','Primary button, hover'),
('AccentFillColorTertiary',ramp['dark1']+'@.8',ramp['light2']+'@.8','same at 80%','Primary button, pressed'),
('AccentTextFillColorPrimary',ramp['dark2'],ramp['light3'],'`SystemAccentColorDark2` / `Light3`','Links, group headings that act as links'),
('AccentTextFillColorTertiary',ramp['dark1'],ramp['light2'],'`SystemAccentColorDark1` / `Light2`','Link, pressed')]
def ac(v,f):
    h,_,a=v.partition('@'); r,g,b,_a=rgba(h)
    if f=='css': return h if not a else f'rgba({r}, {g}, {b}, {float(a):.3f})'
    return f'`{h}`'+(f' {float(a)*100:.0f}%' if a else '')
A=rgba(ramp['dark1'])[:3]; B=rgba(ramp['light2'])[:3]
def tint(c,a): return (c,a)
bex=[('caption-close-fill',((196,43,28),1),((196,43,28),1),'Close button, hover. Its glyph turns white'),('selection-fill',(A,.12),(B,.16),'Selected row, list has focus'),('selection-fill-hover',(A,.17),(B,.22),'Selected row, hover; drop target'),('selection-fill-inactive',((0,0,0),.07),((255,255,255),.09),'Selected row, focus is elsewhere or the window is inactive'),('marquee-fill',(A,.10),(B,.12),'Selection rectangle'),('marquee-stroke',(A,.60),(B,.60),'Selection rectangle, 1 px'),('find-match-fill',((255,200,0),.42),((255,200,0),.30),'Characters matched by search and type-ahead')]
BX={n:(l,d) for n,l,d,_ in bex}
cat=[('documents','Documents','#34559C','#4F74C1','#FFFFFF','#FFFFFF'),('pictures','Pictures','#007F68','#319C84','#FFFFFF','#1A1A1A'),('media','Video and audio','#D78EDD','#DD8BE4','#1A1A1A','#1A1A1A'),('archives','Archives and disk images','#A37C0E','#C39300','#1A1A1A','#1A1A1A'),('apps','Apps','#903A1D','#C3522C','#FFFFFF','#FFFFFF'),('code','Code and data','#79B976','#71CA6D','#1A1A1A','#1A1A1A'),('other','System and other','#8F8F8F','#6E6E6E','#1A1A1A','#FFFFFF')]
def bc(v,f):
    c,a=v; return (('#%02X%02X%02X'%c) if a==1 else f'rgba({c[0]}, {c[1]}, {c[2]}, {a:.3f})') if f=='css' else ('`#%02X%02X%02X`'%c)+('' if a==1 else ' %g%%'%round(a*100,1))
sizes=[('titlebar-height','40px'),('tab-height','32px'),('tab-min-width','100px'),('tab-max-width','208px'),('caption-button-width','46px'),('navrow-height','44px'),('commandbar-height','40px'),('columnheader-height','28px'),('row-height-compact','24px'),('row-height','28px'),('row-height-comfortable','32px'),('group-header-height','32px'),('statusbar-height','24px'),('navpane-width','248px'),('navpane-row-height','28px'),('navpane-drive-row-height','36px'),('tabstrip-width','200px'),('tabstrip-width-collapsed','48px'),('preview-width','360px'),('control-height','32px'),('icon-button-size','32px'),('menu-item-height','32px'),('meter-height','3px'),('meter-height-large','8px'),('control-corner-radius','4px'),('overlay-corner-radius','8px')]
dur=[('duration-menu-in','140ms'),('duration-menu-out','80ms'),('duration-tooltip-in','120ms'),('duration-dialog-in','160ms'),('duration-dialog-out','100ms'),('duration-drill','180ms'),('duration-drill-out','140ms'),('duration-move','120ms'),('ease-out','cubic-bezier(0.23, 1, 0.32, 1)'),('ease-in-out','cubic-bezier(0.77, 0, 0.175, 1)')]
o=['/* Bex design tokens. Generated from microsoft-ui-xaml (commit e054820) and docs/design/design-language.md.\n   --text-fill-color-primary is WinUI TextFillColorPrimary, and so on: the name maps 1:1 in both directions.\n   --bex-* tokens are ours. In Rust use the same words in SCREAMING_SNAKE_CASE. */',':root {','  --font-text: "Segoe UI Variable Text", "Segoe UI Variable", "Segoe UI", system-ui, -apple-system, sans-serif;','  --font-small: "Segoe UI Variable Small", "Segoe UI Variable", "Segoe UI", system-ui, -apple-system, sans-serif;','  --font-display: "Segoe UI Variable Display", "Segoe UI Variable", "Segoe UI", system-ui, -apple-system, sans-serif;','  --font-icons: "Segoe Fluent Icons", "Segoe MDL2 Assets";','  --font-mono: "Cascadia Mono", Consolas, ui-monospace, Menlo, monospace;']
o+=[f'  --bex-{n}: {v};' for n,v in sizes+dur]+['}']
for th,src,ix,ci in (('light',L,0,2),('dark',D,1,3)):
    o.append(('\n:root,\n' if th=='light' else '\n')+f'[data-theme="{th}"] {{\n  color-scheme: {th};')
    for g,items in groups: o+=[f'  --{kebab(n)}: {css(src[n])};' for n,_ in items]
    o+=[f'  --{kebab(n)}: {ac((l,d)[ix],"css")};' for n,l,d,_,_ in acc]
    o+=[f'  --bex-{n}: {bc((l,d)[ix],"css")};' for n,l,d,_ in bex]
    for k,_,l,d,il,idk in cat: o+=[f'  --bex-category-{k}: {(l,d)[ix]};',f'  --bex-category-{k}-ink: {(il,idk)[ix]};']
    e=(.14,.26,.19,.15) if th=='light' else (.26,.26,.37,.37)
    o+=[f'  --bex-elevation-tooltip: 0 4px 8px rgba(0, 0, 0, {e[0] if th=="light" else .26});',f'  --bex-elevation-flyout: 0 8px 16px rgba(0, 0, 0, {.14 if th=="light" else .26});',f'  --bex-elevation-dialog: 0 32px 64px rgba(0, 0, 0, {e[2]}), 0 2px 21px rgba(0, 0, 0, {e[3]});','}']
open(OUT,'w').write('\n'.join(o)+'\n')
m=[]
for g,items in groups:
    m.append(f'#### {g}\n\n| Token | WinUI name | Light | Dark | Used for |\n| --- | --- | --- | --- | --- |'); m+=[f'| `{kebab(n)}` | `{n}` | {md(L[n])} | {md(D[n])} | {u} |' for n,u in items]; m.append('')
m.append('#### Accent\n\n| Token | WinUI name | Light | Dark | Resolves to | Used for |\n| --- | --- | --- | --- | --- | --- |'); m+=[f'| `{kebab(n)}` | `{n}` | {ac(l,"md")} | {ac(d,"md")} | {s} | {u} |' for n,l,d,s,u in acc]; m.append('')
m.append('#### Bex additions\n\n| Token | Light | Dark | Used for |\n| --- | --- | --- | --- |'); m+=[f'| `bex-{n}` | {bc(l,"md")} | {bc(d,"md")} | {u} |' for n,l,d,u in bex]
open(FRAG+'/colors.md','w').write('\n'.join(m)+'\n')
open(FRAG+'/cats.md','w').write('| Category | Token | Light fill | Light ink | Dark fill | Dark ink |\n| --- | --- | --- | --- | --- | --- |\n'+'\n'.join(f'| {n} | `bex-category-{k}` | `{l}` | `{il}` | `{d}` | `{idk}` |' for k,n,l,d,il,idk in cat)+'\n')
# composites + contrast
def over(top,bot): a=top[3]; return tuple(top[i]*a+bot[i]*(1-a) for i in range(3))+(1,)
def lum(c):
    f=lambda v:(v/12.92 if v<=.03928 else ((v+.055)/1.055)**2.4); r,g,b=[f(x/255) for x in c[:3]]; return .2126*r+.7152*g+.0722*b
def cr(a,b): x,y=sorted((lum(a),lum(b)),reverse=True); return (x+.05)/(y+.05)
hx=lambda c:'#%02X%02X%02X'%tuple(round(v) for v in c[:3])
res=[]
for th,src,ix in (('Light',L,0),('Dark',D,1)):
    base=rgba(src['SolidBackgroundFillColorBaseAlt']); cmd=over(rgba(src['LayerOnMicaBaseAltFillColorDefault']),base); con=over(rgba(src['LayerFillColorDefault']),cmd)
    sel=over((*BX['selection-fill'][ix][0],BX['selection-fill'][ix][1]),con); selh=over((*BX['selection-fill-hover'][ix][0],BX['selection-fill-hover'][ix][1]),con); ina=over((*BX['selection-fill-inactive'][ix][0],BX['selection-fill-inactive'][ix][1]),con)
    P,Q,T=[rgba(src['TextFillColor'+n]) for n in ('Primary','Secondary','Tertiary')]
    for nm,bg in (('Backdrop fallback',base),('Commanding layer',cmd),('Content layer',con),('Selected row',sel),('Selected row, hover',selh),('Selected row, inactive',ina)):
        res.append(f'| {th} | {nm} | `{hx(bg)}` | '+' | '.join(f'{cr(over(x,bg),bg):.1f}' for x in (P,Q,T))+' |')
open(FRAG+'/contrast.md','w').write('| Theme | Surface | Opaque result | Primary text | Secondary text | Tertiary text |\n| --- | --- | --- | --- | --- | --- |\n'+'\n'.join(res)+'\n')
