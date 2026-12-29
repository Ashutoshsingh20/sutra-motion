from t2 import *
import ana
S60=ac.MED+'/src60.mp4'
ac.clip('src60.mp4',60*40,7,['-c:v','libx264','-crf','10','-pix_fmt','yuv420p'],['-c:a','aac','-b:a','192k'],fps='60')
a=App(launch=False); window(a); p=subprocess.Popen(['./ref',S60,'45'])
try: time.sleep(3); f=region(a,'live sixty',secs=20,fps=60,microphone=True)
finally: p.terminate()
ana.analyse(f,top=0)
try: a.call('app.quit')
except Exception as e: pass
