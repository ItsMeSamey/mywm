"""Private fixture-side client: explicit inherited socket, actual bounded RGBA ROI."""
import socket,struct,time

def child_endpoint():
    # Created inside the already validated private test namespace. Only the
    # compositor gets the child FD via pass_fds; never an ordinary live app.
    parent,child=socket.socketpair()
    return parent,child

def sample(parent,active,region):
    x,y,w,h=region
    assert active in (False,True)
    assert min(x,y)>=0 and w>0 and h>0 and w*h<=524288
    deadline=time.monotonic()+6
    def recv_exact(n):
        out=bytearray()
        while len(out)<n:
            left=deadline-time.monotonic()
            if left<=0:raise TimeoutError("private composed frame readback deadline")
            parent.settimeout(left)
            block=parent.recv(n-len(out))
            if not block:raise RuntimeError("private composed frame channel retired")
            out.extend(block)
        return bytes(out)
    parent.settimeout(2)
    parent.sendall(struct.pack("<Biiii",int(active),x,y,w,h))
    header=recv_exact(25)
    magic,phase,rx,ry,rw,rh,n=struct.unpack("<4sBiiiii",header)
    assert magic==b"DGF1" and phase==int(active) and (rx,ry,rw,rh)==region
    assert (n>0)==active and n>=0
    rgba=recv_exact(w*h*4)
    assert len(rgba)==w*h*4
    return rgba,n
