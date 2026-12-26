#!/usr/bin/python3
"""Trusted host collector: fixed names/limits, independently verify completed receipts."""
import pathlib as P,os,stat,sys,hashlib as H
base=P.Path(sys.argv[1]);uid=os.getuid();total=0
def owned_dir(name,parent=None):
 fd=os.open(name,os.O_RDONLY|os.O_DIRECTORY|os.O_NOFOLLOW,dir_fd=parent);st=os.fstat(fd)
 assert stat.S_ISDIR(st.st_mode) and st.st_uid==uid and not st.st_mode&0o077
 return fd
root=owned_dir(base);host=owned_dir('host',root);mounted=owned_dir('out',root);ev=owned_dir('evidence',mounted);packages=owned_dir('package',mounted)
host_expected={'source.commit','source.tree','input.sha256','image-digests.log','host-resources.log','container.log','container.status'}
expected=set("""resource.log base-inventory.log pkg-db.log pkg-db.sha256.log pkg-install.log bootstrap-toolchain-closure.log source-verify.log cgroup-final.log
product-before.log actual.SRCINFO toolchain-closure.log tools.log shared-input.log smithay-archive.log vendor-prepare.log vendor-before.log cargo-fetch.log retired-texture-policy.log build.log retained-mywm linked.sha256 package.log package.entries package.PKGINFO package.BUILDINFO package.MTREE package.metadata actual-package-closure.txt mywm.dynamic mywm.needed mywm.elf mywm.ldd test-coordinated-cargo.jsonl test-coordinated-build.log retained-bin-harness retained-lib-harness harness.sha256 vendor-after.log product-after.log source-after.log unqualified.txt qualification.status""".split())
tags=['prefer_buffered_owner_then_highest_buffered_peer', 'denied_popup_is_retired_once_before_a_delayed_commit', 'root_shm_release_retires_actual_owner_only', 'held_control_waits_for_repeat_unless_other_work_is_due', 'independent_audio_mute_buttons_do_not_overlap_slider', 'continuous_slider_range', 'disconnect_releases_only_dead_imports_before_any_renderer_drain', 'notice_retry_only_while_active_popup_can_be_drawn', 'active_popup_geometry_uses_shared_pitch_for_rectangles_and_cache_limit', 'active_popup_snapshot_never_waits_for_store_owner', 'hidden_capture_flash_has_no_16ms_wake_and_visible_flash_keeps_existing_cadence', 'hidden_capture_flash_retires_without_reappearing_and_visible_flash_expires', 'output_inactive_retires_cosmetic_flash_without_an_overlay_draw', 'frozen_scene_owner_receipts_protect_first_sample_and_exact_capture_only', 'expired_preview_sources_retire_without_dropping_live_reuse_or_waking_retired_jobs', 'resource_summary_root_candidates_are_disjoint_and_do_not_infer_scanout_lifetime', 'periodic_logger_default_off_and_opt_in_preserves_old_deadlines']
expected.update(t+s for t in tags for s in ('.log','.status'))
pkg='itsmesamey.mywm-0.1.0-56-x86_64.pkg.tar.zst'
def members(fd,allowed):
 names=set(os.listdir(fd));assert names<=allowed and len(names)<=128,(names-allowed)
 return names
hf=members(host,host_expected);ef=members(ev,expected);pf=members(packages,{pkg,'SHA256SUMS'});assert hf
def read(fd,name,limit,allowedmode=(0o600,0o644)):
 global total
 before=os.stat(name,dir_fd=fd,follow_symlinks=False)
 def regular(st):return stat.S_ISREG(st.st_mode) and st.st_uid==uid and st.st_nlink==1 and stat.S_IMODE(st.st_mode) in allowedmode and 0<=st.st_size<=limit
 def ident(st):return st.st_dev,st.st_ino,st.st_mode,st.st_uid,st.st_nlink,st.st_size,st.st_mtime_ns,st.st_ctime_ns
 assert regular(before),(name,before.st_mode,before.st_size)
 fd2=os.open(name,os.O_RDONLY|os.O_NOFOLLOW|os.O_NONBLOCK,dir_fd=fd)
 with os.fdopen(fd2,'rb') as f:
  a=os.fstat(f.fileno());assert regular(a) and ident(a)==ident(before)
  data=f.read(limit+1);b=os.fstat(f.fileno())
  assert len(data)==a.st_size and ident(b)==ident(a)==ident(os.stat(name,dir_fd=fd,follow_symlinks=False))
 total+=len(data);assert total<=256*1024*1024
 return data
