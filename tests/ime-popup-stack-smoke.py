import os,pathlib,re,struct,stat,subprocess,sys,time,math
sys.path.insert(0,'/code/tests')
from native_myfm_dnd import Desktop,wait
root=pathlib.Path('/f')
# Exactly one read-only verified public model generation is mounted from
# the owned independent fixture; no model weights from the app package.
assert stat.S_IMODE(root.stat().st_mode)==0o700 and root.stat().st_uid==os.getuid()
for directory,expected in [(root,{'data'}),(root/'data',{'mykb'}),(root/'data/mykb',{'keyboard-models'}),(root/'data/mykb/keyboard-models',{'keyboard-model-v1'})]:
 assert {p.name for p in directory.iterdir()}==expected
assert (root/'data/mykb/keyboard-models/keyboard-model-v1/catalog.json').is_file()
for k in ('pid','mnt','net'):assert os.readlink('/proc/self/ns/'+k)!=os.environ['PARENT_'+k.upper()]
assert not any(pathlib.Path(p).exists() for p in ('/dev/dri','/dev/nvidiactl','/dev/snd','/dev/bus/usb'))
scale=float(os.environ['TEST_SCALE']); parent_scale=int(scale) if scale.is_integer() else 1; mode=os.environ['MODE']; os.environ['MYFM_PRIVATE_IME']='1'; geom=int(os.environ.get('GEOMETRY_ORIGIN','0'));width=int(os.environ.get('TEST_WIDTH','1600'))
class RenderDesktop(Desktop):
 def launch(self,args,env,tag):
  if tag=='weston-start':args=[a for a in args if not str(a).startswith(('--width=','--height=','--scale='))]+[f'--width={width}','--height=900',f'--scale={parent_scale}']
  return super().launch(args,env,tag)
