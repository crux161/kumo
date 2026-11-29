//J963_r29_001
// SH9-d11: LLVM's AArch64 MC target running natively on KUMO, and the upstream llvm-mc built natively
// and run as a granted child. The reference is the host's LLVM 22.1.8 llvm-mc (make-mc-fixtures.py):
// its object for mc-fixture.s and its disassembly of that object's .text. In-process, the native
// disassembler decodes every instruction, the printer prints what the host printed, and the code
// emitter re-encodes the same bytes; the native llvm-mc then assembles the source to the host's exact
// object bytes and disassembles to the host's exact text. Nothing outlives the boot. — TEAL
#include "mc-fixtures.h"

#include "llvm/ADT/SmallString.h"
#include "llvm/ADT/StringRef.h"
#include "llvm/MC/MCAsmInfo.h"
#include "llvm/MC/MCCodeEmitter.h"
#include "llvm/MC/MCContext.h"
#include "llvm/MC/MCDisassembler/MCDisassembler.h"
#include "llvm/MC/MCFixup.h"
#include "llvm/MC/MCInst.h"
#include "llvm/MC/MCInstPrinter.h"
#include "llvm/MC/MCInstrInfo.h"
#include "llvm/MC/MCRegisterInfo.h"
#include "llvm/MC/MCSubtargetInfo.h"
#include "llvm/MC/MCTargetOptions.h"
#include "llvm/MC/TargetRegistry.h"
#include "llvm/Support/FileSystem.h"
#include "llvm/Support/MemoryBuffer.h"
#include "llvm/Support/Program.h"
#include "llvm/Support/TargetSelect.h"
#include "llvm/Support/raw_ostream.h"
#include "llvm/TargetParser/Triple.h"

#include <cstdlib>
#include <cstring>
#include <memory>
#include <optional>
#include <set>
#include <string>

using namespace llvm;

namespace {

const StringRef SOURCE(reinterpret_cast<const char*>(FixtureSource), sizeof FixtureSource - 1);
const StringRef OBJECT(reinterpret_cast<const char*>(FixtureObject), sizeof FixtureObject);
const StringRef HEX(reinterpret_cast<const char*>(FixtureHex), sizeof FixtureHex - 1);
const StringRef DISASSEMBLY(reinterpret_cast<const char*>(FixtureDisassembly), sizeof FixtureDisassembly - 1);

// One record, one write (see SH9-d10: outs() flushes every 512 bytes, mid-line otherwise).
void record(const char* text) {
    outs() << text;
    outs().flush();
}

int fail(const std::string& why) {
    outs() << "SH9-d11: " << why << "\nSH9-d11 LLVM AArch64 MC FAILED\n";
    outs().flush();
    return 1;
}

// An instruction line without its leading/trailing blanks and any "// ..." comment, blanks collapsed.
std::string normalized(StringRef line) {
    line = line.split("//").first.trim();
    std::string out;
    bool blank = false;
    for (char c : line) {
        if (c == ' ' || c == '\t') {
            blank = true;
            continue;
        }
        if (blank && !out.empty()) out += ' ';
        blank = false;
        out += c;
    }
    return out;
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
    const int code = sys::ExecuteAndWait("/MC.ELF", args, std::nullopt, redirects, 0, 0, &error, &failed);
    return failed ? -1000 : code;
}

}  // namespace

