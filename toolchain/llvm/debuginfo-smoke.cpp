//J961_r27_001
// SH9-d9: LLVM's debug-info libraries (DWARF, Symbolize, GSYM, CodeView, MSF, PDB, BTF) running
// natively on KUMO. The inputs are host-built (make-debuginfo-fixtures.py): an AArch64 ELF with
// DWARF 5 and a BPF object with BTF; the PDB is written natively here. Files live on the granted
// RAM FAT volume and are removed at the end. — TEAL
#include "debuginfo-fixtures.h"

#include "llvm/ADT/SmallString.h"
#include "llvm/DebugInfo/BTF/BTF.h"
#include "llvm/DebugInfo/BTF/BTFParser.h"
#include "llvm/DebugInfo/CodeView/AppendingTypeTableBuilder.h"
#include "llvm/DebugInfo/CodeView/CodeView.h"
#include "llvm/DebugInfo/CodeView/LazyRandomTypeCollection.h"
#include "llvm/DebugInfo/CodeView/TypeDeserializer.h"
#include "llvm/DebugInfo/CodeView/TypeRecord.h"
#include "llvm/DebugInfo/DWARF/DWARFCompileUnit.h"
#include "llvm/DebugInfo/DWARF/DWARFContext.h"
#include "llvm/DebugInfo/DWARF/DWARFDebugLine.h"
#include "llvm/DebugInfo/GSYM/DwarfTransformer.h"
#include "llvm/DebugInfo/GSYM/FileWriter.h"
#include "llvm/DebugInfo/GSYM/GsymCreator.h"
#include "llvm/DebugInfo/GSYM/GsymReader.h"
#include "llvm/DebugInfo/GSYM/LookupResult.h"
#include "llvm/DebugInfo/GSYM/OutputAggregator.h"
#include "llvm/DebugInfo/MSF/MSFBuilder.h"
#include "llvm/DebugInfo/PDB/IPDBSession.h"
#include "llvm/DebugInfo/PDB/Native/DbiStreamBuilder.h"
#include "llvm/DebugInfo/PDB/Native/InfoStream.h"
#include "llvm/DebugInfo/PDB/Native/InfoStreamBuilder.h"
#include "llvm/DebugInfo/PDB/Native/NativeSession.h"
#include "llvm/DebugInfo/PDB/Native/PDBFile.h"
#include "llvm/DebugInfo/PDB/Native/PDBFileBuilder.h"
#include "llvm/DebugInfo/PDB/Native/RawConstants.h"
#include "llvm/DebugInfo/PDB/Native/TpiStream.h"
#include "llvm/DebugInfo/PDB/Native/TpiStreamBuilder.h"
#include "llvm/DebugInfo/PDB/PDB.h"
#include "llvm/DebugInfo/Symbolize/Symbolize.h"
#include "llvm/Object/ObjectFile.h"
#include "llvm/Support/Allocator.h"
#include "llvm/Support/FileSystem.h"
#include "llvm/Support/MemoryBuffer.h"
#include "llvm/Support/raw_ostream.h"

#include <atomic>
#include <cstring>
#include <memory>
#include <set>
#include <string>
#include <thread>

using namespace llvm;

