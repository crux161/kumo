//J962_r28_001
// SH9-d10: LLVM's BitWriter and Analysis libraries running natively on KUMO, and the upstream
// llvm-as and llvm-dis tools built natively and run as granted children: textual IR -> bitcode ->
// textual IR entirely on KUMO. The host input is SH9-d7's ir-fixture.ll and the bitcode the host's
// LLVM 22.1.8 llvm-as made from it, so native output can be compared byte for byte. Files live on
// the proof's RAM FAT volume and are removed at the end. — TEAL
#include "ir-fixtures.h"

#include "llvm/ADT/SmallString.h"
#include "llvm/ADT/StringRef.h"
#include "llvm/Analysis/AssumptionCache.h"
#include "llvm/Analysis/LoopInfo.h"
#include "llvm/Analysis/ScalarEvolution.h"
#include "llvm/Analysis/TargetLibraryInfo.h"
#include "llvm/AsmParser/Parser.h"
#include "llvm/Bitcode/BitcodeReader.h"
#include "llvm/Bitcode/BitcodeWriter.h"
#include "llvm/IR/Dominators.h"
#include "llvm/IR/LLVMContext.h"
#include "llvm/IR/Module.h"
#include "llvm/IR/Verifier.h"
#include "llvm/Support/FileSystem.h"
#include "llvm/Support/MemoryBuffer.h"
#include "llvm/Support/Program.h"
#include "llvm/Support/SourceMgr.h"
#include "llvm/Support/raw_ostream.h"
#include "llvm/TargetParser/Triple.h"

#include <cstdlib>
#include <memory>
#include <optional>
#include <string>

using namespace llvm;

namespace {

const StringRef FIXTURE_TEXT(reinterpret_cast<const char*>(FixtureIR), sizeof FixtureIR - 1);
const StringRef FIXTURE_BITCODE(reinterpret_cast<const char*>(FixtureBitcode), sizeof FixtureBitcode);

const char* const LOOP_IR = R"(
target triple = "aarch64-unknown-kumo"
define i32 @sum(ptr %p) {
entry:
  br label %loop
loop:
  %i = phi i32 [ 0, %entry ], [ %next, %loop ]
  %acc = phi i32 [ 0, %entry ], [ %add, %loop ]
  %slot = getelementptr inbounds i32, ptr %p, i32 %i
  %value = load i32, ptr %slot
  %add = add i32 %acc, %value
  %next = add nuw nsw i32 %i, 1
  %done = icmp eq i32 %next, 16
  br i1 %done, label %exit, label %loop
exit:
  ret i32 %add
}
)";

// One record, one write. outs() buffers st_blksize (512) bytes, so unflushed records cross a buffer
// boundary at a fixed byte; on OPI5 a kernel display line twice landed between the two halves of
// such a record on the shared console. Each record is flushed whole instead. — TEAL
void record(const char* text) {
    outs() << text;
    outs().flush();
}

int fail(const std::string& why) {
    outs() << "SH9-d10: " << why << "\nSH9-d10 LLVM BitWriter FAILED\n";
    outs().flush();
    return 1;
}

std::string printed(Module& module) {
    module.setModuleIdentifier("sh9-d10");
    std::string text;
    raw_string_ostream stream(text);
    module.print(stream, nullptr);
    return text;
}

// The first line where two printed modules differ, for a useful failure record.
std::string first_difference(const std::string& left, const std::string& right) {
    SmallVector<StringRef, 64> a, b;
    StringRef(left).split(a, '\n');
    StringRef(right).split(b, '\n');
    for (size_t i = 0; i < std::max(a.size(), b.size()); ++i) {
        StringRef x = i < a.size() ? a[i] : "<end>", y = i < b.size() ? b[i] : "<end>";
        if (x != y) return "line " + std::to_string(i + 1) + ": [" + x.str() + "] vs [" + y.str() + "]";
    }
    return "no difference";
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

// Run a native tool from the volume as a granted child (KUMO_GRANT=fs is in our environment),
// with stdin from /dev/null and stdout/stderr redirected to files.
int run_tool(StringRef tool, ArrayRef<StringRef> args, StringRef out, StringRef err, std::string& error) {
    const std::optional<StringRef> redirects[] = {StringRef(""), out, err};
    bool failed = false;
    const int code = sys::ExecuteAndWait(tool, args, std::nullopt, redirects, 0, 0, &error, &failed);
    return failed ? -1000 : code;
}

}  // namespace

