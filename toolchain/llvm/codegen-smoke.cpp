//J964_r30_001
#include "codegen-fixtures.h"
#include "llvm/Support/FileSystem.h"
#include "llvm/Support/MemoryBuffer.h"
#include "llvm/Support/Program.h"
#include "llvm/Support/TargetSelect.h"
#include "llvm/Support/raw_ostream.h"
#include "llvm/Support/SourceMgr.h"
#include "llvm/IR/LLVMContext.h"
#include "llvm/IR/Module.h"
#include "llvm/IR/LegacyPassManager.h"
#include "llvm/IRReader/IRReader.h"
#include "llvm/Target/TargetMachine.h"
#include "llvm/MC/TargetRegistry.h"
#include <cstdlib>
#include <string>
#include <optional>
using namespace llvm;
namespace {
void record(const char* text) {
    outs() << text;
    outs().flush();
}

int fail(const std::string& why) {
    outs() << "SH9-d12: " << why << "\nSH9-d12 LLVM CodeGen FAILED\n";
    outs().flush();
    return 1;
}

std::string slurp(StringRef path) {
    ErrorOr<std::unique_ptr<MemoryBuffer>> buffer = MemoryBuffer::getFile(path);
    return buffer ? (*buffer)->getBuffer().str() : std::string("<missing>");
}

bool put(StringRef path, StringRef bytes) {
    std::error_code error;
    raw_fd_ostream out(path, error, sys::fs::OF_None);
    if (error) return false;
    out << bytes;
    out.close();
    return !out.has_error();
}

int run_tool(ArrayRef<StringRef> args, StringRef out, StringRef err, std::string& error) {
    const std::optional<StringRef> redirects[] = {StringRef("/SH9D12/IN.LL"), out, err};
    bool failed = false;
    const int code = sys::ExecuteAndWait(args[0], args, std::nullopt, redirects, 0, 0, &error, &failed);
    return failed ? -1000 : code;
}


StringRef bytes(const unsigned char *p, size_t n) { return StringRef(reinterpret_cast<const char *>(p), n); }
}
extern "C" int main(int, char**) {
    record("SH9-d12 LLVM CodeGen begin\n");
    InitializeAllTargets(); InitializeAllTargetMCs(); InitializeAllAsmPrinters(); InitializeAllAsmParsers();
    LLVMContext context; SMDiagnostic diagnostic;
    auto input = MemoryBuffer::getMemBufferCopy(bytes(Source1, sizeof Source1), "<stdin>");
    auto module = parseIR(input->getMemBufferRef(), diagnostic, context);
    std::string error;
    auto *target = TargetRegistry::lookupTarget("aarch64-unknown-none", error);
    if (!module || !target) return fail("IR reader/target registry " + error);
    TargetOptions options;
    std::unique_ptr<TargetMachine> machine(target->createTargetMachine(Triple("aarch64-unknown-none"), "generic", "", options, std::nullopt));
    if (!machine) return fail("TargetMachine");
    module->setDataLayout(machine->createDataLayout());
    SmallVector<char, 0> object; raw_svector_ostream output(object); legacy::PassManager passes;
    if (machine->addPassesToEmitFile(passes, output, nullptr, CodeGenFileType::ObjectFile)) return fail("object emission unavailable");
    passes.run(*module);
    if (object.size() < 4 || StringRef(object.data(), 4) != StringRef("\177ELF", 4)) return fail("in-process object");
    record("SH9-d12: native TargetMachine emits an AArch64 ELF object in process -> OK\n");
    if (setenv("KUMO_GRANT", "fs", 1) || sys::fs::exists("/SH9D12") || sys::fs::create_directory("/SH9D12")) return fail("grant/directory");
    for (unsigned fixture = 0; fixture != 2; ++fixture) {
        const StringRef source = fixture ? bytes(Source1, sizeof Source1) : bytes(Source0, sizeof Source0);
        if (!put("/SH9D12/IN.LL", source)) return fail("write input");
        const StringRef asmArgs[] = {"/LLC.ELF", "-mtriple=aarch64-unknown-none", "-filetype=asm", "-o", "/SH9D12/OUT.S", "-"};
        if (run_tool(asmArgs, "/SH9D12/STDOUT", "/SH9D12/STDERR", error) || slurp("/SH9D12/OUT.S") != (fixture ? bytes(Asm1,sizeof Asm1) : bytes(Asm0,sizeof Asm0))) return fail("llc asm " + slurp("/SH9D12/STDERR"));
        const StringRef objArgs[] = {"/LLC.ELF", "-mtriple=aarch64-unknown-none", "-filetype=obj", "-o", "/SH9D12/OUT.O", "-"};
        if (run_tool(objArgs, "/SH9D12/STDOUT", "/SH9D12/STDERR", error) || slurp("/SH9D12/OUT.O") != (fixture ? bytes(Obj1,sizeof Obj1) : bytes(Obj0,sizeof Obj0))) return fail("llc obj " + slurp("/SH9D12/STDERR"));
        const StringRef optArgs[] = {"/OPT.ELF", "-S", "-passes=default<O2>", "-o", "/SH9D12/OPT.LL", "-"};
        if (run_tool(optArgs, "/SH9D12/STDOUT", "/SH9D12/STDERR", error) || slurp("/SH9D12/OPT.LL") != (fixture ? bytes(Opt1,sizeof Opt1) : bytes(Opt0,sizeof Opt0))) return fail("opt IR " + slurp("/SH9D12/STDERR"));
        const StringRef mcArgs[] = {"/MC.ELF", "-triple=aarch64-unknown-none", "-filetype=obj", "/SH9D12/OUT.S", "-o", "/SH9D12/MC.O"};
        if (run_tool(mcArgs, "/SH9D12/STDOUT", "/SH9D12/STDERR", error) || slurp("/SH9D12/MC.O") != (fixture ? bytes(McObj1,sizeof McObj1) : bytes(McObj0,sizeof McObj0)) || (fixture && slurp("/SH9D12/MC.O") != slurp("/SH9D12/OUT.O"))) return fail("llvm-mc round trip " + slurp("/SH9D12/STDERR"));
    }
    record("SH9-d12: native llc assembly and objects match LLVM 22.1.8 for both fixtures -> OK\n");
    record("SH9-d12: native opt default<O2> IR matches LLVM 22.1.8 for both fixtures -> OK\n");
    record("SH9-d12: native llvm-mc matches host reassembly for both fixtures; the loop object also equals llc output -> OK\n");
    for (const char *name : {"IN.LL", "OUT.S", "OUT.O", "OPT.LL", "MC.O", "STDOUT", "STDERR"}) sys::fs::remove(std::string("/SH9D12/")+name);
    if (sys::fs::remove("/SH9D12")) return fail("cleanup");
    record("SH9-d12 LLVM CodeGen green\n");
    return 0;
}
