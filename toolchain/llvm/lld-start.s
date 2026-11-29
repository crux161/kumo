// J965_r31_001
.file "start.s"
.text
.globl _start
.type _start,@function
_start:
  bl answer
  mov x8, #21
  svc #0
  b .
.size _start, .-_start
.section .note.GNU-stack,"",@progbits
