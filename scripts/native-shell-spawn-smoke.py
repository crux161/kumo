#!/usr/bin/env python3
#J971_r37_005
"""NS1-b2: spawn attributes, masked delivery, and child-only working directories."""
import argparse
import json
from pathlib import Path
import subprocess

C_SOURCE = r'''#include <assert.h>
#include <errno.h>
#include <signal.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>
int posix_spawn_file_actions_addchdir_np(posix_spawn_file_actions_t *, const char *);
static volatile sig_atomic_t delivered;
static void handler(int sig) { delivered = sig; }
static void put(const char *path) { FILE *f=fopen(path,"w"); assert(f); fputs("ok",f); fclose(f); }
static void waitfile(const char *path) { for(int i=0;i<300;i++) { if(access(path,F_OK)==0) return; usleep(10000); } assert(!"timed out waiting for file"); }
int main(int argc,char **argv) {
    if(argc>1) {
        char cwd[256]; assert(getcwd(cwd,sizeof cwd)); assert(strcmp(cwd,"/b/sub")==0);
        sigset_t mask; assert(sigprocmask(SIG_SETMASK,NULL,&mask)==0);
        assert(sigismember(&mask,SIGUSR1)==1 && sigismember(&mask,SIGUSR2)==0);
        struct sigaction old; assert(sigaction(SIGUSR1,NULL,&old)==0 && old.sa_handler==SIG_DFL);
        assert(sigaction(SIGUSR2,NULL,&old)==0);
        assert(old.sa_handler==(strcmp(argv[1],"reset")==0 ? SIG_DFL : SIG_IGN));
        assert(signal(SIGUSR1,handler)!=SIG_ERR);
        put("ready"); waitfile("unblock");
        assert(delivered==0);
        sigemptyset(&mask); sigaddset(&mask,SIGUSR1);
        assert(sigprocmask(SIG_UNBLOCK,&mask,NULL)==0);
        for(int i=0;i<100 && delivered==0;i++) usleep(10000);
        assert(delivered==SIGUSR1); put("delivered");
        printf("ns1-b2: cwd, mask/default state, pending signal delivered after unblock -> OK\n");
        return 37;
    }
    assert(mkdir("/b",0755)==0); assert(mkdir("/b/sub",0755)==0); assert(chdir("/b")==0);
    assert(signal(SIGUSR1,handler)!=SIG_ERR); assert(signal(SIGUSR2,SIG_IGN)!=SIG_ERR);
    sigset_t parentmask; sigemptyset(&parentmask); sigaddset(&parentmask,SIGUSR2);
    assert(sigprocmask(SIG_SETMASK,&parentmask,NULL)==0);
    for(int reset=0;reset<2;reset++) {
        unlink("/b/sub/ready"); unlink("/b/sub/unblock"); unlink("/b/sub/delivered");
        posix_spawnattr_t attr; assert(posix_spawnattr_init(&attr)==0);
        sigset_t mask,defaults; sigemptyset(&mask); sigaddset(&mask,SIGUSR1); sigemptyset(&defaults); sigaddset(&defaults,SIGUSR2);
        assert(posix_spawnattr_setsigmask(&attr,&mask)==0);
        assert(posix_spawnattr_setsigdefault(&attr,&defaults)==0);
        assert(POSIX_SPAWN_SETSIGMASK==8 && POSIX_SPAWN_SETSIGDEF==4 && POSIX_SPAWN_SETPGROUP==2);
        assert(posix_spawnattr_setflags(&attr,POSIX_SPAWN_SETSIGMASK|POSIX_SPAWN_SETPGROUP|(reset?POSIX_SPAWN_SETSIGDEF:0))==0);
        assert(posix_spawnattr_setpgroup(&attr,999)==0);
        posix_spawn_file_actions_t actions; assert(posix_spawn_file_actions_init(&actions)==0);
        assert(posix_spawn_file_actions_addchdir_np(&actions,"sub")==0);
        char *args[]={"/SMOKE.ELF",reset?"reset":"inherit",NULL}; char *env[]={"KUMO_GRANT=fs",NULL}; pid_t pid;
        assert(posix_spawn(&pid,"/SMOKE.ELF",&actions,&attr,args,env)==0);
        posix_spawn_file_actions_destroy(&actions); posix_spawnattr_destroy(&attr);
        char cwd[256]; assert(getcwd(cwd,sizeof cwd) && strcmp(cwd,"/b")==0);
        sigset_t now; assert(sigprocmask(SIG_SETMASK,NULL,&now)==0 && sigismember(&now,SIGUSR2)==1);
        waitfile("/b/sub/ready"); assert(kill(pid,SIGUSR1)==0); usleep(50000);
        assert(access("/b/sub/delivered",F_OK)==-1);
        put("/b/sub/unblock"); int status=0; assert(waitpid(pid,&status,0)==pid && WIFEXITED(status) && WEXITSTATUS(status)==37);
    }
    posix_spawn_file_actions_t bad; posix_spawn_file_actions_init(&bad); posix_spawn_file_actions_addchdir_np(&bad,"missing");
    char *args[]={"/SMOKE.ELF",NULL}; pid_t unused=0;
    assert(posix_spawn(&unused,"/SMOKE.ELF",&bad,NULL,args,NULL)==ENOENT);
    posix_spawn_file_actions_destroy(&bad);
    puts("NS1-B2 SPAWN ATTRS OK"); return 0;
}
'''
RUST_SOURCE = r'''use std::{env,fs,path::Path,process::Command};
fn main() {
    if env::args().nth(1).as_deref()==Some("child") {
        assert_eq!(env::current_dir().unwrap(),Path::new("/rust/sub"));
        assert_eq!(fs::read("value").unwrap(),b"child-cwd"); std::process::exit(39);
    }
    fs::create_dir_all("/rust/sub").unwrap(); fs::write("/rust/sub/value",b"child-cwd").unwrap();
    env::set_current_dir("/rust").unwrap();
    let status=Command::new("/SMOKE.ELF").arg("child").current_dir("sub").status().unwrap();
    assert_eq!(status.code(),Some(39)); assert_eq!(env::current_dir().unwrap(),Path::new("/rust"));
    println!("NS1-B2 RUST COMMAND CWD OK");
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
    for name,elf,marker in [('c',out/'c-probe','NS1-B2 SPAWN ATTRS OK'),('rust',crate/'target/aarch64-unknown-kumo/release/spawn-cwd','NS1-B2 RUST COMMAND CWD OK')]:
        with (out/f'{name}-serial.log').open('w') as log:
            r=subprocess.run([str(sdk/'bin/nimbus-run'),'--fs','--timeout','180',str(elf)],stdout=log,stderr=subprocess.STDOUT)
        results[name]={'status':r.returncode,'passed':r.returncode==0 and marker in (out/f'{name}-serial.log').read_text()}
    (out/'result.json').write_text(json.dumps(results,indent=2)+'\n')
    if not all(r['passed'] for r in results.values()):raise SystemExit(f'NS1-B2 FAIL: {out}')
    print('NS1-B2 SPAWN ATTRS AND COMMAND CWD OK')
if __name__=='__main__':main()
