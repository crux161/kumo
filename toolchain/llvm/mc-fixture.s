// J963_r29_001 — SH9-d11: the native llvm-mc's input; the host's LLVM 22.1.8 llvm-mc assembles the
// same file (make-mc-fixtures.py), and the native object must match it byte for byte. — TEAL
        .text
        .globl  kumo_mc
        .p2align 2
        .type   kumo_mc,@function
kumo_mc:
        add     x0, x1, x2
        sub     w3, w4, #16
        ldr     x5, [x6, #8]
        str     w7, [sp, #-16]!
        movz    x8, #0x1234, lsl #16
        adrp    x9, kumo_data
        add     x9, x9, :lo12:kumo_data
        bl      external_function
        fadd    v0.4s, v1.4s, v2.4s
        mrs     x10, TPIDR_EL0
        cbz     x0, .Ldone
        nop
.Ldone:
        ret
        .size   kumo_mc, .-kumo_mc

        .data
        .globl  kumo_data
        .p2align 3
kumo_data:
        .quad   kumo_mc
