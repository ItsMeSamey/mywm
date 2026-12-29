#!/usr/bin/env python3
"""Private real MyFM/Qt Wayland regression for compositor-owned Super drag.

The geometry observer identifies real file item and blank coordinates. All
keys, presses, motion and releases use the existing private MyWM input path;
never synthesize Qt app events or touch an actual user's session/files.
"""
import json,os,pathlib,re,sys,time,shutil,stat,subprocess
sys.path.insert(0,'/code/tests')
from native_myfm_dnd import Desktop,wait
root=pathlib.Path('/f'); assert root.is_dir() and not any(root.iterdir()) and stat.S_IMODE(root.stat().st_mode)==0o700
for k in ('pid','mnt','net'):assert os.readlink('/proc/self/ns/'+k)!=os.environ['PARENT_'+k.upper()]
assert not any(pathlib.Path(p).exists() for p in ('/dev/dri','/dev/nvidiactl','/dev/snd','/dev/bus/usb','/dev/fuse'))
install=root/'install';(install/'build').mkdir(parents=True);(install/'target/release').mkdir(parents=True);(install/'.tmp').mkdir()
exe=install/'build/myfm';shutil.copy2('/code/myfm',exe)
core=install/'target/release/myfm-core';core.write_text('''#!/usr/bin/python3
import os,sys
args=sys.argv[1:]
if args in (["devices"],["mtp-detect"]):print("[]");sys.exit(0)
if not args or args[0].startswith("mtp-") or args[0] in ("open","open-with","batch","rename-record"):sys.exit(92)
os.execv("/code/myfm-core",["/code/myfm-core",*args])
''');core.chmod(0o700)
d=Desktop(root,pathlib.Path('/code/mywm'),'/weston',os.environ['PARENT_PID'],os.environ['PARENT_MNT'],use_portal=False)
try:
 def client(tag,kind="blank"):
  base=root/tag;base.mkdir(); folder=base/'local';folder.mkdir();(folder/'owned-file.txt').write_text('fixture');(folder/'destination').mkdir()
  env=dict(d.env,MYFM_PRIVATE_DRAG_TEST='1',MYFM_PRIVATE_DND_ROOT=str(root),MYFM_TEST_TRASH_HOME_ONLY='1',MYFM_TEST_DISABLE_STREAM_DRAG='1',WAYLAND_DEBUG='client')
  for key,name in (('HOME','home'),('XDG_CONFIG_HOME','config'),('XDG_DATA_HOME','data'),('XDG_CACHE_HOME','cache'),('XDG_STATE_HOME','state'),('TMPDIR','tmp')):
   path=base/name;path.mkdir(mode=0o700);env[key]=str(path)
  c=d.client(exe,str(folder),env,dict(ready=str(base/'points.json'),kind=kind,tag=tag,names=['owned-file.txt']))
  return c
 def key(code,pressed):d.ipc('key',code=code,pressed=pressed)
 def button(code,pressed):d.ipc('button',code=code,pressed=pressed)
 def point(x,y):d.ipc('pointer',x=x,y=y)
 def snap(c):return next(w for w in d.ipc('windows') if w['id']==c[1])
 def wire(c):
  data=(root/(c[2].parent.name+'.log')).read_text(errors='replace');return len(re.findall(r'wl_pointer#\d+\.button\(',data)),len(re.findall(r'xdg_popup#\d+\.popup_done\(',data))
 def report(label,**kw):print(label,json.dumps(kw),flush=True)
 def settle():time.sleep(.15)
 def gesture(label,c,which='source',focus=True,cross=None):
  if focus:d.ipc('focus',id=c[1]);settle()
  x,y=d.geometry(c,which); before=snap(c); w0=wire(c); ds0=d.stats()['drags']; point(x,y);settle(); key(125,True);settle();button(272,True);settle();
  try:
   # Enough movement beyond compositor's 4px threshold, stay within output.
   dx=-100 if x>900 else 100;dy=-70 if y>500 else 70
   point(x+dx,y+dy);settle(); held=snap(c); active=d.stats()['drag_active'];
   if cross:
    key(cross,True);key(cross,False);settle();during=snap(c)
   else:during=held
  finally:
   button(272,False);key(125,False);settle()
  after=snap(c);w1=wire(c); report(label,before=before,held=held,during=during,after=after,wire_buttons=w1[0]-w0[0],popup_done=w1[1]-w0[1],file_dnd=d.stats()['drags']-ds0,active=active,point=(x,y))
  assert w1[0]==w0[0],(label,'initiating compositor button leaked to app',w0,w1)
  assert d.stats()['drags']==ds0 and not active,(label,'unexpected native file drag')
  assert held['rect'][:2]!=before['rect'][:2],(label,'no held window movement')
  if label in ('MAXIMIZED_ICON','FULLSCREEN_ICON'):
   assert after['rect'][2]<before['rect'][2],(label,'expanded state not restored',before,after)
   # Real restored size can arrive after motion, but the captured rect must be under the pointer.
   rx=(x-before['rect'][0])/before['rect'][2];ry=(y-before['rect'][1])/before['rect'][3]
   expected=(round(x+dx-rx*held['rect'][2]),round(y+dy-ry*held['rect'][3]))
   assert abs(held['rect'][0]-expected[0])<=3 and abs(held['rect'][1]-expected[1])<=3,(label,'restored anchor',held['rect'],expected)
  if label=='POPUP_SUPER_BLANK':
   assert w1[1]>w0[1],(label,'actual popup_done missing')
   log=(root/'app-a.log').read_text(errors='replace')
   grabs=list(re.finditer(r'xdg_popup#(\d+)\.grab\(',log));assert grabs
   role=grabs[-1][1];tail=log[grabs[-1].end():]
   done=tail.index(f'xdg_popup#{role}.popup_done(');destroy=tail.index(f'xdg_popup#{role}.destroy(')
   assert done<destroy,(label,'exact old popup retirement order')
  if cross:assert during['workspace']!=before['workspace'] and after['workspace']==during['workspace'],(label,'carried window lost')

 mode=sys.argv[1];assert mode in ('local','controls')
 if mode=='local':
  a=client('app-a');b=client('app-b');
  report('BASE_WINDOWS',a=snap(a),b=snap(b))
  gesture('TILED_ICON',a,'source')
  gesture('TILED_BLANK',a,'target')
  gesture('UNFOCUSED_ICON',a,'source',False)
  # Maximize uses actual compositor command, then authentic key/pointer stream.
  d.ipc('maximize',id=a[1],enabled=True);settle();gesture('MAXIMIZED_ICON',a,'source');d.ipc('maximize',id=a[1],enabled=False);settle()
  d.ipc('fullscreen',id=a[1],enabled=True);settle();gesture('FULLSCREEN_ICON',a,'source');d.ipc('fullscreen',id=a[1],enabled=False);settle()
  # Popup test: ordinary real right press, then same root blank Super press.
  d.ipc('focus',id=a[1]);settle();x,y=d.geometry(a,'source');point(x,y);settle();button(273,True);button(273,False);settle();report('POPUP_OPEN',wire=wire(a),popup_created=len(re.findall(r'get_popup\(', (root/'app-a.log').read_text(errors='replace'))))
  gesture('POPUP_SUPER_BLANK',a,'target',False)
  # Escape closes any ordinary surviving popup, then normal Super move across workspaces.
  key(1,True);key(1,False);settle()
  gesture('CROSS_NORMAL',a,'source',True,cross=3)
  # Return to normal slot1 if needed using authentic shortcut, then carry into special.
  if snap(a)['workspace']!=d.stats()['workspace']:
   key(125,True);key(2,True);key(2,False);key(125,False);settle()
  gesture('CROSS_SPECIAL',a,'source',True,cross=31)
 else:
  a=client('app-a','source');b=client('app-b','blank');
  def no_motion_transfer(label,mode,keycode,reverse):
   d.ipc('focus',id=a[1]);d.ipc(mode,id=a[1],enabled=True);settle();x,y=d.geometry(a,'source');before=snap(a);w0=wire(a);point(x,y);settle();key(125,True);button(272,True);settle();
   try:
    key(keycode,True);key(keycode,False);settle();during=snap(a);active=d.stats()['workspace']
   finally:button(272,False);key(125,False);settle()
   after=snap(a);report(label,before=before,during=during,after=after,active_workspace=active,wire_buttons=wire(a)[0]-w0[0]);
   assert during['workspace']==active and after['workspace']==active and after['rect']==before['rect'],(label,'no-motion expanded carry lost',before,during,after)
   assert wire(a)[0]==w0[0],(label,'initiating compositor button leaked')

   # Fixture setup only: expose the actual retained window again without
   # confusing a regular workspace switch with the tested physical carry.
   if snap(a)['workspace']!=d.stats()['workspace']:
    d.ipc('workspace',workspace=snap(a)['workspace']);settle()
   d.ipc(mode,id=a[1],enabled=False);settle()
  no_motion_transfer('MAXIMIZED_CROSS_NO_MOTION','maximize',3,2)
  # Separate resize no-op before fullscreen transition.
  d.ipc('focus',id=a[1]);d.ipc('maximize',id=a[1],enabled=True);settle();x,y=d.geometry(a,'source');before=snap(a);w0=wire(a);point(x,y);settle();key(125,True);button(273,True);point(x+80,y+60);settle();held=snap(a);button(273,False);key(125,False);settle();report('MAXIMIZED_SUPER_RIGHT',before=before,held=held,wire_buttons=wire(a)[0]-w0[0]);assert before['rect']==held['rect'] and wire(a)[0]==w0[0], 'expanded resize leaked or changed size';d.ipc('maximize',id=a[1],enabled=False);settle()
  no_motion_transfer('FULLSCREEN_CROSS_NO_MOTION','fullscreen',31,31)
  # Independent Qt source uses standard QDrag directly, without the MyFM-specific document portal preparation.
  d.stop(a,b)
  payload=root/'ordinary-payload.txt';payload.write_text('private dnd fixture\n')
  old=set(d.windows());source=d.launch(['/code/qt-dnd-client','source',str(payload),'copy'],dict(d.env,WAYLAND_DEBUG='client'),'ordinary-source');sid=wait(lambda:next(iter(set(d.windows())-old),None),'ordinary Qt source')
  old=set(d.windows());target=d.launch(['/code/qt-dnd-client','target',str(payload),'copy'],dict(d.env,WAYLAND_DEBUG='client'),'ordinary-target');tid=wait(lambda:next(iter(set(d.windows())-old),None),'ordinary Qt target')
  d.ipc('focus',id=sid);settle();x,y,w,h=d.windows()[sid]['rect'];x+=w//2;y+=h//2;point(x,y);settle();ds=d.stats()['drags'];button(272,True);settle();point(x+35,y+5)
  try:
   wait(lambda:d.stats()['drag_active'] and d.stats()['drags']==ds+1,'ordinary actual Qt QDrag before Super',5)
   key(125,True);settle();active=d.stats()['drag_active'];report('PRESS_BEFORE_SUPER',active=active,drags=d.stats()['drags']-ds,wire_actual=('start_drag(' in (root/'ordinary-source.log').read_text(errors='replace')));assert active
   key(1,True);key(1,False)
  finally:
   button(272,False);key(125,False)
  wait(lambda:not d.stats()['drag_active'],'ordinary QDrag canceled',5)
finally:d.close()
