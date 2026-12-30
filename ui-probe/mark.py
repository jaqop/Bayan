import sys
d=sys.argv[1]
def edit(p,reps):
    s=open(p,encoding='utf-8').read()
    for a,b in reps:
        assert s.count(a)==1,(p,a,s.count(a)); s=s.replace(a,b)
    open(p,'w',encoding='utf-8',newline='\n').write(s)
def once(n): return '{ static ONCE: std::sync::Once = std::sync::Once::new(); ONCE.call_once(|| crate::prof::mark("BT %s")); }'%n
m=open(d+'/src/main.rs',encoding='utf-8').read()
bar='                renderer.use_ui_metrics(true);\n                '+('let hint' if 'renderer.use_ui_metrics(true);\n                let hint' in m else 'renderer.draw_chrome(')
edit(d+'/src/main.rs',[
 ('''                    let started = Instant::now();
                    self.redraw();
''','''                    let started = Instant::now();
                    let had = self.renderer.is_some();
                    if had { FULL.store(true, std::sync::atomic::Ordering::Relaxed); '''+once('begin')+''' }
                    self.redraw();
                    if had { '''+once('done')+''' }
'''),
 (bar,'                '+once('panes')+'\n'+bar),
 ('        // new glyphs were rasterized this frame: sync the atlas texture\n','        if self.renderer.is_some() { '+once('built')+' }\n'),
 ('fn plan_idle(','pub static FULL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);\nfn plan_idle('),
])
edit(d+'/src/screen.rs',[
 ('        let runs = self.drawing.draw(verts, images, pages, (bg, 255));\n','        let full = crate::FULL.load(std::sync::atomic::Ordering::Relaxed);\n        if full { '+once('paint')+' }\n        let runs = self.drawing.draw(verts, images, pages, (bg, 255));\n        if full { '+once('painted')+' }\n'),
])
