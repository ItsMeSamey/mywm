"""Genuine nested composed-target pixel check, no outer screenshot or GPU node."""
from pathlib import Path
import os,sys,struct,zlib,hashlib,importlib.util
from private_headless import PrivateHeadlessSession,wait_for
spec=importlib.util.spec_from_file_location("raw_workspace_smoke",Path(__file__).with_name("raw-workspace-smoke.py"))
raw=importlib.util.module_from_spec(spec);spec.loader.exec_module(raw)
Client,place,setup,active,shortcut,center,members,wire_start,wire_target,wire_drop,create_payload,require,no_output,KEY_S,BTN_LEFT=(getattr(raw,name) for name in ("Client","place","setup","active","shortcut","center","members","wire_start","wire_target","wire_drop","create_payload","require","no_output","KEY_S","BTN_LEFT"))
from private_drag_frame_reader import child_endpoint,sample
BG=(68,102,136)
RED=(224,32,64); BLUE=(32,96,224); HALF=(34,179,68)
ANCHORS=((24,24,(208,64,32)),(292,24,(32,160,208)),(24,192,(80,192,48)),(292,192,(176,112,224)))

def close_color(actual,expected):
    return all(abs(a-b)<=3 for a,b in zip(actual,expected))

def read_at(image,rect,p):
    x,y,w,h=rect;px,py=p
    require(x<=px<x+w and y<=py<y+h,"pixel outside bounded ROI")
    at=((py-y)*w+px-x)*4
    return tuple(image[at:at+3])

def check_pixel(image,rect,p,expected,label):
    actual=read_at(image,rect,p)
    require(close_color(actual,expected),(label,p,actual,expected))

def read_scene(sock,rect,phase):
    rgba,count=sample(sock,phase,rect)
    rx,ry,_,_=rect
    for x,y,color in ANCHORS:check_pixel(rgba,rect,(rx+x,ry+y),color,"nonblack orientation anchor")
    return rgba,count

def retain_frame(root,label,image,rect):
    # Actual bounded ROI bytes from the authenticated compositor reply;
    # lossless PNG wrapping, no synthetic repaint or screenshot substitution.
    _,_,w,h=rect
    def chunk(kind,body):
        return struct.pack('>I',len(body))+kind+body+struct.pack('>I',zlib.crc32(kind+body)&0xffffffff)
    png=b'\x89PNG\r\n\x1a\n'+chunk(b'IHDR',struct.pack('>IIBBBBB',w,h,8,6,0,0,0))
    png+=chunk(b'IDAT',zlib.compress(b''.join(b'\x00'+image[y*w*4:(y+1)*w*4] for y in range(h))))+chunk(b'IEND',b'')
    with (root/(label+'.png')).open('xb') as stream:stream.write(png)
    print('ACTUAL_ROI_SHA256',label,hashlib.sha256(image).hexdigest(),flush=True)

def icon_points(image,rect,p,offset):
    px,py=p; ox,oy=offset; x,y=px+ox,py+oy
    for dx,dy,color,label in ((35,35,RED,"opaque red"),(50,35,HALF,"premultiplied half green"),
                           (35,50,BLUE,"opaque blue"),(50,50,BG,"transparent margin")):
        check_pixel(image,rect,(x+dx,y+dy),color,label)

def baseline_points(image,rect,p,offset):
    x,y=p[0]+offset[0],p[1]+offset[1]
    for dx,dy in ((35,35),(50,35),(35,50),(50,50)):
        check_pixel(image,rect,(x+dx,y+dy),BG,"known no-icon baseline")

