#include "answer.h"
#include <stdio.h>

int main(void) {
    int value = answer();
    printf("build-c: two-file library = %d -> %s\n", value, value == 42 ? "OK" : "FAIL");
    return value == 42 ? 0 : 1;
}