extern "C" int main(int argc, char** argv) {
    outs() << "SH9-d10 LLVM BitWriter begin\n";
    outs().flush();
    LLVMContext context;

    // 1. In-process: parse the fixture and write it as llvm-as does (use-list order preserved).
    SmallString<0> written;
    std::unique_ptr<Module> source;
    {
        SMDiagnostic diagnostic;
        source = parseAssemblyString(FIXTURE_TEXT, diagnostic, context);
        if (!source || verifyModule(*source, &errs())) return fail("parse or verify the fixture IR");
        raw_svector_ostream stream(written);
        WriteBitcodeToFile(*source, stream, /*ShouldPreserveUseListOrder=*/true);
        SmallString<0> again;
        raw_svector_ostream again_stream(again);
        WriteBitcodeToFile(*source, again_stream, true);
        if (written.str() != again.str()) return fail("two writes of one module differ");
        if (written.str() != FIXTURE_BITCODE)
            return fail("native bitcode differs from host llvm-as (" + std::to_string(written.size()) + " vs " +
                        std::to_string(FIXTURE_BITCODE.size()) + " bytes)");
    }
    record("SH9-d10: in-process bitcode is deterministic and byte-identical to host LLVM 22.1.8 llvm-as -> OK\n");

    // 2. Read the native bitcode back. The reader upgrades an AArch64 datalayout (AutoUpgrade adds
    //    the p270-p272 address spaces, as host llvm-as | llvm-dis does), so the expectation is the
    //    module the reader makes from the host's bitcode.
    std::string expected;
    {
        Expected<std::unique_ptr<Module>> host = parseBitcodeFile(MemoryBufferRef(FIXTURE_BITCODE, "host.bc"), context);
        Expected<std::unique_ptr<Module>> read =
            parseBitcodeFile(MemoryBufferRef(written.str(), "native.bc"), context);
        if (!host || !read) return fail("read bitcode");
        expected = printed(**host);
        const std::string back = printed(**read);
        if (back != expected) return fail("native bitcode reads differently from host bitcode: " + first_difference(expected, back));
        if (StringRef(expected).find("-p270:32:32-p271:32:32-p272:64:64-") == StringRef::npos)
            return fail("the reader did not apply the upstream AArch64 datalayout upgrade");
        Expected<std::unique_ptr<Module>> twice = parseBitcodeFile(MemoryBufferRef(written.str(), "native.bc"), context);
        SmallString<0> rewritten;
        raw_svector_ostream rewrite(rewritten);
        if (!twice) return fail("reread");
        WriteBitcodeToFile(**twice, rewrite, true);
        Expected<std::unique_ptr<Module>> third = parseBitcodeFile(MemoryBufferRef(rewritten.str(), "again.bc"), context);
        if (!third || printed(**third) != expected) return fail("write -> read -> write -> read is not stable");
    }
    record("SH9-d10: native bitcode reads back exactly as host bitcode does, and rewrites stably -> OK\n");

    // 3. A multi-module bitcode file through BitcodeWriter, listed by the reader.
    {
        SMDiagnostic diagnostic;
        std::unique_ptr<Module> loop = parseAssemblyString(LOOP_IR, diagnostic, context);
        if (!loop || verifyModule(*loop, &errs())) return fail("parse the loop module");
        loop->setModuleIdentifier("loop");
        SmallVector<char, 0> buffer;
        {
            BitcodeWriter writer(buffer);
            writer.writeModule(*source);
            writer.writeModule(*loop);
            writer.writeSymtab();
            writer.writeStrtab();
        }
        Expected<std::vector<BitcodeModule>> modules =
            getBitcodeModuleList(MemoryBufferRef(StringRef(buffer.data(), buffer.size()), "two.bc"));
        if (!modules || modules->size() != 2) return fail("two-module bitcode list");
        Expected<std::unique_ptr<Module>> second = (*modules)[1].parseModule(context);
        if (!second || !(*second)->getFunction("sum")) return fail("second module");
    }
    record("SH9-d10: a two-module bitcode file with symbol and string tables lists both modules -> OK\n");

    // 4. Analysis: dominators, loops and SCEV's trip count; library functions for KUMO's triple.
    {
        SMDiagnostic diagnostic;
        std::unique_ptr<Module> loop = parseAssemblyString(LOOP_IR, diagnostic, context);
        Function* sum = loop ? loop->getFunction("sum") : nullptr;
        if (!sum) return fail("loop function");
        DominatorTree dominators(*sum);
        LoopInfo loops(dominators);
        TargetLibraryInfoImpl library_impl(loop->getTargetTriple());
        TargetLibraryInfo library(library_impl);
        AssumptionCache assumptions(*sum);
        ScalarEvolution evolution(*sum, library, assumptions, dominators, loops);
        if (loops.getTopLevelLoops().size() != 1) return fail("LoopInfo");
        Loop* only = loops.getTopLevelLoops()[0];
        if (evolution.getSmallConstantTripCount(only) != 16) return fail("SCEV trip count");
        LibFunc func;
        if (!library.getLibFunc("memcpy", func) || func != LibFunc_memcpy || !library.has(func))
            return fail("TargetLibraryInfo memcpy");
        if (library.getLibFunc("kumo_not_a_libcall", func)) return fail("TargetLibraryInfo unknown name");
    }
    record("SH9-d10: LoopInfo, ScalarEvolution trip count 16 and TargetLibraryInfo for aarch64-unknown-kumo -> OK\n");

    // 5. The native tools: llvm-as then llvm-dis, as granted children working on the volume.
    if (setenv("KUMO_GRANT", "fs", 1) != 0) return fail("grant opt-in");
    if (sys::fs::exists("/SH9D10")) return fail("/SH9D10 left over");
    if (sys::fs::create_directory("/SH9D10") || !put("/SH9D10/IN.LL", FIXTURE_TEXT)) return fail("stage IN.LL");
    {
        std::string error;
        const StringRef assemble[] = {"/AS.ELF", "/SH9D10/IN.LL", "-o", "/SH9D10/OUT.BC"};
        if (int code = run_tool("/AS.ELF", assemble, "/SH9D10/AS.OUT", "/SH9D10/AS.ERR", error); code != 0)
            return fail("llvm-as exit " + std::to_string(code) + " " + error + " " + slurp("/SH9D10/AS.ERR"));
        if (slurp("/SH9D10/OUT.BC") != FIXTURE_BITCODE) return fail("native llvm-as output differs from host llvm-as");
        const StringRef disassemble[] = {"/DIS.ELF", "/SH9D10/OUT.BC", "-o", "/SH9D10/BACK.LL"};
        if (int code = run_tool("/DIS.ELF", disassemble, "/SH9D10/DIS.OUT", "/SH9D10/DIS.ERR", error); code != 0)
            return fail("llvm-dis exit " + std::to_string(code) + " " + error);
        SMDiagnostic diagnostic;
        std::unique_ptr<Module> back = parseAssemblyString(slurp("/SH9D10/BACK.LL"), diagnostic, context);
        if (!back) return fail("llvm-dis output does not parse");
        const std::string again = printed(*back);
        if (again != expected) return fail("llvm-dis output is not the module: " + first_difference(expected, again));
    }
    record("SH9-d10: native llvm-as writes host-identical bitcode, native llvm-dis turns it back into the same IR -> OK\n");

    // 6. llvm-as reports its version and rejects malformed IR with a diagnostic and a failure status.
    {
        std::string error;
        const StringRef version[] = {"/AS.ELF", "--version"};
        if (run_tool("/AS.ELF", version, "/SH9D10/VER.OUT", "/SH9D10/VER.ERR", error) != 0 ||
            slurp("/SH9D10/VER.OUT").find("LLVM version 22.1.8") == std::string::npos)
            return fail("llvm-as --version: " + slurp("/SH9D10/VER.OUT"));
        if (!put("/SH9D10/BAD.LL", "define i32 @broken( {\n")) return fail("stage BAD.LL");
        const StringRef broken[] = {"/AS.ELF", "/SH9D10/BAD.LL", "-o", "/SH9D10/BAD.BC"};
        const int code = run_tool("/AS.ELF", broken, "/SH9D10/BAD.OUT", "/SH9D10/BAD.ERR", error);
        if (code == 0 || code == -1000 || slurp("/SH9D10/BAD.ERR").find("error:") == std::string::npos)
            return fail("malformed IR: exit " + std::to_string(code) + " " + slurp("/SH9D10/BAD.ERR"));
    }
    record("SH9-d10: native llvm-as reports LLVM 22.1.8 and rejects malformed IR with a diagnostic -> OK\n");

    for (const char* name : {"IN.LL", "OUT.BC", "BACK.LL", "AS.OUT", "AS.ERR", "DIS.OUT", "DIS.ERR", "VER.OUT",
                             "VER.ERR", "BAD.LL", "BAD.OUT", "BAD.ERR"})
        sys::fs::remove(std::string("/SH9D10/") + name);
    sys::fs::remove("/SH9D10/BAD.BC");
    if (sys::fs::remove("/SH9D10") || sys::fs::exists("/SH9D10")) return fail("remove /SH9D10");
    record("SH9-d10: files removed -> OK\nSH9-d10 LLVM BitWriter green\n");
    outs().flush();
    (void)argc;
    (void)argv;
    return 0;
}