def main():
    root,weston,wm,exe=map(Path,sys.argv[1:5]);evidence=[]
    parent,child=child_endpoint()
    s=PrivateHeadlessSession(root,weston,wm,parent_mnt=os.environ['MYWM_TEST_PARENT_MNT_NS'],
                            parent_pid=os.environ['MYWM_TEST_PARENT_PID_NS'],executables=[exe],size=(1280,720),focus_config=True,drag_frame_fd=child.fileno())
    try:
        s.start();child.close()
        path,content=create_payload(s.root,'pixels',evidence)
        setup(s,'normal',2);source=Client(s,exe,'source',True,path,s.root/'source-unexpected',evidence)
        old=Client(s,exe,'old-target',False,path,s.root/'old-received',evidence)
        place(s,source,90,100);place(s,old,500,100)
        setup(s,'special',1);target=Client(s,exe,'target',False,path,s.root/'received',evidence);place(s,target,500,100)
        rect=(500,100,320,220);p=(644,194);q=(664,206)
        s.move(*p);special_before,_=read_scene(parent,rect,False);baseline_points(special_before,rect,p,(-4,-4))
        s.move(*q);special_after,_=read_scene(parent,rect,False);baseline_points(special_after,rect,q,(-4,-4))
        setup(s,'normal',2);s.move(*p);before,_=read_scene(parent,rect,False);baseline_points(before,rect,p,(0,0))
        s.move(*center(s,source));wait_for(lambda:source.command('status')['under'],'source authentic pointer enter')
        source.command('arm');s.button(BTN_LEFT,True)
        start=wait_for(lambda:v if (v:=source.command('status'))['started']==1 else None,'one real drag start')
        source_receipt=wire_start(source,start['serial']);wait_for(lambda:source.command('status')['icon_frames']>0,'first real icon callback')
        s.move(*p);old_live=wait_for(lambda:v if (v:=old.command('status'))['live_generation'] and v['live_action']==1 else None,'old target accepted')
        old_wire=wire_target(old);initial,n=read_scene(parent,rect,True);icon_points(initial,rect,p,(0,0))
        check_pixel(initial,rect,(p[0]+27,p[1]+36),BG,'unshifted leading boundary')
        frame_count=source.command('status')['icon_frames'];source.command('offset')
        wait_for(lambda:source.command('status')['icon_frames']>frame_count,'real offset frame callback')
        shifted,_=read_scene(parent,rect,True);icon_points(shifted,rect,p,(-4,-4))
        check_pixel(shifted,rect,(p[0]+27,p[1]+36),RED,'offset applied once')
        require(initial!=shifted,'offset left actual pixels unchanged')
        shortcut(s,KEY_S);wait_for(lambda:active(s,'special',1),'genuine workspace shortcut')
        wait_for(lambda:members(s,((source.id,'normal',2,False),(old.id,'normal',2,False),(target.id,'special',1,True))),'original source retained')
        wait_for(lambda:v if (v:=old.command('status'))['last_leave']==old_live['live_generation'] and not v['live_generation'] else None,'original target left')
        s.move(*p);live=wait_for(lambda:v if (v:=target.command('status'))['live_generation'] and v['live_action']==1 else None,'new target accepted')
        receipt=wire_target(target);cross,_=read_scene(parent,rect,True);icon_points(cross,rect,p,(-4,-4))
        s.move(*q);moved,_=read_scene(parent,rect,True);icon_points(moved,rect,q,(-4,-4));require(cross!=moved,'cursor movement left icon pixels unchanged')
        require(no_output(s.root/'old-received') and no_output(s.root/'received'),'premature drop')
        s.button(BTN_LEFT,False)
        delivered=wait_for(lambda:v if (v:=target.command('status'))['received']==1 else None,'one real URI delivery')
        done=wait_for(lambda:v if (v:=source.command('status'))['finished']==1 else None,'one native drag terminal')
        require(delivered['drops']==1 and delivered['last_drop']==delivered['last_finish']==live['live_generation'],'wrong offer terminal')
        require(done['started']==1 and done['sent']==1 and done['cancelled']==0 and no_output(s.root/'old-received'),'source/grab owner changed')
        require((s.root/'received').read_bytes()==content,'file bytes mismatch');wire_drop(target,receipt)
        require(wire_start(source,start['serial'])==source_receipt,'source serial changed')
        after,n0=read_scene(parent,rect,False);baseline_points(after,rect,q,(-4,-4));require(n0==0,'icon retained after real drop');require(after==special_after,'same-pointer scene not exactly restored')
        for label,image in (('normal-baseline',before),('normal-icon',initial),('normal-offset',shifted),
                            ('special-baseline',special_before),('special-icon',cross),('special-moved',moved),
                            ('special-final-baseline',special_after),('special-postdrop',after)):
            retain_frame(s.root,label,image,rect)
        print('ACTUAL_COMPOSED_DRAG_FRAME_PASS nonblack/RGBA/orientation/opaque/premultiplied-alpha/transparent/offset/move/workspace/drop',flush=True)
        source.stop();old.stop();target.stop()
    finally:
        child.close();parent.close();s.close()
if __name__=='__main__':main()
