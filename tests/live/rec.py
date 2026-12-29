import sys
exec(open('prep.py').read())
from live import *
SRC=ac.MED+'/src.mp4'
def source():
    if not os.path.exists(SRC): ac.clip('src.mp4',30*90,7,['-c:v','libx264','-crf','10','-pix_fmt','yuv420p'],['-c:a','aac','-b:a','192k'])
def play():
    p=subprocess.Popen(['ffplay','-hide_banner','-loglevel','error','-left','120','-top','140','-x','640','-y','384','-volume','15','-loop','0','-window_title','SM-REC-TEST',SRC],stdin=subprocess.DEVNULL); time.sleep(3); return p
def window(a):
    a.run('capture.refreshSources'); 
    for _ in range(40):
        s=a.run('capture.status')['sources']
        if not s['loading'] and s['windows']: break
        time.sleep(.25)
    mine=[w for w in s['windows'] if 'SM-REC-TEST' in json.dumps(w) or 'ffplay' in json.dumps(w).lower()]
    print('displays',[{k:d[k] for k in d if k in('id','width','height','scale','pointWidth','pointHeight')} for d in s['displays']],'windows seen',len(s['windows']),'test window',mine)
    return mine[0]['id'] if mine else None
def wait(a,phase,limit=60):
    t=time.time()
    while time.time()-t<limit:
        s=a.run('capture.status')
        if s['status']['phase']==phase: return s
        time.sleep(.1)
    raise SystemExit('stuck in '+a.run('capture.status')['status']['phase'])
