"""Ordinary isolated product and real independent application context menus.
The caller supplies only private synthetic app profiles and actual executables.
"""
import os,re,sys,time
from pathlib import Path
from private_headless import PrivateHeadlessSession,wait_for
root,weston,wm,qt,brave=map(Path,sys.argv[1:6])
def log(s,tag):return (s.root/(tag+".log")).read_text(errors="replace")
def wire(s,tag):
    text=log(s,tag)
    return {"leave":len(re.findall(r"wl_keyboard[#@]\d+\.leave\(",text)),
            "enter":len(re.findall(r"wl_keyboard[#@]\d+\.enter\(",text)),
            "pointer":len(re.findall(r"wl_pointer[#@]\d+\.(?:enter|motion)\(",text)),
            "attach":len(re.findall(r"wl_surface[#@]\d+\.attach\(wl_buffer[#@]\d+",text)),
            "done":len(re.findall(r"xdg_popup[#@]\d+\.popup_done\(",text)),
            "popup":len(re.findall(r"xdg_surface[#@]\d+\.get_popup\(",text)),
            "popup_grab":len(re.findall(r"xdg_popup[#@]\d+\.grab\(",text)),
            "hide":len(re.findall(r"^MENU_HIDE$",text,re.M)),
            "deactivate":len(re.findall(r"^DEACTIVATE$",text,re.M))}
def shortcut(s):
    s.key(125,True);s.key(31,True);s.key(31,False);s.key(125,False)
def app(s,exe,tag,args=()):
    old=set(s.windows());proc=s.launch_client([exe,*args],tag,{"WAYLAND_DEBUG":"client"})
    def mapped():
        ids=set(s.windows())-old
        if len(ids)==1:
            i=next(iter(ids))
            if s.windows()[i]["rect"]:return i
    return proc,wait_for(mapped,tag+" mapped",30)
def mapped_popup(s,tag,start):
    text=log(s,tag)
    new=re.search(r"xdg_surface[#@](\d+)\.get_popup\(new id xdg_popup[#@](\d+)",text[start:])
    if not new:return False
    xdg,popup=new.groups()
    owner=re.findall(rf"get_xdg_surface\(new id xdg_surface[#@]{xdg}, wl_surface[#@](\d+)\)",text[:start+new.start()])
    if not owner:return False
    surface=owner[-1]
    after=text[start+new.end():]
    return bool(re.search(rf"xdg_popup[#@]{popup}\.configure\(.*?wl_surface[#@]{surface}\.attach\(wl_buffer[#@]\d+.*?wl_surface[#@]{surface}\.commit\(",after,re.S))
def menu(s,i,tag,qt_mode=False):
    s.ipc("focus",id=i)
    # Chromium may advertise title/geometry seconds before its first buffer.
    # Require actual keyboard focus and surface content before clicking.
    wait_for(lambda:wire(s,tag)["enter"]>0 and wire(s,tag)["attach"]>0,tag+" rendered and keyboard focused",20)
    x,y,w,h=s.windows()[i]["rect"]
    px,py=x+w//2,y+h//2
    prior=wire(s,tag)["pointer"]
    s.move(px-8,py)
    wait_for(lambda:wire(s,tag)["pointer"]>prior,tag+" actual pointer arrival",10)
    prior=wire(s,tag)["pointer"]
    s.move(px,py)
    wait_for(lambda:wire(s,tag)["pointer"]>prior,tag+" actual pointer motion",10)
    base=wire(s,tag)
    start=len(log(s,tag))
    s.button(273,True);s.button(273,False)
    # Require the actual popup's own configure, native buffer and commit.
    # Current Chromium uses an ungrabbed xdg_popup for the context menu;
    # Qt QMenu grabs and legitimately moves core keyboard focus to the popup.
    wait_for(lambda:mapped_popup(s,tag,start),tag+" actual mapped context popup",10)
    if qt_mode or wire(s,tag)["popup_grab"]>base["popup_grab"]:
        wait_for(lambda:wire(s,tag)["popup_grab"]>base["popup_grab"] and wire(s,tag)["enter"]>base["enter"],tag+" popup grab and keyboard enter",10)
    if qt_mode:wait_for(lambda:"MENU_SHOW" in log(s,tag),tag+" native QMenu")
    return wire(s,tag)
