//J965_r31_001
#include "lld-fixtures.h"
#include "llvm/Support/FileSystem.h"
#include "llvm/Support/MemoryBuffer.h"
#include "llvm/Support/Program.h"
#include "llvm/Support/raw_ostream.h"
#include <cstdlib>
#include <string>
#include <optional>
#include <spawn.h>
#include <sys/wait.h>
#include <unistd.h>
extern "C" char **environ;
using namespace llvm;
namespace {
void record(const char* text) {
    outs() << text;
    outs().flush();
}

int fail(const std::string& why) {
    outs() << "SH9-d13: " << why << "\nSH9-d13 LLVM ELF linker FAILED\n";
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
    const std::optional<StringRef> redirects[] = {StringRef(""), out, err};
    bool failed = false;
    const int code = sys::ExecuteAndWait(args[0], args, std::nullopt, redirects, 0, 0, &error, &failed);
    return failed ? -1000 : code;
}


StringRef bytes(const unsigned char *p, size_t n) { return StringRef(reinterpret_cast<const char *>(p), n); }
}
extern "C" int main(int, char**) {
    record("SH9-d13 LLVM ELF linker begin\n");
    if (setenv("KUMO_GRANT", "fs", 1) || sys::fs::exists("A.S") || sys::fs::exists("RUN.ELF")) return fail("grant/fresh volume");
    if (!put("A.S",bytes(StartSource,sizeof StartSource)) || !put("B.S",bytes(ValueSource,sizeof ValueSource)) || !put("LINK.LD",bytes(LinkScript,sizeof LinkScript)) || !put("STRIP.LD",bytes(StripScript,sizeof StripScript))) return fail("stage inputs");
    std::string error;
    const StringRef a[] = {"/MC.ELF", "-triple=aarch64-unknown-none", "-filetype=obj", "A.S", "-o", "A.O"};
    const StringRef b[] = {"/MC.ELF", "-triple=aarch64-unknown-none", "-filetype=obj", "B.S", "-o", "B.O"};
    if (run_tool(a,"STDOUT","STDERR",error) || run_tool(b,"STDOUT","STDERR",error) || slurp("A.O")!=bytes(StartObject,sizeof StartObject) || slurp("B.O")!=bytes(ValueObject,sizeof ValueObject)) return fail("native assembler "+slurp("STDERR"));
    record("SH9-d13: native llvm-mc assembles both inputs to host-identical objects -> OK\n");
    const StringRef rel[] = {"/LD.ELF", "-r", "--threads=1", "--build-id=none", "-T", "STRIP.LD", "A.O", "B.O", "-o", "REL.O"};
    if (run_tool(rel,"STDOUT","STDERR",error) || slurp("REL.O")!=bytes(Relocatable,sizeof Relocatable)) return fail("relocatable link "+slurp("STDERR"));
    record("SH9-d13: native relocatable link matches LLD 22.1.8 byte for byte -> OK\n");
    const StringRef exe[] = {"/LD.ELF", "-static", "--threads=1", "--build-id=none", "-T", "LINK.LD", "-e", "_start", "A.O", "B.O", "-o", "RUN.ELF"};
    if (run_tool(exe,"STDOUT","STDERR",error) || slurp("RUN.ELF")!=bytes(Executable,sizeof Executable)) return fail("executable link "+slurp("STDERR"));
    record("SH9-d13: native static executable matches LLD 22.1.8 byte for byte -> OK\n");
    const StringRef threaded[] = {"/LD.ELF", "-static", "--threads=4", "--build-id=none", "-T", "LINK.LD", "-e", "_start", "A.O", "B.O", "-o", "THREAD.ELF"};
    if (run_tool(threaded,"STDOUT","STDERR",error) || slurp("THREAD.ELF")!=bytes(Executable,sizeof Executable)) return fail("threaded link "+slurp("STDERR"));
    record("SH9-d13: four-worker linking preserves the exact executable bytes -> OK\n");
    const StringRef undefined[] = {"/LD.ELF", "--threads=1", "A.O", "-o", "BAD.ELF"};
    const StringRef duplicate[] = {"/LD.ELF", "--threads=1", "B.O", "B.O", "-o", "BAD.ELF"};
    const StringRef missing[] = {"/LD.ELF", "--threads=1", "MISSING.O", "-o", "BAD.ELF"};
    for (auto args : {ArrayRef<StringRef>(undefined),ArrayRef<StringRef>(duplicate),ArrayRef<StringRef>(missing)}) {
        int status=run_tool(args,"STDOUT","STDERR",error);
        const std::string diagnostic=slurp("STDERR");
        const char *word=args.data()==undefined ? "undefined symbol" : args.data()==duplicate ? "duplicate symbol" : "cannot open";
        if (status<=0 || diagnostic.find(word)==std::string::npos) return fail("bounded linker error: "+std::to_string(status)+" "+diagnostic);
    }
    record("SH9-d13: undefined, duplicate and missing inputs fail with diagnostics -> OK\n");
    pid_t pid; int status=0; char name[]="RUN.ELF"; char *args[]={name,nullptr};
    if (posix_spawn(&pid,"RUN.ELF",nullptr,nullptr,args,environ) || waitpid(pid,&status,0)!=pid || !WIFEXITED(status) || WEXITSTATUS(status)!=42) return fail("native assemble-link-run status "+std::to_string(status));
    record("SH9-d13: native assemble-link-run program exits 42 through posix_spawn/waitpid -> OK\n");
    for (const char *file : {"A.S","B.S","A.O","B.O","LINK.LD","STRIP.LD","RUN.ELF","REL.O","STDOUT","STDERR","BAD.ELF","THREAD.ELF"}) sys::fs::remove(file);
    if (sys::fs::exists("RUN.ELF") || sys::fs::exists("A.S")) return fail("cleanup");
    record("SH9-d13 LLVM ELF linker green\n");
    return 0;
}
