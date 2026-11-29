// J965_r31_001
.file "value.s"
.text
.globl answer
.type answer,@function
answer:
  adrp x1, value
  ldr x0, [x1, :lo12:value]
  ret
.size answer, .-answer
.data
.p2align 3
.globl value
value: .xword 42
.section .note.GNU-stack,"",@progbits
