import sys
exec(open('prep.py').read())
import subprocess,json
def analyse(path,top=64,cid=7):
    st=json.loads(subprocess.run(['ffprobe','-v','error','-show_entries','stream=codec_name,codec_type,width,height,r_frame_rate,nb_frames,duration,channels,color_primaries,color_transfer','-of','json',path],capture_output=True,text=True).stdout)['streams']
    for s in st: print('  ',{k:v for k,v in s.items() if k not in('disposition','tags')})
    crop='/tmp/sm_crop.mkv'; subprocess.run(['ffmpeg','-v','error','-y','-i',path,'-map','0:v:0','-vf','crop=iw:ih-%d:0:%d'%(top,top),'-fps_mode','passthrough','-c:v','ffv1',crop],check=True)
    c=ac.codes(crop); os.remove(crop); n=len(c)
    good=[(i,x[1]) for i,x in enumerate(c) if x and x[0]==cid]
    steps=[b[1]-a[1] for a,b in zip(good,good[1:]) if b[0]-a[0]==1]
    from collections import Counter
    print('   frames',n,'readable',len(good),'step counts',dict(Counter(steps).most_common(6)))
    snd=[s for s in st if s['codec_type']=='audio']; res=[]
    for k in range(len(snd)):
        raw=subprocess.run(['ffmpeg','-v','error','-i',path,'-map','0:a:%d'%k,'-ac','1','-ar','48000','-f','f32le','-'],capture_output=True).stdout
        import array; a=array.array('f'); a.frombytes(raw[:len(raw)//4*4]); pk=max(map(abs,a)) if a else 0
        on=ac.onsets(a,thr=max(0.004,pk*.15)); 
        # picture time of each whole second (code multiple of 30), first frame showing it
        first={}
        for i,v in good: first.setdefault(v,i/30)
        pic=[t for v,t in sorted(first.items(),key=lambda z:z[1]) if v%30==0]
        d=[]
        for t in on:
            m=min(pic,key=lambda q:abs(q-t),default=None)
            if m is not None and abs(m-t)<.4: d.append((t-m)*1000)
        print('   sound track',k,'length %.3f s'%(len(a)/48000),'peak %.4f'%pk,'beeps',len(on),'sound after picture, ms: ',[round(x) for x in d][:30])
if __name__=='__main__': analyse(sys.argv[1])
