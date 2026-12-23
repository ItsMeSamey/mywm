// This helper refuses normal invocation; the harness supplies a disposable
// Xvfb socket in an unshared network namespace and isolated /tmp.
#include <X11/Xlib.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
int main(int argc,char **argv){
    if(argc!=3||!getenv("MYWM_PRIVATE_LOCK_RESIZE_FIXTURE"))return 2;
    int w=atoi(argv[1]),h=atoi(argv[2]);
    if(w<1||h<1||w>4096||h>4096)return 3;
    Display *d=XOpenDisplay(NULL);if(!d)return 4;
    Window root=DefaultRootWindow(d),parent,report,*children=NULL,target=0;
    unsigned n=0;
    if(!XQueryTree(d,root,&report,&parent,&children,&n))return 5;
    for(unsigned i=0;i<n;i++){
        XWindowAttributes a;
        char *name=NULL;
        if(XGetWindowAttributes(d,children[i],&a)&&a.map_state==IsViewable&&
           XFetchName(d,children[i],&name)&&name&&!strcmp(name,"Smithay"))target=children[i];
        if(name)XFree(name);
    }
    if(children)XFree(children);
    if(!target){XCloseDisplay(d);return 6;}
    XResizeWindow(d,target,(unsigned)w,(unsigned)h);XSync(d,False);
    XWindowAttributes a;if(!XGetWindowAttributes(d,target,&a))return 7;
    printf("%d %d\n",a.width,a.height);
    XCloseDisplay(d);
    return (a.width==w&&a.height==h)?0:8;
}
