from t2 import *
import ana, signal
REG={'kind':'region','display':1,'area':{'x':120,'y':140,'width':640,'height':384}}
a=App(launch=False); window(a); p=subprocess.Popen(['./ref',SRC,'60'])
try:
    time.sleep(3); a.run('capture.settings',target=REG,fps=30,resolution='native',systemAudio=True,microphone=False,pointerTrack=False,countdownSeconds=0,name='Force quit test')
    r=a.run('capture.start'); print('usual folder:',r['path'].replace(L,'<test data>')); wait(a,'recording'); time.sleep(9)
    print('killed at',round(a.run('capture.status')['status']['seconds'],2)); pid=int(subprocess.run(['pgrep','-f','Sutra Motion --control 19955'],capture_output=True,text=True).stdout.split()[0]); os.kill(pid,signal.SIGKILL)
finally: p.terminate()
time.sleep(12); b=App(); q=b.run('capture.recoverable')['recordings']; print('offered back:',[os.path.basename(x) for x in q])
b.call('ui.panel.show',panel='screenRecording'); time.sleep(1); b.call('ui.screenshot',path=L+'/recover.png')
r=b.run('capture.recover',path=q[0],addToTimeline=True); print('imported',{k:r[k] for k in r if k!='path'}); print('still offered:',b.run('capture.recoverable')['recordings'],'timeline clips:',len(b.run('sequence.inspect')['video'][0]['items'])); ana.analyse(q[0],top=0)
