#!/usr/bin/env python3
"""Real installed Qt terminal + exact private IME; compare active/inactive.

The trusted endpoint uses MyWM's explicitly nested fixture capability, not
an unprivileged production-provider impersonation. The provider, compositor
and Qt shell all see owned synthetic paths and the real Wayland wire.
"""
import json,os,pathlib,re,sys,time,stat,hashlib,socket,subprocess
sys.path.insert(0,'/code/tests')
from native_myfm_dnd import Desktop,wait
root=pathlib.Path('/f');assert not any(root.iterdir()) and stat.S_IMODE(root.stat().st_mode)==0o700
for k in ('pid','mnt','net'):assert os.readlink('/proc/self/ns/'+k)!=os.environ['PARENT_'+k.upper()]
assert not any(pathlib.Path(p).exists() for p in ('/dev/dri','/dev/nvidiactl','/dev/snd','/dev/bus/usb','/dev/fuse'))
class ExactDesktop(Desktop):
 def launch(self,args,env,tag):
  if tag=='weston-start':args=[{'--width=1600':'--width=1920','--height=900':'--height=1080'}.get(a,a) for a in args]+['--scale=2']
  elif tag=='mywm' and os.environ.get('TEST_IME')=='1':
   server,provider=socket.socketpair(); control,endpoint=socket.socketpair(socket.AF_UNIX,socket.SOCK_DGRAM)
   env=dict(env,WAYLAND_DEBUG='client',MYWM_PRIVATE_IME_FIXTURE='1',MYWM_PRIVATE_IME_SERVER_FD=str(server.fileno()));env.pop('MYWM_IME_EXEC',None)
   with (self.root/'mywm.log').open('wb') as log:proc=subprocess.Popen([*args,'--test-ime-private'],env=env,stdout=log,stderr=subprocess.STDOUT,pass_fds=(server.fileno(),))
   self.procs.append(proc);server.close()
   pe=dict(env,WAYLAND_SOCKET=str(provider.fileno()),MYWM_DICTATION='1');pe.pop('WAYLAND_DISPLAY',None);pe.pop('MYWM_PRIVATE_IME_SERVER_FD',None)
   with (self.root/'provider.log').open('wb') as log:pp=subprocess.Popen(['/usr/lib/mywm/mykb/mykb-ime'],env=pe,stdin=endpoint,stdout=log,stderr=subprocess.STDOUT,pass_fds=(provider.fileno(),))
   self.procs.append(pp);provider.close();endpoint.close();self.control=control
   return proc
  return super().launch(args,env,tag)