extern "C" int main(int argc, char** argv) {
    outs() << "SH9-d11 LLVM AArch64 MC begin\n";
    outs().flush();
    InitializeAllTargetInfos();
    InitializeAllTargetMCs();
    InitializeAllAsmParsers();
    InitializeAllDisassemblers();

    // 1. The registry: AArch64 is the one built target, found for KUMO's triple.
    const Triple triple("aarch64-unknown-kumo");
    std::string error;
    const Target* target = TargetRegistry::lookupTarget(triple, error);
    {
        if (!target || StringRef(target->getName()) != "aarch64") return fail("lookupTarget: " + error);
        std::set<std::string> names;
        for (const Target& registered : TargetRegistry::targets()) names.insert(registered.getName());
        if (!names.count("aarch64") || !names.count("arm64") || !names.count("aarch64_be") || !target->hasMCAsmParser() ||
            !target->hasMCAsmBackend())
            return fail("registered AArch64 targets");
    }
    record("SH9-d11: the registry finds the AArch64 target for aarch64-unknown-kumo, with asm parser and backend -> OK\n");

    // 2. Decode every host-assembled instruction, print it as the host printed it, re-encode it.
    std::unique_ptr<MCRegisterInfo> registers(target->createMCRegInfo(triple));
    MCTargetOptions options;
    std::unique_ptr<MCAsmInfo> asm_info(target->createMCAsmInfo(*registers, triple, options));
    std::unique_ptr<MCInstrInfo> instructions(target->createMCInstrInfo());
    std::unique_ptr<MCSubtargetInfo> subtarget(target->createMCSubtargetInfo(triple, "", ""));
    if (!registers || !asm_info || !instructions || !subtarget) return fail("target MC objects");
    MCContext context(triple, asm_info.get(), registers.get(), subtarget.get());
    std::unique_ptr<MCDisassembler> disassembler(target->createMCDisassembler(*subtarget, context));
    std::unique_ptr<MCInstPrinter> printer(
        target->createMCInstPrinter(triple, 0, *asm_info, *instructions, *registers));
    std::unique_ptr<MCCodeEmitter> emitter(target->createMCCodeEmitter(*instructions, context));
    if (!disassembler || !printer || !emitter) return fail("disassembler, printer or emitter");
    {
        SmallVector<StringRef, 16> expected;
        for (StringRef line : [&] {
                 SmallVector<StringRef, 16> lines;
                 DISASSEMBLY.split(lines, '\n', -1, false);
                 return lines;
             }())
            if (!line.trim().starts_with(".")) expected.push_back(line);
        const ArrayRef<uint8_t> text(FixtureText, sizeof FixtureText);
        size_t count = 0;
        for (uint64_t at = 0; at < text.size(); ++count) {
            MCInst inst;
            uint64_t size = 0;
            if (disassembler->getInstruction(inst, size, text.slice(at), at, nulls()) != MCDisassembler::Success || size != 4)
                return fail("decode at " + std::to_string(at));
            std::string printed;
            raw_string_ostream stream(printed);
            printer->printInst(&inst, at, "", *subtarget, stream);
            if (count >= expected.size() || normalized(printed) != normalized(expected[count]))
                return fail("printed [" + normalized(printed) + "] where the host printed [" +
                            (count < expected.size() ? normalized(expected[count]) : std::string("<none>")) + "]");
            SmallVector<char, 4> bytes;
            SmallVector<MCFixup, 1> fixups;
            emitter->encodeInstruction(inst, bytes, fixups, *subtarget);
            if (bytes.size() != 4 || std::memcmp(bytes.data(), text.data() + at, 4) != 0 || !fixups.empty())
                return fail("re-encoding [" + normalized(printed) + "] changed its bytes");
            at += size;
        }
        if (count != expected.size() || count != 13) return fail("instruction count " + std::to_string(count));
        MCInst bad;
        uint64_t size = 0;
        const uint8_t invalid[] = {0xff, 0xff, 0xff, 0xff};
        if (disassembler->getInstruction(bad, size, invalid, 0, nulls()) == MCDisassembler::Success)
            return fail("an invalid encoding decoded");
    }
    record("SH9-d11: 13 host-assembled instructions decode, print as the host printed them and re-encode to the same bytes; an invalid word is refused -> OK\n");

    // 3. The native llvm-mc, as a granted child on the volume: assemble, then disassemble.
    if (setenv("KUMO_GRANT", "fs", 1) != 0) return fail("grant opt-in");
    if (sys::fs::exists("/SH9D11")) return fail("/SH9D11 left over");
    if (sys::fs::create_directory("/SH9D11") || !put("/SH9D11/IN.S", SOURCE) || !put("/SH9D11/IN.HEX", HEX))
        return fail("stage the inputs");
    {
        const StringRef assemble[] = {"/MC.ELF", "-triple=aarch64", "-filetype=obj", "/SH9D11/IN.S", "-o", "/SH9D11/OUT.O"};
        if (int code = run_tool(assemble, "/SH9D11/AS.OUT", "/SH9D11/AS.ERR", error); code != 0)
            return fail("llvm-mc assemble exit " + std::to_string(code) + " " + error + " " + slurp("/SH9D11/AS.ERR"));
        if (slurp("/SH9D11/OUT.O") != OBJECT) return fail("native llvm-mc object differs from the host's");
        const StringRef kumo[] = {"/MC.ELF", "-triple=aarch64-unknown-kumo", "-filetype=obj", "/SH9D11/IN.S", "-o", "/SH9D11/KUMO.O"};
        if (run_tool(kumo, "/SH9D11/K.OUT", "/SH9D11/K.ERR", error) != 0 || slurp("/SH9D11/KUMO.O") != OBJECT)
            return fail("the aarch64-unknown-kumo object differs: " + slurp("/SH9D11/K.ERR"));
    }
    record("SH9-d11: native llvm-mc assembles the fixture to the host's exact ELF object, for aarch64 and aarch64-unknown-kumo -> OK\n");
    {
        const StringRef disassemble[] = {"/MC.ELF", "-triple=aarch64", "--disassemble", "/SH9D11/IN.HEX"};
        if (int code = run_tool(disassemble, "/SH9D11/DIS.OUT", "/SH9D11/DIS.ERR", error); code != 0)
            return fail("llvm-mc disassemble exit " + std::to_string(code) + " " + error);
        if (slurp("/SH9D11/DIS.OUT") != DISASSEMBLY) return fail("native llvm-mc disassembly differs from the host's");
    }
    record("SH9-d11: native llvm-mc disassembles the .text bytes to the host's exact text -> OK\n");
    {
        const StringRef version[] = {"/MC.ELF", "--version"};
        const std::string text = (run_tool(version, "/SH9D11/VER.OUT", "/SH9D11/VER.ERR", error), slurp("/SH9D11/VER.OUT"));
        if (text.find("LLVM version 22.1.8") == std::string::npos || text.find("aarch64") == std::string::npos)
            return fail("llvm-mc --version: " + text);
        if (!put("/SH9D11/BAD.S", "        frobnicate x0, x1\n")) return fail("stage BAD.S");
        const StringRef broken[] = {"/MC.ELF", "-triple=aarch64", "-filetype=obj", "/SH9D11/BAD.S", "-o", "/SH9D11/BAD.O"};
        const int code = run_tool(broken, "/SH9D11/BAD.OUT", "/SH9D11/BAD.ERR", error);
        if (code == 0 || code == -1000 || slurp("/SH9D11/BAD.ERR").find("error:") == std::string::npos)
            return fail("unknown mnemonic: exit " + std::to_string(code) + " " + slurp("/SH9D11/BAD.ERR"));
    }
    record("SH9-d11: native llvm-mc lists the AArch64 targets under LLVM 22.1.8 and rejects an unknown mnemonic -> OK\n");

    for (const char* name : {"IN.S", "IN.HEX", "OUT.O", "KUMO.O", "AS.OUT", "AS.ERR", "K.OUT", "K.ERR", "DIS.OUT",
                             "DIS.ERR", "VER.OUT", "VER.ERR", "BAD.S", "BAD.O", "BAD.OUT", "BAD.ERR"})
        sys::fs::remove(std::string("/SH9D11/") + name);
    if (sys::fs::remove("/SH9D11") || sys::fs::exists("/SH9D11")) return fail("remove /SH9D11");
    record("SH9-d11: files removed -> OK\nSH9-d11 LLVM AArch64 MC green\n");
    (void)argc;
    (void)argv;
    return 0;
}
