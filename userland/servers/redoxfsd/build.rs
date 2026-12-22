//j928
//J987_r54_001
// RedoxFS keeps whole 4 KiB blocks (headers, tree and directory blocks) in locals, several
// deep in one transaction; the loader's 16 KiB default stack is too small. Ask lld for a
// 256 KiB PT_GNU_STACK, on the bare-metal image only (Darwin host tests link Mach-O). — TEAL
//
// AMD64 programs are fixed-address images, and the others link with `kumo-user-x86.ld`. That
// script names its own program headers, so lld would leave out PT_GNU_STACK and its size. Here
// lld's default layout is used instead, at the same base (`USER_WINDOW_BASE`).
use std::env;

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("none") {
        return;
    }
    println!("cargo:rustc-link-arg-bin=redoxfsd=-zstack-size=262144");
    if env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86_64") {
        for arg in ["-no-pie", "--image-base=0x8000000000", "-znorelro"] {
            println!("cargo:rustc-link-arg-bin=redoxfsd={arg}");
        }
    }
}