blobs={n:read(host,n,8*1024*1024) for n in sorted(hf)}
for n in sorted(ef):
 if n in ('retained-bin-harness','retained-lib-harness'):blobs[n]=read(ev,n,64*1024*1024,(0o700,))
 elif n=='retained-mywm':blobs[n]=read(ev,n,32*1024*1024)
 else:blobs[n]=read(ev,n,8*1024*1024)
success=blobs.get('container.status')==b'0\n'
sha=lambda b:H.sha256(b).hexdigest()
def manifest(names):return ''.join(sha(blobs[n])+'  '+n+'\n' for n in names).encode()
pkgdata=None;checksum=None
if pf:
 raw={n:read(packages,n,32*1024*1024 if n==pkg else 4096) for n in sorted(pf)}
 if pf=={pkg,'SHA256SUMS'} and raw['SHA256SUMS']==(sha(raw[pkg])+'  '+pkg+'\n').encode():
  pkgdata,checksum=raw[pkg],raw['SHA256SUMS']
if success:
 assert hf==host_expected and ef==expected and pf=={pkg,'SHA256SUMS'} and pkgdata is not None,(expected-ef,host_expected-hf,pf)
 assert blobs['qualification.status']==b'SUPPORTED_CPU_ONLY_PASS\n'
 assert all(blobs[t+'.status']==b'0\n' for t in tags)
 assert blobs['source.commit']==(os.environ['APPROVED_COMMIT']+'\n').encode() and blobs['source.tree']==(os.environ['APPROVED_TREE']+'\n').encode()
 assert blobs['linked.sha256']==manifest(['retained-mywm'])
 assert blobs['harness.sha256']==manifest(['retained-bin-harness','retained-lib-harness'])
 assert blobs['product-before.log']==blobs['product-after.log']==b'WM56_EXACT_PRODUCT_TREE_177_PASS\n'
 assert blobs['source-after.log']==b'EXACT_TRACKED_SOURCE_AFTER_PASS files=188\n'
 assert sha(blobs['base-inventory.log'])=='d8ab4212ef78c63da26675c482ab484666866468d98b59a01b3fbe662d405415'
 assert all(sha(blobs[k])=='e67b0ad5ba7432e3184484b04bacac310eff75c8f981449591adb7962ef7fc78' for k in ('bootstrap-toolchain-closure.log','toolchain-closure.log','actual-package-closure.txt'))
 lines=blobs['cgroup-final.log'].decode('ascii').splitlines()
 def val(key):return lines[lines.index(key)+1]
 assert val('memory.max')=='10737418240' and val('memory.swap.max')=='0' and int(val('memory.peak'))<=10737418240
 q,p=map(int,val('cpu.max').split());assert q==4*p and p>0
 assert 'oom 0' in lines and 'oom_kill 0' in lines
 # The container qualified the package's embedded ELF by exact byte copy.
 # Independent native ABI/reciprocal MTREE qualification remains downstream.
elif pkgdata is not None:
 # Preserve complete bytes only under evidence, not an installable success artifact.
 blobs['unqualified-package.pkg.tar.zst']=pkgdata
 blobs['unqualified-package-status.txt']=b'CONTAINER_FAILED; retained bytes only; no qualification\n'
dest=base/'upload';dest.mkdir(mode=0o700)
evidence=dest/'evidence';evidence.mkdir(mode=0o700)
def write(d,n,b):
 with (d/n).open('xb') as f:f.write(b)
for n,data in blobs.items():write(evidence,n,data)
write(evidence,'HOST_SHA256SUMS',manifest(sorted(blobs)))
if success:
 folder=dest/'package';folder.mkdir(mode=0o700);write(folder,pkg,pkgdata);write(folder,'SHA256SUMS',checksum)
print('MYWM_HOST_ARTIFACT_ALLOWLIST_PASS',len(blobs),total,'package',success)