d=RenderDesktop(root,pathlib.Path('/code/mywm'),'/weston',os.environ['PARENT_PID'],os.environ['PARENT_MNT'],use_portal=False)
try:
 def log(tag): return (root/(tag+'.log')).read_text(errors='replace')
 wait(lambda:any(o.get('scale')==parent_scale for o in d.ipc('outputs')),'actual nested output initial scale')
 if scale!=parent_scale:
  assert scale==1.5,'owned fixture supports fractional 1.5 through real display control'
  def tap(code):d.ipc('input_sequence',events=[dict(action='key',code=code,pressed=True),dict(action='key',code=code,pressed=False)])
  d.ipc('input_sequence',events=[dict(action='key',code=c,pressed=v) for c,v in ((125,True),(30,True),(30,False),(125,False))]);time.sleep(.25);tap(15);time.sleep(.25)
  d.ipc('input_sequence',events=[dict(action='key',code=108,pressed=v) for _ in range(20) for v in (True,False)])
  for target in (1.25,1.5):
   tap(106);wait(lambda:any(abs(o['scale']-target)<1e-6 for o in d.ipc('outputs')),'actual fractional '+str(target),8);tap(108);tap(106);tap(103)
  # Super+A is the ordinary top-level drawer toggle; one Escape only backs
  # out of its settings subpage and intentionally keeps IME suspended.
  d.ipc('input_sequence',events=[dict(action='key',code=c,pressed=v) for c,v in ((125,True),(30,True),(30,False),(125,False))]);time.sleep(.25)
 wait(lambda:any(o.get('scale')==scale for o in d.ipc('outputs')),'actual nested output scale');print('OUTPUT',d.ipc('outputs'),flush=True)
 wait(lambda:(root/'provider.log').exists() and '.get_input_method(' in log('provider') and '.capabilities(' in log('provider'),'provider registered',20)
 editors={}
 def launch(tag,color):
  with (root/(tag+'.log')).open('wb') as out:p=subprocess.Popen(['/code/editor',tag,color,str(geom)],env=dict(d.env,WAYLAND_DEBUG='client',MYWM_PRIVATE_IME_FIXTURE='1'),stdin=subprocess.PIPE,stdout=out,stderr=subprocess.STDOUT)
  d.procs.append(p);wait(lambda:'READY' in log(tag),'editor ready');editors[tag]=p;return p
 def send(tag,command):
  p=editors[tag];before=log(tag).count('STATE buttons=');p.stdin.write((command+'\n').encode());p.stdin.flush();wait(lambda:log(tag).count('STATE buttons=')>before,'editor '+command)
 first=launch('one','ff224466');send('one','make');one=wait(lambda:next(iter(d.windows()),None),'first editor mapped')
 second=launch('two','ff19bb55');send('two','make');two=wait(lambda:next(iter(set(d.windows())-{one}),None),'second editor mapped')
 tags={one:'one',two:'two'}
 send('one','round');send('two','round');time.sleep(.4);send('one','round');send('two','round')
 windows=d.windows();print('WINDOWS',windows,flush=True)
 left,right=sorted((one,two),key=lambda ident:windows[ident]['rect'][0]);L=windows[left]['rect'];R=windows[right]['rect'];assert L[0]<R[0] and abs(L[1]-R[1])<40 and L[0]+L[2]<=R[0]+30,(L,R)
 # Raise the adjacent ordinary tile, then focus left by actual hover without
 # raising it. This reproduces the reported stacking on two real tiled peers.
 d.ipc('focus',id=right);d.ipc('pointer',x=L[0]+30,y=L[1]+35);send(tags[left],'round');send(tags[right],'round');wait(lambda:'.enter(' in log(tags[left]) and re.search(r'zwp_text_input_v3#\d+\.enter',log(tags[left])),'actual editor text-focus after modal closed');time.sleep(.25)
 def image(tag):
  capture=d.ipc('screenshot')['capture_id'];path=wait(lambda:d.ipc('screenshot_result',capture_id=capture).get('path'),'actual private screenshot',6)
  data=pathlib.Path(path).read_bytes();assert data[:8]==b'\x89PNG\r\n\x1a\n';w,h=struct.unpack('>II',data[16:24]);raw=subprocess.check_output(['ffmpeg','-v','error','-i',path,'-frames:v','1','-f','rawvideo','-pix_fmt','rgb24','-'],timeout=8);assert len(raw)==w*h*3
  return w,h,raw
 def pixel_diff(a,b,x0,y0,x1,y1):
  assert a[:2]==b[:2];w,h=a[:2];n=0;total=0
  for y in range(max(0,math.floor(y0*scale)),min(h,math.ceil(y1*scale))):
   for x in range(max(0,math.floor(x0*scale)),min(w,math.ceil(x1*scale))):
    i=(y*w+x)*3;n+=a[2][i:i+3]!=b[2][i:i+3];total+=1
  return n,total
 before=image('before');print('SCREEN',before[:2],flush=True)
 # Candidate extends from 40px before tile edge across neighbor.
 caret_x=L[2]-40+geom;caret_y=65+geom;popup_x=L[0]+L[2]-40;popup_y=L[1]+81
 send(tags[left],f'enable {caret_x} {caret_y}')
 wait(lambda:re.search(r'wl_shm_pool#\d+\.create_buffer\(new id wl_buffer#\d+, 0, '+str(math.ceil(324*scale))+', '+str(math.ceil(34*scale))+',',log('provider')),'actual 324x34 suggestion surface',10)
 time.sleep(.35);after=image('after');leftdiff=pixel_diff(before,after,popup_x+3,popup_y+3,L[0]+L[2]-3,popup_y+30);rightdiff=pixel_diff(before,after,R[0]+8,popup_y+3,R[0]+140,popup_y+30);print('PIXELS',leftdiff,rightdiff,flush=True)
 prior=log('provider').count('.commit_string(')
 d.ipc('pointer',x=R[0]+55,y=popup_y+17);time.sleep(.12);d.ipc('button',code=272,pressed=True);d.ipc('button',code=272,pressed=False);send(tags[left],'round');send(tags[right],'round');time.sleep(.2)
 now=log('provider').count('.commit_string(');state_right=re.findall(r'STATE buttons=(\d+) enters=(\d+) leaves=(\d+) commits=(\d+)',log(tags[right]))[-1];print('CLICK',prior,now,'neighbor',state_right,flush=True)
 if mode=='baseline':
  assert leftdiff[0]>35 and rightdiff[0]<20 and now==prior and int(state_right[0])>=1,(leftdiff,rightdiff,prior,now,state_right)
  print('IME_STACK_BASELINE_REPRODUCED actual visible strip left, occluded adjacent tile, empty-region click-through unchanged',flush=True)
 else:
  # The actual MyKB suggestion-only strip sets an empty wl_region. Its
  # transparent hit policy is deliberate; do not make it consume clicks.
  assert leftdiff[0]>35 and rightdiff[0]>100 and now==prior and int(state_right[0])==1,(leftdiff,rightdiff,prior,now,state_right)
  assert re.search(r'wl_surface#\d+\.set_input_region\(wl_region#\d+\)',log('provider')) and not re.search(r'wl_region#\d+\.add\(0, 0, 324, 34\)',log('provider')),'actual noninteractive strip region'
  print('IME_STACK_STRIP_ACTUAL_PASS actual strip visible across adjacent tile, declared empty input region respected',flush=True)
  # The floating keyboard advertises a full actual input region and
  # overlaps the same adjacent tile. Verify its real click is delivered to
  # provider and committed to the original editor, not neighbor.
  settings=root/'data/mykb/settings.ini';settings.parent.mkdir(parents=True,exist_ok=True);settings.write_text('[General]\nfloating=true\n')
  d.ipc('focus',id=right);d.ipc('pointer',x=L[0]+30,y=L[1]+35);send(tags[left],'round');send(tags[right],'round');time.sleep(.25)
  float_before=image('float-before');send(tags[left],f'enable {caret_x} {caret_y}')
  wait(lambda:re.search(r'wl_region#\d+\.add\(0, 0, 540, 240\)',log('provider')),'actual interactive 540x240 input region')
  wait(lambda:re.search(r'wl_shm_pool#\d+\.create_buffer\(new id wl_buffer#\d+, 0, '+str(math.ceil(540*scale))+', '+str(math.ceil(240*scale))+',',log('provider')),'floating native buffer')
  time.sleep(.25);float_after=image('float-after');diff=pixel_diff(float_before,float_after,R[0]+8,popup_y+45,R[0]+140,popup_y+78);print('FLOAT_PIXELS',diff,flush=True);assert diff[0]>100
  prior_float=log('provider').count('.commit_string(');neighbor_before=int(re.findall(r'STATE buttons=(\d+)',log(tags[right]))[-1]);d.ipc('pointer',x=R[0]+55,y=popup_y+59);time.sleep(.12);d.ipc('button',code=272,pressed=True);d.ipc('button',code=272,pressed=False);send(tags[left],'round');send(tags[right],'round');time.sleep(.2)
  now_float=log('provider').count('.commit_string(');neighbor_after=int(re.findall(r'STATE buttons=(\d+)',log(tags[right]))[-1]);print('FLOAT_CLICK',prior_float,now_float,neighbor_before,neighbor_after,flush=True)
  assert now_float>prior_float and neighbor_after==neighbor_before and d.windows()[left]['focused'] and not d.windows()[right]['focused'],'interactive IME press preserves editor focus and commits'
  print('IME_STACK_INTERACTIVE_ACTUAL_PASS visible across adjacent tile, real click committed to editor not neighbor',flush=True)
  def destroyed_popup():return len(re.findall(r'zwp_input_popup_surface_v2#\d+\.destroy\(',log('provider')))
  def activate_again():
   d.ipc('focus',id=right);d.ipc('pointer',x=L[0]+30,y=L[1]+35);send(tags[left],'round');send(tags[right],'round')
   before=log('provider').count('.get_input_popup_surface(');send(tags[left],f'enable {caret_x} {caret_y}')
   wait(lambda:log('provider').count('.get_input_popup_surface(')>before,'new actual candidate');time.sleep(.25)
  # Explicit disable destroys old candidate and exposes underlying adjacent tile.
  old=destroyed_popup();send(tags[left],'disable');wait(lambda:destroyed_popup()>old,'actual candidate retirement');d.ipc('pointer',x=L[0]+30,y=L[1]+35);time.sleep(.15)
  gone=image('gone');assert pixel_diff(before,gone,R[0]+8,popup_y+3,R[0]+140,popup_y+30)[0]<20,'candidate pixels retired'
  activate_again();old=destroyed_popup();d.ipc('pointer',x=R[0]+55,y=popup_y+260);send(tags[left],'round');send(tags[right],'round');wait(lambda:destroyed_popup()>old,'outside motion ordinary focus retires candidate')
  prev=int(re.findall(r'STATE buttons=(\d+)',log(tags[right]))[-1]);d.ipc('button',code=272,pressed=True);d.ipc('button',code=272,pressed=False);send(tags[right],'round');assert int(re.findall(r'STATE buttons=(\d+)',log(tags[right]))[-1])==prev+1 and d.windows()[right]['focused'],'outside candidate ordinary tile receives actual input'
  activate_again();old=destroyed_popup();d.ipc('workspace',bank='special',slot=1);wait(lambda:destroyed_popup()>old,'actual workspace switch retires old focused candidate');assert not d.windows(),'hidden normal windows unmapped'
  d.ipc('workspace',bank='normal',slot=1);wait(lambda:len(d.windows())==2,'normal workspace restored');send(tags[left],'round');send(tags[right],'round')
  activate_again();old=destroyed_popup()
  # Actual external session lock; no screenshot or input bypass while locked.
  lockenv=dict(d.env,MYWM_PRIVATE_LOCK_FIXTURE='1',WAYLAND_DEBUG='client')
  lockout=(root/'lock-client.log').open('wb');locker=subprocess.Popen(['/code/lock-client'],env=lockenv,stdin=subprocess.PIPE,stdout=lockout,stderr=subprocess.STDOUT);d.procs.append(locker)
  wait(lambda:'READY' in (root/'lock-client.log').read_text(errors='replace'),'actual lock actor ready');locker.stdin.write(b'take-lock\n');locker.stdin.flush();wait(lambda:'DONE take-lock' in (root/'lock-client.log').read_text(errors='replace'),'actual external lock acquired')
  wait(lambda:d.ipc('status')['locked'],'actual compositor locked');wait(lambda:destroyed_popup()>old,'lock retires active candidate')
  locker.stdin.write(b'lock-status\n');locker.stdin.flush();wait(lambda:'DONE lock-status 1 1 ' in (root/'lock-client.log').read_text(errors='replace'),'actual external lock configured; popup retired')
  locker.stdin.write(b'drop-lock\n');locker.stdin.flush();wait(lambda:not d.ipc('status')['locked'],'actual lock owner released');locker.stdin.write(b'quit\n');locker.stdin.flush();locker.wait(timeout=3);lockout.close()
  print('IME_STACK_LIFECYCLE_PASS disable/ordinary outside focus/workspace hide/external lock retire exact candidate',flush=True)
finally:d.close()