def retained(s,tag,before):
    current=wire(s,tag)
    for key in ("leave","done","hide","deactivate"):assert current[key]==before[key],(tag,key,before,current)
def own_single_seat(s,tag):
    # Chromium may create separate Wayland connections for its browser and
    # graphics processes. Both must receive the same sole advertised seat;
    # repeated binds (even at different protocol versions) are not new seats.
    text=log(s,tag)
    advertised=re.findall(r'wl_registry[#@]\d+\.global\((\d+), "wl_seat", \d+\)',text)
    bindings=re.findall(r'wl_registry[#@]\d+\.bind\((\d+), "wl_seat", \d+, new id \[unknown\][#@]\d+\)',text)
    assert len(set(advertised))==1 and set(bindings)==set(advertised),(tag,advertised,bindings)
with PrivateHeadlessSession(root,weston,wm,parent_mnt=os.environ["MYWM_TEST_PARENT_MNT_NS"],parent_pid=os.environ["MYWM_TEST_PARENT_PID_NS"],executables=[qt,brave],size=(1280,720),focus_config=True) as s:
    assert s.ipc("status")["retain_workspace_focus"]
    qa,aid=app(s,qt,"qt-normal");a=menu(s,aid,"qt-normal",True)
    shortcut(s);wait_for(lambda:s.ipc("status")["bank"]=="special","special bank")
    qb,bid=app(s,qt,"qt-special");b=menu(s,bid,"qt-special",True);retained(s,"qt-normal",a)
    shortcut(s);wait_for(lambda:s.ipc("status")["bank"]=="normal","normal bank")
    retained(s,"qt-normal",a);retained(s,"qt-special",b)
    qc,cid=app(s,qt,"qt-normal-other");s.ipc("focus",id=cid)
    wait_for(lambda:wire(s,"qt-normal")["done"]>a["done"] and wire(s,"qt-normal")["hide"]>a["hide"],"ordinary same-bank QMenu loss")
    retained(s,"qt-special",b)
    for p in (qa,qb,qc):p.terminate();p.wait(timeout=4)
    wait_for(lambda:not s.windows(),"Qt windows retired");print("INDEPENDENT_REAL_QT_CONTEXT_PASS both banks retained, ordinary same-bank dismissal",flush=True)
    page=root/"synthetic.html";page.write_text("<title>Owned context fixture</title><p>Private synthetic browser context text</p>")
    def browser(tag):
        profile=root/(tag+"-profile");flags=["--ozone-platform=wayland",f"--user-data-dir={profile}","--no-first-run","--no-default-browser-check","--disable-background-networking","--disable-sync","--disable-component-update","--disable-gpu","--disable-breakpad",page.as_uri()]
        p,i=app(s,brave,tag,flags)
        wait_for(lambda:"Owned context fixture - Brave" in log(s,tag),tag+" owned title",30)
        own_single_seat(s,tag);return p,i
    ba,aid=browser("brave-normal");a=menu(s,aid,"brave-normal")
    shortcut(s);wait_for(lambda:s.ipc("status")["bank"]=="special","special Brave bank")
    bb,bid=browser("brave-special");b=menu(s,bid,"brave-special");retained(s,"brave-normal",a)
    shortcut(s);wait_for(lambda:s.ipc("status")["bank"]=="normal","normal Brave bank")
    retained(s,"brave-normal",a);retained(s,"brave-special",b)
    print("INDEPENDENT_REAL_BRAVE_CONTEXT_PASS two fresh profiles retained genuine popup and core focus",flush=True)
