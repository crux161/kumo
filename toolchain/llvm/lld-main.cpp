//J965_r31_001
// ELF-only entry through LLD's public library API; vendor libraries stay pristine. — KESTREL
#include "lld/Common/Driver.h"
#include "lld/Common/ErrorHandler.h"
#include "llvm/ADT/SmallVector.h"
#include "llvm/Support/InitLLVM.h"
LLD_HAS_DRIVER(elf)
int main(int argc, char **argv) {
    llvm::InitLLVM init(argc, argv);
    llvm::SmallVector<const char *, 16> args(argv, argv + argc);
    args[0] = "ld.lld";
    auto result = lld::lldMain(args, llvm::outs(), llvm::errs(), {{lld::Gnu, &lld::elf::link}});
    if (!result.canRunAgain) lld::exitLld(result.retCode);
    return result.retCode;
}
