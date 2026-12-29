import rec
from rec import *
def play_top():
    p=subprocess.Popen(['ffplay','-hide_banner','-loglevel','error','-noborder','-alwaysontop','-left','120','-top','140','-x','640','-y','384','-volume','15','-loop','0','-window_title','SM-REC-TEST',SRC],stdin=subprocess.DEVNULL); time.sleep(3); return p
def region(a,name,secs=12,fps=30,**k):
    a.run('capture.settings',**{**dict(target={'kind':'region','display':1,'area':{'x':120,'y':140,'width':640,'height':384}},fps=fps,resolution='native',systemAudio=True,microphone=False,pointerTrack=False,countdownSeconds=1,showPointer=False,name=name),**k})
    r=a.run('capture.start',dir=L+'/rec'); wait(a,'recording'); lv=[]
    t=time.time()
    while time.time()-t<secs: lv.append(a.run('capture.status')['status']['systemLevel']); time.sleep(.05)
    st=a.run('capture.status')['status']; a.run('capture.stop',wait=30)
    print(name,{k:st[k] for k in('seconds','frames','dropped','warnings')},'highest system level %.4f'%max(lv)); return a.run('capture.status')['last']['path']
if __name__=='__main__':
    a=App(launch=False); p=play_top()
    try: f=region(a,'live region')
    finally: p.terminate()
    import ana; ana.analyse(f,top=0)
