"""Drives the installed app, started the way a person starts it (LaunchServices), so macOS judges its own permissions."""
import json,os,secrets,socket,subprocess,time
L=os.path.expanduser('~/.cache/sutra-motion-build/live'); PORT=19955; TOK=L+'/token'
class App:
    def __init__(s,launch=True,*args):
        if launch:
            t=secrets.token_hex(32); fd=os.open(TOK,os.O_WRONLY|os.O_CREAT|os.O_TRUNC,0o600); os.write(fd,t.encode()); os.close(fd)
            subprocess.run(['open','-n','-a','/Applications/Sutra Motion.app','--env','FILMCRAFT_CONTROL_TOKEN='+t,'--env','FILMCRAFT_DATA_DIR='+L+'/data','--env','HOME='+L+'/home','--stderr',L+'/app.log','--args','--control',str(PORT),'--empty',*(args or ['--no-recover'])],check=True)
        s.n=0; t0=time.time()
        while True:
            try: s.c=socket.create_connection(('127.0.0.1',PORT),timeout=120); break
            except OSError:
                if time.time()-t0>60: raise SystemExit('the app did not open its control port')
                time.sleep(.1)
        s.f=s.c.makefile('rw'); s.call('auth',token=open(TOK).read())
    def call(s,m,**p):
        s.n+=1; s.f.write(json.dumps({'id':s.n,'method':m,'params':p})+'\n'); s.f.flush(); l=s.f.readline()
        if not l: raise RuntimeError('the app closed the connection')
        d=json.loads(l)
        if not d['ok']: raise RuntimeError(json.dumps(d['error']))
        return d.get('result')
    def run(s,i,**p): return s.call('engine.execute',command=i,params=p)