d=ExactDesktop(root,pathlib.Path('/code/mywm'),'/weston',os.environ['PARENT_PID'],os.environ['PARENT_MNT'],use_portal=False)
try:
 wait(lambda:any(o.get('scale')==2.0 for o in d.ipc('outputs')), 'logical scale2');print('OUTPUT',d.ipc('outputs'),flush=True)
 def data(tag):
  p=root/(tag+'.log');return p.read_text(errors='replace') if p.exists() else ''
 def report(label,**kw):print(label,json.dumps(kw),flush=True)
 p=d.launch(['/code/myterm'],dict(d.env,WAYLAND_DEBUG='client',SHELL='/bin/sh'),'term'); ident=wait(lambda:next(iter(d.windows()),None),'actual Terminal window'); time.sleep(.8)
 assert bool(re.search(r'zwp_input_method_v2#\d+\.activate\(',data('provider')))==(os.environ.get('TEST_IME')=='1')
 assert bool(re.search(r'zwp_input_method_v2#\d+\.grab_keyboard\(',data('provider')))==(os.environ.get('TEST_IME')=='1')
 assert re.search(r'zwp_text_input_v3#\d+\.enable\(',data('term'))
 w=d.windows()[ident];report('TERM_WINDOW',w=w,provider_private=bool(re.search(r'zwp_input_method_v2#\d+\.activate\(',data('provider'))),wire_enable=bool(re.search(r'zwp_text_input_v3#\d+\.enable\(',data('term'))),provider_grab=bool(re.search(r'zwp_input_method_v2#\d+\.grab_keyboard\(',data('provider'))))
 def button(c,v):d.ipc('button',code=c,pressed=v)
 def key(c,v):d.ipc('key',code=c,pressed=v)
 def point(x,y):d.ipc('pointer',x=x,y=y)
 def keywire():return re.findall(r'wl_keyboard#\d+\.key\(\d+, \d+, (\d+), (\d+)\)',data('term'))
 def wire():return len(re.findall(r'wl_pointer#\d+\.button\(',data('term'))),len(re.findall(r'get_popup\(',data('term'))),len(re.findall(r'xdg_popup#\d+\.popup_done\(',data('term')))
 x,y,width,height=w['rect'];point(x+width//2,y+height//2);time.sleep(.2)
 before=wire();key(125,True);time.sleep(.15);button(272,True);time.sleep(.15);point(x+width//2+120,y+height//2+80);time.sleep(.25);held=d.windows()[ident];button(272,False);key(125,False);time.sleep(.2);report('TERM_SUPER',old=w,held=held,new=d.windows()[ident],wire_delta=[b-a for a,b in zip(before,wire())]);
 assert held['rect'][:2]!=w['rect'][:2] and wire()[0]==before[0], 'Super initiating button leaked or window stationary'
 for i in range(3):
  point(x+width//2-100*i,y+height//2-50*i);time.sleep(.15);before=wire();button(273,True);button(273,False);time.sleep(.4);report('TERM_RIGHT_'+str(i),wire_delta=[b-a for a,b in zip(before,wire())],drag_active=d.stats()['drag_active']); assert wire()[1]-before[1]==1 and wire()[2]-before[2]==(1 if i else 0), ('popup not retained',i,before,wire())
 key(1,True);key(1,False);time.sleep(.5)
 before=wire();provider0=len(re.findall(r'zwp_input_method_v2#\d+\.grab_keyboard\(',data('provider')))
 report('TERM_AFTER_ESCAPE',wire=before,provider_grabs=provider0,provider_activations=len(re.findall(r'zwp_input_method_v2#\d+\.activate\(',data('provider'))),provider_deactivations=len(re.findall(r'zwp_input_method_v2#\d+\.deactivate\(',data('provider'))))
 # Hold owned synthetic modifier across menu takeover and release. Do not
 # deliver an artificial release from either provider or compositor.
 held0=len(keywire());before_keys=len(re.findall(r'wl_keyboard#\d+\.key\(',data('term')));key(42,True);time.sleep(.15);point(x+width//2-220,y+height//2-120);button(273,True);button(273,False);time.sleep(.2);key(42,False);time.sleep(.15);key(1,True);key(1,False);time.sleep(.4)
 report('TERM_HELD_MODIFIER_POPUP',client_keys=len(re.findall(r'wl_keyboard#\d+\.key\(',data('term')))-before_keys,popup_wire=wire()); assert [tuple(map(int,e)) for e in keywire()[held0:]]==[(42,1),(42,0),(1,1),(1,0)],keywire()[held0:]
 # Move between normal and special while the physical Super+left stream is held.
 def carry(label,code):
  w=d.windows()[ident];x,y,ww,hh=w['rect'];point(x+ww//2,y+hh//2);time.sleep(.15);before=wire();key(125,True);button(272,True);time.sleep(.15);key(code,True);key(code,False);time.sleep(.3);during=d.windows().get(ident);button(272,False);key(125,False);time.sleep(.3);report(label,before=w,during=during,after=d.windows().get(ident),wire_delta=[b-a for a,b in zip(before,wire())]); assert during and during['workspace']!=w['workspace'] and d.windows()[ident]['workspace']==during['workspace'] and wire()[0]==before[0],label
 carry('TERM_NORMAL_CARRY',3);carry('TERM_SPECIAL_CARRY',31)
 # Return from editor focus by normal Escape; owned synthetic A make/break
 # proves the private provider still receives input after popup ownership changes.
 end0=len(keywire());before=len(re.findall(r'zwp_input_method_keyboard_grab_v2#\d+\.key\(',data('provider')));kbefore=len(re.findall(r'wl_keyboard#\d+\.key\(',data('term')));key(30,True);key(30,False);time.sleep(.4);report('TERM_PRIVATE_KEY',provider_keys=len(re.findall(r'zwp_input_method_keyboard_grab_v2#\d+\.key\(',data('provider')))-before,client_keys=len(re.findall(r'wl_keyboard#\d+\.key\(',data('term')))-kbefore); assert [tuple(map(int,e)) for e in keywire()[end0:]]==[(30,1),(30,0)]; assert (len(re.findall(r'zwp_input_method_keyboard_grab_v2#\d+\.key\(',data('provider')))-before)==(2 if os.environ.get('TEST_IME')=='1' else 0)
finally:d.close()
