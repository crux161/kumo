//J968_r34_005
// Build glue.rs once as a native object. Only core and ABI constants are dependencies:
// consumers need neither kumo-rt nor a second allocator. The syscall veneer matches
// kumo-rt's register/memory/SIMD contract and uses kumo-abi's numbers, never copied literals.
#![no_std]

mod kumo_rt {
    use kumo_abi::{Handle, Syscall};

    fn syscall(number: Syscall, a0: u64, a1: u64, a2: u64, a3: u64) -> u64 {
        let result;
        unsafe {
            core::arch::asm!(
                "svc #0",
                in("x8") number as u64,
                inlateout("x0") a0 => result,
                in("x1") a1, in("x2") a2, in("x3") a3,
                clobber_abi("C"),
                options(nostack),
            );
        }
        result
    }

    pub fn log_write(level: u8, bytes: &[u8]) -> u64 {
        syscall(
            Syscall::LogWrite,
            level as u64,
            bytes.as_ptr() as u64,
            bytes.len().min(256) as u64,
            0,
        )
    }

    pub fn vmo_read(handle: Handle, offset: u64, buffer: *mut u8, length: usize) -> u64 {
        syscall(
            Syscall::VmoRead,
            handle.0 as u64,
            offset,
            buffer as u64,
            length as u64,
        )
    }

    pub fn handle_close(handle: Handle) -> u64 {
        syscall(Syscall::HandleClose, handle.0 as u64, 0, 0, 0)
    }
}

include!("glue.rs");
