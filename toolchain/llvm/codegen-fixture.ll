; J964_r30_001
source_filename = "codegen-fixture.ll"
target triple = "aarch64-unknown-none"

declare i64 @callee(i64)
define i64 @loop_and_call(ptr %a, i64 %n) {
entry:
  %empty = icmp eq i64 %n, 0
  br i1 %empty, label %exit, label %loop
loop:
  %i = phi i64 [0, %entry], [%next, %loop]
  %sum = phi i64 [0, %entry], [%added, %loop]
  %p = getelementptr i64, ptr %a, i64 %i
  %v = load i64, ptr %p, align 8
  %c = call i64 @callee(i64 %v)
  %added = add i64 %sum, %c
  %next = add nuw i64 %i, 1
  %done = icmp eq i64 %next, %n
  br i1 %done, label %exit, label %loop
exit:
  %result = phi i64 [0, %entry], [%added, %loop]
  ret i64 %result
}