namespace {

const char* const ELF_PATH = "/SH9D9/FIX.ELF";
const char* const BPF_PATH = "/SH9D9/FIX.BPF";
const char* const PDB_PATH = "/SH9D9/TYPES.PDB";
const char* const SOURCE = "/kumo/debuginfo-fixture.c";

int fail(const std::string& why) {
    outs() << "SH9-d9: " << why << "\nSH9-d9 LLVM debug info FAILED\n";
    outs().flush();
    return 1;
}

std::string text(Error error) { return toString(std::move(error)); }

// GSYM's conversion reaches llvm::parallel, whose workers hold thread_local state with a
// destructor; that is what first needed __cxa_thread_atexit here (SH9-d9).
std::atomic<int> thread_exits{0};
struct ExitMarker {
    int value = 0;
    ~ExitMarker() { thread_exits.fetch_add(value); }
};
thread_local ExitMarker exit_marker;

bool put(const char* path, ArrayRef<uint8_t> bytes) {
    std::error_code error;
    raw_fd_ostream out(path, error, sys::fs::OF_None);
    if (error) return false;
    out.write(reinterpret_cast<const char*>(bytes.data()), bytes.size());
    out.close();
    return !out.has_error();
}

std::optional<uint64_t> symbol_address(const object::ObjectFile& object, StringRef name) {
    for (const object::SymbolRef& symbol : object.symbols()) {
        Expected<StringRef> symbol_name = symbol.getName();
        if (!symbol_name) {
            consumeError(symbol_name.takeError());
            continue;
        }
        if (*symbol_name == name) {
            Expected<uint64_t> address = symbol.getAddress();
            if (address) return *address;
            consumeError(address.takeError());
        }
    }
    return std::nullopt;
}

}  // namespace

