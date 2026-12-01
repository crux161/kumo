#!/usr/bin/env python3
#J971_r37_006
#J971_r37_008
"""NS1-b3: wait-any, packed startup capacity and a measured twelve-child workload."""
import argparse
import json
from pathlib import Path
import subprocess

C_SOURCE = r'''#include <assert.h>
#include <errno.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>
static void put(const char *path){FILE*f=fopen(path,"w");assert(f);fclose(f);}
static void waitfile(const char *path){for(int i=0;i<1000;i++){if(access(path,F_OK)==0)return;usleep(10000);}assert(!"file timeout");}
static pid_t spawn(char *mode,char *arg){char*args[]={"/SMOKE.ELF",mode,arg,NULL};char*env[]={"KUMO_GRANT=fs",NULL};pid_t pid;assert(posix_spawn(&pid,"/SMOKE.ELF",NULL,NULL,args,env)==0);return pid;}
int main(int argc,char**argv){
 if(argc>1 && strcmp(argv[1],"large")==0){assert(argc==66);for(int i=2;i<argc;i++)assert(strlen(argv[i])==100 && argv[i][99]=='z');for(int i=0;i<64;i++){char key[16];snprintf(key,sizeof key,"E%d",i);assert(getenv(key)&&strlen(getenv(key))==100);}return 43;}
 if(argc>1){waitfile(argv[2]);return 40;}
 mkdir("/cap",0755);
 pid_t a=spawn("gate","/cap/a"),b=spawn("gate","/cap/b");int status;
 assert(waitpid(-1,&status,WNOHANG)==0);put("/cap/b");assert(waitpid(-1,&status,0)==b && WEXITSTATUS(status)==40);
 put("/cap/a");assert(waitpid(-1,&status,0)==a && WEXITSTATUS(status)==40);assert(waitpid(-1,&status,WNOHANG)==-1 && errno==ECHILD);
 puts("ns1-b3: wait-any reaps second child first, WNOHANG and ECHILD -> OK");
 char value[101];memset(value,'z',100);value[100]=0;char entries[64][116];char*env[66];char*args[67];
 args[0]="/SMOKE.ELF";args[1]="large";for(int i=0;i<64;i++){args[i+2]=value;snprintf(entries[i],sizeof entries[i],"E%d=%s",i,value);env[i]=entries[i];}args[66]=NULL;env[64]="KUMO_GRANT=fs";env[65]=NULL;
 pid_t large;assert(posix_spawn(&large,"/SMOKE.ELF",NULL,NULL,args,env)==0);assert(waitpid(large,&status,0)==large && WEXITSTATUS(status)==43);
 puts("ns1-b3: C receives 66 args and 65 env entries beyond one page -> OK");
 char*huge=malloc(17000);assert(huge);memset(huge,'x',16999);huge[16999]=0;char*bad[]={"/SMOKE.ELF",huge,NULL};
 assert(posix_spawn(&large,"/SMOKE.ELF",NULL,NULL,bad,env)==E2BIG);free(huge);
 pid_t children[12];for(int i=0;i<12;i++)children[i]=spawn("gate","/cap/all");put("/cap/all");
 for(int i=0;i<12;i++){pid_t pid=waitpid(-1,&status,0);assert(pid>0 && WEXITSTATUS(status)==40);int found=0;for(int j=0;j<12;j++)if(children[j]==pid){children[j]=0;found=1;}assert(found);}
 assert(waitpid(-1,&status,0)==-1 && errno==ECHILD);
 assert(setenv("PATH","/",1)==0);char*searchargs[]={"SMOKE.ELF","gate","/cap/all",NULL};char*searchenv[]={"KUMO_GRANT=fs",NULL};
 assert(posix_spawnp(&large,"SMOKE.ELF",NULL,NULL,searchargs,searchenv)==0);assert(waitpid(large,&status,0)==large && WEXITSTATUS(status)==40);
 puts("ns1-b3: posix_spawnp searches the parent PATH and launches the child -> OK");
 puts("ns1-b3: 12 simultaneous children reaped exactly once -> OK");puts("NS1-B3 CAPACITY OK");return 0;
}
'''
RUST_SOURCE = r'''use std::{env,process::Command};
fn main(){
 if env::args().nth(1).as_deref()==Some("large") { let args:Vec<_>=env::args().collect();assert_eq!(args.len(),66);assert!(args[2..].iter().all(|a|a.len()==100));for i in 0..64{assert_eq!(env::var(format!("E{i}")).unwrap().len(),100);}std::process::exit(44); }
 let mut c=Command::new("/SMOKE.ELF");c.arg("large");for i in 0..64{c.arg("z".repeat(100));c.env(format!("E{i}"),"v".repeat(100));}assert_eq!(c.status().unwrap().code(),Some(44));println!("NS1-B3 RUST CAPACITY OK");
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
    for name,elf,marker in [('c',out/'c-probe','NS1-B3 CAPACITY OK'),('rust',crate/'target/aarch64-unknown-kumo/release/spawn-cwd','NS1-B3 RUST CAPACITY OK')]:
        with (out/f'{name}-serial.log').open('w') as log:
            r=subprocess.run([str(sdk/'bin/nimbus-run'),'--fs','--timeout','180',str(elf)],stdout=log,stderr=subprocess.STDOUT)
        results[name]={'status':r.returncode,'passed':r.returncode==0 and marker in (out/f'{name}-serial.log').read_text()}
    (out/'result.json').write_text(json.dumps(results,indent=2)+'\n')
    if not all(r['passed'] for r in results.values()):raise SystemExit(f'NS1-B3 FAIL: {out}')
    print('NS1-B3 STARTUP CAPACITY AND WAIT-ANY OK')
if __name__=='__main__':main()
