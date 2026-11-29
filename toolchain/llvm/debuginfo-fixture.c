//J961_r27_001
// SH9-d9: a host-built AArch64 ELF with DWARF 5, read natively by DWARF, Symbolize and GSYM.
// The line numbers below are part of the proof (debuginfo-smoke.cpp checks them). — TEAL
static inline __attribute__((always_inline)) int kumo_twice(int value) {
    return value * 2; /* line 5: the inlined frame */
}

__attribute__((noinline)) int kumo_add(int left, int right) {
    return left + kumo_twice(right); /* line 9: the call site */
}

int kumo_global = 7;

void kumo_entry(void) {
    kumo_global = kumo_add(kumo_global, 3); /* line 15 */
    for (;;) {
    }
}