extern "C" int main(int argc, char** argv) {
    outs() << "SH9-d9 LLVM debug info begin\n";
    outs().flush();
    if (sys::fs::exists("/SH9D9")) return fail("/SH9D9 left over");
    if (sys::fs::create_directory("/SH9D9")) return fail("create /SH9D9");
    if (!put(ELF_PATH, ArrayRef<uint8_t>(FixtureDwarfElf)) || !put(BPF_PATH, ArrayRef<uint8_t>(FixtureBpfObject)))
        return fail("write the fixtures");

    const MemoryBufferRef elf_ref(StringRef(reinterpret_cast<const char*>(FixtureDwarfElf), sizeof FixtureDwarfElf),
                                  "debuginfo-fixture.elf");
    Expected<std::unique_ptr<object::ObjectFile>> elf = object::ObjectFile::createObjectFile(elf_ref);
    if (!elf) return fail("ELF: " + text(elf.takeError()));
    const std::optional<uint64_t> add = symbol_address(**elf, "kumo_add");
    const std::optional<uint64_t> global = symbol_address(**elf, "kumo_global");
    if (!add || !global) return fail("fixture symbols");

    // 1. DWARF: the unit, its subprograms (the inlined one included), and the line table.
    std::unique_ptr<DWARFContext> dwarf = DWARFContext::create(**elf);
    uint64_t inlined = 0;
    {
        if (dwarf->getNumCompileUnits() != 1) return fail("DWARF: compile units");
        DWARFUnit* unit = dwarf->getUnitAtIndex(0);
        DWARFDie root = unit->getUnitDIE(false);
        if (StringRef(dwarf::toStringRef(root.find(dwarf::DW_AT_name))) != "debuginfo-fixture.c" ||
            StringRef(dwarf::toStringRef(root.find(dwarf::DW_AT_comp_dir))) != "/kumo" || unit->getVersion() != 5)
            return fail("DWARF: unit name, directory or version");
        std::set<std::string> subprograms;
        unsigned inlined_sites = 0;
        for (const auto& entry : unit->dies()) {
            DWARFDie die(unit, &entry);
            if (die.getTag() == dwarf::DW_TAG_subprogram)
                if (const char* name = die.getName(DINameKind::ShortName)) subprograms.insert(name);
            if (die.getTag() == dwarf::DW_TAG_inlined_subroutine) ++inlined_sites;
        }
        if (subprograms != std::set<std::string>{"kumo_add", "kumo_entry", "kumo_twice"} || inlined_sites != 1)
            return fail("DWARF: subprograms or inlined sites");
        const DWARFDebugLine::LineTable* lines = dwarf->getLineTableForUnit(unit);
        if (!lines) return fail("DWARF: line table");
        for (const DWARFDebugLine::Row& row : lines->Rows)
            if (row.Line == 5 && !inlined) inlined = row.Address.Address;
        DILineInfoSpecifier spec(DILineInfoSpecifier::FileLineInfoKind::AbsoluteFilePath,
                                 DILineInfoSpecifier::FunctionNameKind::ShortName);
        std::optional<DILineInfo> at_add = dwarf->getLineInfoForAddress({*add, object::SectionedAddress::UndefSection}, spec);
        if (!inlined || !at_add || at_add->Line != 8 || at_add->FileName != SOURCE || at_add->FunctionName != "kumo_add")
            return fail("DWARF: line lookup");
    }
    outs() << "SH9-d9: DWARF 5 unit, three subprograms, one inlined site and the line table -> OK\n";

    // 2. Symbolize, the way llvm-symbolizer and crash reporters use it, from the file on the volume.
    {
        symbolize::LLVMSymbolizer symbolizer;
        Expected<DILineInfo> code = symbolizer.symbolizeCode(ELF_PATH, {*add, object::SectionedAddress::UndefSection});
        if (!code || code->FunctionName != "kumo_add" || code->FileName != SOURCE || code->Line != 8)
            return fail("Symbolize: code");
        Expected<DIInliningInfo> frames =
            symbolizer.symbolizeInlinedCode(ELF_PATH, {inlined, object::SectionedAddress::UndefSection});
        if (!frames || frames->getNumberOfFrames() != 2 || frames->getFrame(0).FunctionName != "kumo_twice" ||
            frames->getFrame(0).Line != 5 || frames->getFrame(1).FunctionName != "kumo_add" || frames->getFrame(1).Line != 9)
            return fail("Symbolize: inlined frames");
        Expected<DIGlobal> data = symbolizer.symbolizeData(ELF_PATH, {*global, object::SectionedAddress::UndefSection});
        if (!data || data->Name != "kumo_global" || data->Start != *global || data->Size != 4)
            return fail("Symbolize: data");
        Expected<DILineInfo> missing = symbolizer.symbolizeCode("/SH9D9/NONE.ELF", {*add, object::SectionedAddress::UndefSection});
        if (missing) return fail("Symbolize: a missing module was symbolized");
        consumeError(missing.takeError());
    }
    outs() << "SH9-d9: Symbolize code, two inlined frames and data from the volume; missing module refused -> OK\n";

    // 3. GSYM: convert the DWARF, encode, reload, and look the same addresses up again.
    {
        gsym::GsymCreator creator(/*Quiet=*/true);
        gsym::OutputAggregator quiet(nullptr);
        gsym::DwarfTransformer transformer(*dwarf, creator);
        if (Error error = transformer.convert(1, quiet)) return fail("GSYM convert: " + text(std::move(error)));
        if (Error error = creator.finalize(quiet)) return fail("GSYM finalize: " + text(std::move(error)));
        SmallString<1024> bytes;
        raw_svector_ostream stream(bytes);
        gsym::FileWriter writer(stream, llvm::endianness::little);
        if (Error error = creator.encode(writer)) return fail("GSYM encode: " + text(std::move(error)));
        Expected<gsym::GsymReader> reader = gsym::GsymReader::copyBuffer(bytes.str());
        if (!reader) return fail("GSYM reload: " + text(reader.takeError()));
        Expected<gsym::LookupResult> at_add = reader->lookup(*add);
        if (!at_add || at_add->FuncName != "kumo_add" || at_add->Locations.empty() || at_add->Locations[0].Line != 8)
            return fail("GSYM: kumo_add");
        Expected<gsym::LookupResult> at_inline = reader->lookup(inlined);
        if (!at_inline || at_inline->Locations.size() != 2 || at_inline->Locations[0].Name != "kumo_twice" ||
            at_inline->Locations[0].Line != 5 || at_inline->Locations[1].Name != "kumo_add" || at_inline->Locations[1].Line != 9)
            return fail("GSYM: inlined lookup");
        Expected<gsym::LookupResult> outside = reader->lookup(0x10);
        if (outside) return fail("GSYM: an address outside every function resolved");
        consumeError(outside.takeError());
    }
    outs() << "SH9-d9: DWARF -> GSYM -> encode -> reload, function and inlined lookups match -> OK\n";

    // 4. CodeView records in a PDB written to the volume (MSF container), then read back natively.
    {
        BumpPtrAllocator allocator;
        codeview::AppendingTypeTableBuilder types(allocator);
        codeview::ArgListRecord args(codeview::TypeRecordKind::ArgList,
                                     {codeview::TypeIndex(codeview::SimpleTypeKind::Int32)});
        const codeview::TypeIndex args_index = types.writeLeafType(args);
        codeview::ProcedureRecord procedure(codeview::TypeIndex(codeview::SimpleTypeKind::Int32),
                                            codeview::CallingConvention::NearC, codeview::FunctionOptions::None, 1,
                                            args_index);
        const codeview::TypeIndex procedure_index = types.writeLeafType(procedure);

        codeview::GUID guid{};
        std::memcpy(guid.Guid, "KUMO-SH9-d9-PDB!", 16);
        pdb::PDBFileBuilder builder(allocator);
        if (Error error = builder.initialize(4096)) return fail("PDB initialize: " + text(std::move(error)));
        for (uint32_t stream = 0; stream < pdb::kSpecialStreamCount; ++stream)
            if (Expected<uint32_t> added = builder.getMsfBuilder().addStream(0); !added)
                return fail("MSF stream: " + text(added.takeError()));
        builder.getInfoBuilder().setVersion(pdb::PdbRaw_ImplVer::PdbImplVC70);
        builder.getInfoBuilder().setAge(7);
        builder.getInfoBuilder().setGuid(guid);
        builder.getInfoBuilder().setSignature(0x4F4D554B);
        builder.getDbiBuilder().setVersionHeader(pdb::PdbRaw_DbiVer::PdbDbiV70);
        builder.getDbiBuilder().setAge(7);
        builder.getDbiBuilder().setMachineType(pdb::PDB_Machine::Arm64);
        builder.getTpiBuilder().setVersionHeader(pdb::PdbRaw_TpiVer::PdbTpiV80);
        builder.getIpiBuilder().setVersionHeader(pdb::PdbRaw_TpiVer::PdbTpiV80);
        for (ArrayRef<uint8_t> record : types.records()) builder.getTpiBuilder().addTypeRecord(record, std::nullopt);
        codeview::GUID written = guid;
        if (Error error = builder.commit(PDB_PATH, &written)) return fail("PDB commit: " + text(std::move(error)));

        std::unique_ptr<pdb::IPDBSession> session;
        if (Error error = pdb::loadDataForPDB(pdb::PDB_ReaderType::Native, PDB_PATH, session))
            return fail("PDB load: " + text(std::move(error)));
        pdb::PDBFile& file = static_cast<pdb::NativeSession&>(*session).getPDBFile();
        Expected<pdb::InfoStream&> info = file.getPDBInfoStream();
        Expected<pdb::TpiStream&> tpi = file.getPDBTpiStream();
        if (!info || !tpi) return fail("PDB streams");
        if (file.getBlockSize() != 4096 || info->getAge() != 7 || info->getGuid() != guid || tpi->getNumTypeRecords() != 2)
            return fail("PDB header, info or TPI");
        codeview::CVType procedure_type = tpi->typeCollection().getType(procedure_index);
        codeview::CVType args_type = tpi->typeCollection().getType(args_index);
        if (procedure_type.kind() != codeview::LF_PROCEDURE || args_type.kind() != codeview::LF_ARGLIST)
            return fail("CodeView kinds");
        codeview::ProcedureRecord read_procedure;
        codeview::ArgListRecord read_args;
        if (Error error = codeview::TypeDeserializer::deserializeAs(procedure_type, read_procedure))
            return fail("CodeView procedure: " + text(std::move(error)));
        if (Error error = codeview::TypeDeserializer::deserializeAs(args_type, read_args))
            return fail("CodeView arglist: " + text(std::move(error)));
        if (read_procedure.getParameterCount() != 1 || read_procedure.getArgumentList() != args_index ||
            read_args.getIndices().size() != 1 ||
            read_args.getIndices()[0] != codeview::TypeIndex(codeview::SimpleTypeKind::Int32))
            return fail("CodeView round trip");
    }
    outs() << "SH9-d9: CodeView types in a natively written PDB (MSF, info, DBI, TPI), read back -> OK\n";

    // 5. BTF: line info and types from the BPF object, then the same line through Symbolize.
    {
        const MemoryBufferRef bpf_ref(StringRef(reinterpret_cast<const char*>(FixtureBpfObject), sizeof FixtureBpfObject),
                                      "debuginfo-fixture.bpf.o");
        Expected<std::unique_ptr<object::ObjectFile>> bpf = object::ObjectFile::createObjectFile(bpf_ref);
        if (!bpf) return fail("BPF object: " + text(bpf.takeError()));
        if (!BTFParser::hasBTFSections(**bpf)) return fail("BTF sections");
        BTFParser parser;
        BTFParser::ParseOptions options;
        options.LoadLines = true;
        options.LoadTypes = true;
        if (Error error = parser.parse(**bpf, options)) return fail("BTF parse: " + text(std::move(error)));
        uint64_t section = object::SectionedAddress::UndefSection;
        for (const object::SectionRef& candidate : (*bpf)->sections()) {
            Expected<StringRef> name = candidate.getName();
            if (name && *name == "kumo") section = candidate.getIndex();
            if (!name) consumeError(name.takeError());
        }
        const BTF::BPFLineInfo* line = parser.findLineInfo({0, section});
        if (section == object::SectionedAddress::UndefSection || !line ||
            !parser.findString(line->FileNameOff).ends_with("debuginfo-bpf-fixture.c"))
            return fail("BTF line info");
        const uint32_t first_line = line->getLine();
        bool pair = false;
        for (uint32_t id = 1; id < parser.typesCount(); ++id) {
            const BTF::CommonType* type = parser.findType(id);
            if (type && type->getKind() == BTF::BTF_KIND_STRUCT && parser.findString(type->NameOff) == "kumo_pair" &&
                type->getVlen() == 2)
                pair = true;
        }
        if (!pair) return fail("BTF types");
        symbolize::LLVMSymbolizer symbolizer;
        Expected<DILineInfo> code = symbolizer.symbolizeCode(BPF_PATH, {0, section});
        if (!code || code->Line != first_line || !StringRef(code->FileName).ends_with("debuginfo-bpf-fixture.c"))
            return fail("Symbolize: BPF through BTF");
    }
    outs() << "SH9-d9: BTF line info and struct types, and Symbolize on the BPF object -> OK\n";

    // 6. The runtime piece this slice added: thread_local destructors run when a thread ends.
    {
        std::thread first([] { exit_marker.value = 3; });
        first.join();
        std::thread second([] { exit_marker.value = 4; });
        second.join();
        if (thread_exits.load() != 7) return fail("thread_local destructors ran " + std::to_string(thread_exits.load()));
    }
    outs() << "SH9-d9: thread_local destructors run at thread exit (__cxa_thread_atexit) -> OK\n";

    for (const char* path : {ELF_PATH, BPF_PATH, PDB_PATH})
        if (sys::fs::remove(path)) return fail(std::string("remove ") + path);
    if (sys::fs::remove("/SH9D9") || sys::fs::exists("/SH9D9")) return fail("remove /SH9D9");
    outs() << "SH9-d9: files removed -> OK\nSH9-d9 LLVM debug info green\n";
    outs().flush();
    (void)argc;
    (void)argv;
    return 0;
}
