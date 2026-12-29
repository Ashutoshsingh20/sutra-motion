from t2 import *
import ana, signal
REG={'kind':'region','display':1,'area':{'x':120,'y':140,'width':640,'height':384}}
a=App(launch=False); window(a); p=subprocess.Popen(['./ref',SRC,'120'])
try:
    time.sleep(3)
    a.call('ui.panel.show',panel='screenRecording')
    a.run('capture.settings',target=REG,fps=30,resolution='native',systemAudio=True,microphone=True,pointerTrack=False,countdownSeconds=2,name='live pause')
    a.run('capture.start',dir=L+'/rec'); time.sleep(1); print('phase in countdown:',a.run('capture.status')['status']['phase']); wait(a,'recording')
    time.sleep(4.02); a.call('ui.screenshot',path=L+'/panel.png'); a.run('capture.pause'); time.sleep(3); print('paused at',round(a.run('capture.status')['status']['seconds'],2)); a.run('capture.resume'); time.sleep(5)
    a.run('capture.stop',wait=30); s=a.run('capture.status')['last']; print('last',{k:s[k] for k in('seconds','dropped')}); ana.analyse(s['path'],top=0)
    # force quit while recording
    a.run('capture.settings',name='live crash',countdownSeconds=0); a.run('capture.start',dir=L+'/rec'); wait(a,'recording'); time.sleep(9)
    st=a.run('capture.status')['status']; print('killed at',round(st['seconds'],2)); 
    pid=int(subprocess.run(['pgrep','-f','Sutra Motion --control 19955'],capture_output=True,text=True).stdout.split()[0]); os.kill(pid,signal.SIGKILL); time.sleep(2)
finally: p.terminate()
for f in sorted(os.listdir('rec')): print('  ',f)
b=App(); r=b.run('capture.recoverable'); print('offered after restart:',json.dumps(r)[:260])
f=L+'/rec/live crash 1.mov'; print(b.run('capture.recover',path=f)); ana.analyse(f,top=0)
