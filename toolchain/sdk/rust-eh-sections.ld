/* J971_r37_009 */
/* Rust's rodata is part of :text. A separate :rodata load here would overlap
 * the base script's load range and the native loader rejects it. — KESTREL */
SECTIONS
{
    .eh_frame : ALIGN(8) { KEEP(*(.eh_frame)) } :text
    .eh_frame_hdr : ALIGN(8) { KEEP(*(.eh_frame_hdr)) } :text
    .gcc_except_table : ALIGN(8) { *(.gcc_except_table .gcc_except_table.*) } :text
}
INSERT BEFORE .rodata;
__eh_frame_start = ADDR(.eh_frame);
__eh_frame_end = ADDR(.eh_frame) + SIZEOF(.eh_frame);
__eh_frame_hdr_start = ADDR(.eh_frame_hdr);
__eh_frame_hdr_end = ADDR(.eh_frame_hdr) + SIZEOF(.eh_frame_hdr);
