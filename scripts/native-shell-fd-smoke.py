#!/usr/bin/env python3
#J971_r37_007
#J971_r37_008
"""NS1-b4: arbitrary descriptor actions, inherited channels, file aliases and ordered redirects."""
import argparse
import json
from pathlib import Path
import subprocess

C_SOURCE = r'''#include <assert.h>
#include <errno.h>
#include <fcntl.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>
int main(int argc,char**argv){
 if(argc>1){
  if(strcmp(argv[1],"file")==0){char b[3]={0};assert(read(9,b,2)==2 && strcmp(b,"bc")==0);assert(read(10,b,1)==1 && b[0]=='d');assert(fcntl(11,F_GETFD)==-1 && errno==EBADF);assert(write(13,"one",3)==3);assert(write(1,"two",3)==3);return 46;}
  if(strcmp(argv[1],"pipe")==0){assert(write(12,"fd-twelve",9)==9);return 47;}
  if(strcmp(argv[1],"seq")==0){assert(write(1,"old",3)==3);assert(write(9,"new",3)==3);return 48;}
  if(strcmp(argv[1],"stdio-hidden")==0){assert(write(1,"leaked",6)==-1 && errno==EBADF);return 50;}
  if(strcmp(argv[1],"stdio-dup")==0){assert(write(1,"leaked",6)==-1 && errno==EBADF);assert(write(12,"kept",4)==4);return 51;}
 }
 mkdir("/fd",0755);int input=open("/fd/in",O_CREAT|O_RDWR|O_TRUNC|O_CLOEXEC,0644);assert(input>=0);assert(write(input,"aabcdef",7)==7);assert(lseek(input,2,SEEK_SET)==2);
 int hidden=open("/dev/null",O_RDONLY|O_CLOEXEC);assert(hidden>=0);assert(dup2(hidden,11)==11);assert(fcntl(11,F_SETFD,FD_CLOEXEC)==0);close(hidden);
 posix_spawn_file_actions_t a;posix_spawn_file_actions_init(&a);
 assert(posix_spawn_file_actions_adddup2(&a,input,9)==0);assert(posix_spawn_file_actions_adddup2(&a,9,10)==0);assert(posix_spawn_file_actions_addclose(&a,input)==0);
 assert(posix_spawn_file_actions_addopen(&a,13,"/fd/out",O_WRONLY|O_CREAT|O_TRUNC,0644)==0);assert(posix_spawn_file_actions_adddup2(&a,13,1)==0);
 char*env[]={"KUMO_GRANT=fs",NULL};char*args[]={"/SMOKE.ELF","file",NULL};pid_t pid;int status;
 assert(posix_spawn(&pid,"/SMOKE.ELF",&a,NULL,args,env)==0);posix_spawn_file_actions_destroy(&a);assert(waitpid(pid,&status,0)==pid && WIFEXITED(status) && WEXITSTATUS(status)==46);
 char buf[32]={0};int fd=open("/fd/out",O_RDONLY);assert(fd>=0 && read(fd,buf,6)==6 && strcmp(buf,"onetwo")==0);close(fd);close(input);close(11);
 puts("ns1-b4: inherited file offset, arbitrary dup/open, alias offsets and CLOEXEC -> OK");
 int pipes[2];assert(pipe2(pipes,O_CLOEXEC)==0);posix_spawn_file_actions_init(&a);posix_spawn_file_actions_adddup2(&a,pipes[1],12);posix_spawn_file_actions_addclose(&a,pipes[1]);posix_spawn_file_actions_addclose(&a,pipes[0]);args[1]="pipe";
 assert(posix_spawn(&pid,"/SMOKE.ELF",&a,NULL,args,env)==0);posix_spawn_file_actions_destroy(&a);close(pipes[1]);memset(buf,0,sizeof buf);assert(read(pipes[0],buf,9)==9 && strcmp(buf,"fd-twelve")==0);assert(read(pipes[0],buf,1)==0);close(pipes[0]);assert(waitpid(pid,&status,0)==pid && WEXITSTATUS(status)==47);
 puts("ns1-b4: CLOEXEC pipe action survives as fd 12 and closes to EOF -> OK");
 posix_spawn_file_actions_init(&a);posix_spawn_file_actions_addopen(&a,9,"/fd/old",O_WRONLY|O_CREAT|O_TRUNC,0644);posix_spawn_file_actions_adddup2(&a,9,1);posix_spawn_file_actions_addopen(&a,9,"/fd/new",O_WRONLY|O_CREAT|O_TRUNC,0644);args[1]="seq";
 assert(posix_spawn(&pid,"/SMOKE.ELF",&a,NULL,args,env)==0);posix_spawn_file_actions_destroy(&a);assert(waitpid(pid,&status,0)==pid && WEXITSTATUS(status)==48);
 fd=open("/fd/old",O_RDONLY);memset(buf,0,sizeof buf);assert(read(fd,buf,3)==3 && strcmp(buf,"old")==0);close(fd);fd=open("/fd/new",O_RDONLY);memset(buf,0,sizeof buf);assert(read(fd,buf,3)==3 && strcmp(buf,"new")==0);close(fd);
 puts("ns1-b4: channel-to-file and repeated open/dup actions preserve order -> OK");
 posix_spawn_file_actions_init(&a);posix_spawn_file_actions_adddup2(&a,63,9);assert(posix_spawn(&pid,"/SMOKE.ELF",&a,NULL,args,env)==EBADF);posix_spawn_file_actions_destroy(&a);
 int saved=fcntl(1,F_DUPFD_CLOEXEC,15);assert(saved>=15);assert(pipe2(pipes,O_CLOEXEC)==0);assert(dup2(pipes[1],1)==1);assert(fcntl(1,F_SETFD,FD_CLOEXEC)==0);close(pipes[1]);args[1]="stdio-hidden";
 assert(posix_spawn(&pid,"/SMOKE.ELF",NULL,NULL,args,env)==0);assert(waitpid(pid,&status,0)==pid && WEXITSTATUS(status)==50);
 posix_spawn_file_actions_init(&a);posix_spawn_file_actions_adddup2(&a,1,12);args[1]="stdio-dup";assert(posix_spawn(&pid,"/SMOKE.ELF",&a,NULL,args,env)==0);posix_spawn_file_actions_destroy(&a);assert(waitpid(pid,&status,0)==pid && WEXITSTATUS(status)==51);
 assert(dup2(saved,1)==1);close(saved);memset(buf,0,sizeof buf);assert(read(pipes[0],buf,sizeof buf)==4 && strcmp(buf,"kept")==0);assert(read(pipes[0],buf,1)==0);close(pipes[0]);
 puts("ns1-b4: CLOEXEC stdio is hidden unless an explicit dup action retains it -> OK");
 puts("NS1-B4 FD ACTIONS OK");return 0;
}
'''
RUST_SOURCE = r'''use std::{env,process::{Command,Stdio}};
fn main(){
 if env::args().nth(1).as_deref()==Some("child") { println!("stdout-pipe");eprintln!("stderr-pipe");std::process::exit(49); }
 let out=Command::new("/SMOKE.ELF").arg("child").stdin(Stdio::null()).output().unwrap();
 assert_eq!(out.status.code(),Some(49));assert_eq!(out.stdout,b"stdout-pipe\n");assert_eq!(out.stderr,b"stderr-pipe\n");println!("NS1-B4 RUST PIPES OK");
}
'''
def main():
    p=argparse.ArgumentParser(description=__doc__); p.add_argument('--sdk',type=Path,required=True);p.add_argument('--out',type=Path,required=True)
    a=p.parse_args(); sdk=a.sdk.resolve(); out=a.out.resolve();out.mkdir(parents=True,exist_ok=False)
    c=out/'probe.c';c.write_text(C_SOURCE)
    with (out/'c-build.log').open('w') as log:
        subprocess.run([str(sdk/'bin/nimbus-cc'),str(c),'-o',str(out/'c-probe')],stdout=log,stderr=subprocess.STDOUT,check=True)
    crate=out/'rust';(crate/'src').mkdir(parents=True)
    (crate/'Cargo.toml').write_text('[package]\nname="spawn-cwd"\nversion="0.1.0"\nedition="2024"\n[workspace]\n');(crate/'src/main.rs').write_text(RUST_SOURCE)
    with (out/'rust-build.log').open('w') as log:
        subprocess.run([str(sdk/'bin/nimbus-cargo'),'build','--release','--offline'],cwd=crate,stdout=log,stderr=subprocess.STDOUT,check=True)
    results={}
    for name,elf,marker in [('c',out/'c-probe','NS1-B4 FD ACTIONS OK'),('rust',crate/'target/aarch64-unknown-kumo/release/spawn-cwd','NS1-B4 RUST PIPES OK')]:
        with (out/f'{name}-serial.log').open('w') as log:
            r=subprocess.run([str(sdk/'bin/nimbus-run'),'--fs','--timeout','180',str(elf)],stdout=log,stderr=subprocess.STDOUT)
        results[name]={'status':r.returncode,'passed':r.returncode==0 and marker in (out/f'{name}-serial.log').read_text()}
    (out/'result.json').write_text(json.dumps(results,indent=2)+'\n')
    if not all(r['passed'] for r in results.values()):raise SystemExit(f'NS1-B4 FAIL: {out}')
    print('NS1-B4 FD ACTIONS AND RUST PIPES OK')
if __name__=='__main__':main()
