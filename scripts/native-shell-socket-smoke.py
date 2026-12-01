#!/usr/bin/env python3
#J971_r37_004
"""NS1-b1: real AF_UNIX socket pairs, flags, stream bytes, readiness and lifetime."""
import argparse
import json
from pathlib import Path
import subprocess

SOURCE = r'''use std::{io::{Read, Write, ErrorKind}, os::{fd::AsRawFd, unix::net::UnixStream}, thread, time::Duration};
#[repr(C)]
struct Event { events: u32, data: u64 }
unsafe extern "C" {
    fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    fn close(fd: i32) -> i32;
    fn socketpair(domain: i32, kind: i32, protocol: i32, out: *mut i32) -> i32;
    fn epoll_create1(flags: i32) -> i32;
    fn epoll_ctl(epfd: i32, op: i32, fd: i32, event: *const Event) -> i32;
    fn epoll_wait(epfd: i32, events: *mut Event, max: i32, timeout: i32) -> i32;
}
fn main() {
    let (mut a, mut b) = UnixStream::pair().unwrap();
    assert!(a.take_error().unwrap().is_none());
    assert!(a.local_addr().unwrap().is_unnamed());
    assert!(a.peer_addr().unwrap().is_unnamed());
    assert_eq!(unsafe { fcntl(a.as_raw_fd(), 1) } & 1, 1);
    assert_eq!(unsafe { fcntl(a.as_raw_fd(), 2, 0) }, 0);
    assert_eq!(unsafe { fcntl(a.as_raw_fd(), 1) }, 0);
    a.write_all(b"left").unwrap(); b.write_all(b"right").unwrap();
    let mut r=[0;5]; a.read_exact(&mut r).unwrap(); assert_eq!(&r,b"right");
    b.read_exact(&mut r[..4]).unwrap(); assert_eq!(&r[..4],b"left");
    println!("ns1-b1: pair is bidirectional without a network grant -> OK");
    a.set_nonblocking(true).unwrap();
    assert_eq!(a.read(&mut r).unwrap_err().kind(), ErrorKind::WouldBlock);
    let mut alias=a.try_clone().unwrap();
    alias.set_nonblocking(false).unwrap();
    assert_eq!(unsafe { fcntl(a.as_raw_fd(), 3) } & 0x800, 0);
    assert_eq!(unsafe { fcntl(alias.as_raw_fd(), 1) } & 1, 1);
    println!("ns1-b1: O_NONBLOCK is shared, FD_CLOEXEC is per descriptor -> OK");
    let bytes:Vec<u8>=(0..9000).map(|i| (i%251) as u8).collect();
    b.write_all(&bytes).unwrap();
    let mut back=vec![0;bytes.len()];
    a.read_exact(&mut back[..1]).unwrap();
    let ep=unsafe { epoll_create1(0) }; assert!(ep>=0);
    let watch=Event{events:1,data:123};
    assert_eq!(unsafe { epoll_ctl(ep,1,a.as_raw_fd(),&watch) },0);
    let mut event=Event{events:0,data:0};
    assert_eq!(unsafe { epoll_wait(ep,&mut event,1,0) },1);
    let data=event.data; assert_eq!(data,123);
    a.read_exact(&mut back[1..]).unwrap(); assert_eq!(back,bytes);
    assert_eq!(unsafe { epoll_wait(ep,&mut event,1,0) },0);
    let writer=thread::spawn(move || {thread::sleep(Duration::from_millis(30)); b.write_all(b"wake").unwrap(); b});
    assert_eq!(unsafe { epoll_wait(ep,&mut event,1,1000) },1);
    a.read_exact(&mut r[..4]).unwrap(); assert_eq!(&r[..4],b"wake");
    let b=writer.join().unwrap();
    assert_eq!(unsafe { epoll_ctl(ep,2,a.as_raw_fd(),std::ptr::null()) },0);
    unsafe { close(ep); }
    drop(a); b.set_nonblocking(true).unwrap();
    let mut b=b; assert_eq!(b.read(&mut r).unwrap_err().kind(),ErrorKind::WouldBlock);
    alias.write_all(b"alias").unwrap(); b.read_exact(&mut r).unwrap(); assert_eq!(&r,b"alias");
    drop(alias); assert_eq!(b.read(&mut r).unwrap(),0);
    assert_eq!(b.write(b"closed").unwrap_err().kind(),ErrorKind::BrokenPipe);
    println!("ns1-b1: short reads, level readiness, timed wake, dup lifetime and EOF -> OK");
    let mut fds=[-1;2];
    assert_eq!(unsafe { socketpair(2,1,0,fds.as_mut_ptr()) },-1);
    assert_eq!(fds,[-1;2]);
    assert_eq!(unsafe { socketpair(1,2,0,fds.as_mut_ptr()) },-1);
    assert_eq!(unsafe { socketpair(1,1|0x800|0x80000,0,fds.as_mut_ptr()) },0);
    assert!(unsafe { fcntl(fds[0],3) } & 0x800 != 0);
    assert_eq!(unsafe { fcntl(fds[0],1) } & 1,1);
    unsafe { close(fds[0]); close(fds[1]); }
    for _ in 0..100 { let pair=UnixStream::pair().unwrap(); drop(pair); }
    println!("NS1-B1 SOCKETS OK");
}
'''

def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--sdk',type=Path,required=True)
    p.add_argument('--out',type=Path,required=True)
    a=p.parse_args(); sdk=a.sdk.resolve(); out=a.out.resolve()
    (out/'probe/src').mkdir(parents=True,exist_ok=False)
    (out/'probe/Cargo.toml').write_text('[package]\nname="socket-probe"\nversion="0.1.0"\nedition="2024"\n[workspace]\n')
    (out/'probe/src/main.rs').write_text(SOURCE)
    with (out/'build.log').open('w') as log:
        subprocess.run([str(sdk/'bin/nimbus-cargo'),'build','--release','--offline'],cwd=out/'probe',stdout=log,stderr=subprocess.STDOUT,check=True)
    elf=out/'probe/target/aarch64-unknown-kumo/release/socket-probe'
    with (out/'serial.log').open('w') as log:
        result=subprocess.run([str(sdk/'bin/nimbus-run'),'--timeout','180',str(elf)],stdout=log,stderr=subprocess.STDOUT)
    passed=result.returncode==0 and 'NS1-B1 SOCKETS OK' in (out/'serial.log').read_text()
    (out/'result.json').write_text(json.dumps({'status':result.returncode,'passed':passed})+'\n')
    if not passed: raise SystemExit(f'NS1-B1 SOCKETS FAIL: {out}')
    print('NS1-B1 SOCKETS OK')

if __name__=='__main__': main()
