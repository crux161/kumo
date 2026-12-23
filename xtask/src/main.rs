//J968_r34_002
//J971_r37_018
//J972_r38_001
//J973_r39_001
//J987_r54_001
//J988_r56_001
//J990_r58_001
//J992_r60_001
//J995_r62_001

use std::env;
use std::fmt;
use std::fs;
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use imager::{DtbSummary, HardwareTarget, ImageArch, ImagePlan};
use kumo_abi::initrd::{
    ACTORCALL_PATH, ARGS_PATH, AUTOEXEC_PATH, AX4IDLE_PATH, BMP_VIEW_PATH, CAT_PATH, DRV_BLK_PATH,
    DRV_FB_PATH, DRV_GPU_PATH, DRV_I2C_HID_PATH, DRV_NVME_PATH, DRV_SERIAL_PATH, DRV_XHCI_PATH,
    FATFS_PATH, GFX_CLIENT_PATH, GPU_CONTAIN_CLIENT_PATH, GPU_CONTAIN_SERVER_PATH, HELLO_PATH,
    INITRD_ENTRY_LEN, INITRD_HEADER_LEN, INITRD_MAGIC, INITRD_MAX_ENTRIES, INITRD_PATH_MAX,
    INITRD_VERSION, KILO_PATH, LS_PATH, LUA_REPL_PATH, MALI_FIRMWARE_PATH, RELIBC_SMOKE_PATH,
    SDK_SMOKE_PATH, SORA_INIT_PATH, STD_SMOKE_PATH, SVC_HEALTH_PATH, THREADS_PATH, TTYD_PATH,
    WC_PATH,
};
use kumo_abi::initrd::{
    GROUP_PATH, HOSTNAME_PATH, IDENTITYD_PATH, PASSWD_PATH, SHADOW_PATH, SYSCTL_CONF_PATH,
};

mod identity;
mod redoxfs_image;

const FAT32_IMG_PATH: &str = "bin/fat32.img";

/// The vendored upstream source for the `kilo` port (`userland/ports/kilo/README.md`
/// records its revision and licence).
const KILO_SOURCE: &str = "userland/ports/kilo/kilo.c";
/// J986_r53_001 (PLAN/032 Q3): `/bin/dmesg`, which reads the kernel log through libc's
/// `klogctl` from an admin login. — TEAL
const DMESG_SOURCE: &str = "userland/dmesg/dmesg.c";

/// Staged kernel image + initrd locations on the ESP (must match the paths
/// `niji-uefi` opens at runtime).
const KERNEL_ESP_PATH: &str = "EFI/KUMO/kernel/kumo-kernel.elf";
const INITRD_ESP_PATH: &str = "EFI/KUMO/initrd.img";
/// zstd copy of the initrd for netboot: Nijigumo fetches and verifies it when the manifest names
/// it (PROPOSAL/025 Z1); the raw initrd stays beside it for ESP boots and older loaders.
const INITRD_ZSTD_ESP_PATH: &str = "EFI/KUMO/initrd.img.zst";
/// The boot manifest Nijigumo reads from the ESP. Must match `BOOT_CONFIG_ESP_PATH` in
/// `boot/niji-uefi/src/main.rs` (the same path in UEFI's backslash form).
const BOOT_MANIFEST_ESP_PATH: &str = "EFI/KUMO/nijigumo.conf";
const X86_MULTIBOOT_INITRD_PATH: &str = "target/x86_64-unknown-none/release/kumo-initrd.img";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Arch {
    Aarch64,
    X86_64,
}

impl Arch {
    const ALL: [Self; 2] = [Self::Aarch64, Self::X86_64];

    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "aarch64" | "arm64" => Ok(Self::Aarch64),
            "x86_64" | "amd64" => Ok(Self::X86_64),
            other => Err(format!("unknown arch '{other}'")),
        }
    }

    fn kernel_feature(self) -> &'static str {
        match self {
            Self::Aarch64 => "arch_aarch64",
            Self::X86_64 => "arch_x86_64",
        }
    }

    fn image_arch(self) -> ImageArch {
        match self {
            Self::Aarch64 => ImageArch::Aarch64,
            Self::X86_64 => ImageArch::X86_64,
        }
    }
}

impl fmt::Display for Arch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Aarch64 => f.write_str("aarch64"),
            Self::X86_64 => f.write_str("x86_64"),
        }
    }
}

#[derive(Debug)]
struct Args {
    command: String,
    arch: Arch,
    hardware: Option<HardwareTarget>,
    pl011_console_base: Option<u64>,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("xtask: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    // j930 (SH8-d): a host-side RedoxFS image, before the image flags too.
    if env::args().nth(1).as_deref() == Some("redoxfs-image") {
        let rest: Vec<String> = env::args().skip(2).collect();
        return redoxfs_image::run(&rest);
    }
    // `passwd` takes a user, not the image flags, so it is dispatched before them.
    if env::args().nth(1).as_deref() == Some("passwd") {
        let users: Vec<String> = env::args().skip(2).collect();
        return identity::passwd(&users);
    }
    let args = parse_args()?;
    let root = workspace_root()?;
    let hardware = args
        .hardware
        .unwrap_or_else(|| HardwareTarget::default_for_arch(args.arch.image_arch()));
    if hardware.profile().arch != args.arch.image_arch() {
        return Err(format!(
            "hardware target '{}' is {}, but --arch selected {}",
            hardware,
            hardware.profile().arch,
            args.arch
        ));
    }
    if args.pl011_console_base.is_some() && args.command != "image" {
        return Err("--console-uart is valid only for `cargo xtask image`".to_owned());
    }
    if args.pl011_console_base.is_some() && args.arch != Arch::Aarch64 {
        return Err("--console-uart currently supports only aarch64 PL011 routes".to_owned());
    }

    match args.command.as_str() {
        "build" => build(&root, args.arch),
        "test" => test(&root, args.arch),
        "boot-files" => {
            let boot = build_arm64_qemu_boot_files(&root)?;
            verify_arm64_qemu_boot_files(&boot)?;
            println!("{}", boot.image.display());
            Ok(())
        }
        "qemu-smoke" => {
            let boot = build_arm64_qemu_boot_files(&root)?;
            verify_arm64_qemu_boot_files(&boot)?;
            run_qemu_smoke_if_available(&boot)
        }
        "x86-smoke" => run_x86_qemu_smoke(&root),
        "x86-uefi-smoke" => run_x86_nijigumo_smoke(&root, X86UefiMedia::Iso),
        "x86-niji-smoke" => run_x86_nijigumo_smoke(&root, X86UefiMedia::EspDirectory),
        "x86-initrd" => {
            let initrd = build_x86_multiboot_initrd(&root)?;
            println!("{}", initrd.display());
            Ok(())
        }
        "image" => image(&root, args.arch, hardware, args.pl011_console_base),
        "sysroot" => run_tool(&root, "sh", &["scripts/rust-sysroot.sh"]),
        "product" => {
            let products = build_products(&root)?;
            println!("{}", products.host_stage.display());
            println!("{}", products.arm64_qemu.image.display());
            Ok(())
        }
        "run" => run_smoke(&root, args.arch),
        "preflight" => preflight(&root),
        "help" => {
            print_help();
            Ok(())
        }
        other => Err(format!("unknown command '{other}'")),
    }
}

fn parse_args() -> Result<Args, String> {
    let mut iter = env::args().skip(1);
    let command = iter.next().unwrap_or_else(|| "help".to_owned());
    let mut arch = Arch::Aarch64;
    let mut hardware = None;
    let mut pl011_console_base = None;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--arch" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--arch requires a value".to_owned())?;
                arch = Arch::parse(&value)?;
            }
            "--hardware" | "--board" => {
                let value = iter
                    .next()
                    .ok_or_else(|| format!("{arg} requires a value"))?;
                hardware = Some(parse_hardware_target(&value)?);
            }
            "--console-uart" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--console-uart requires a value".to_owned())?;
                pl011_console_base = Some(parse_pl011_console_arg(&value)?);
            }
            "-h" | "--help" => {
                return Ok(Args {
                    command: "help".to_owned(),
                    arch,
                    hardware,
                    pl011_console_base,
                });
            }
            other => return Err(format!("unexpected argument '{other}'")),
        }
    }

    Ok(Args {
        command,
        arch,
        hardware,
        pl011_console_base,
    })
}

fn parse_pl011_console_arg(value: &str) -> Result<u64, String> {
    let (kind, address) = value
        .trim()
        .split_once('@')
        .ok_or_else(|| "--console-uart expects pl011@0x<physical-base>".to_owned())?;
    if !kind.eq_ignore_ascii_case("pl011") {
        return Err("--console-uart currently supports only the pl011 kind".to_owned());
    }
    let digits = address
        .strip_prefix("0x")
        .or_else(|| address.strip_prefix("0X"))
        .ok_or_else(|| "--console-uart address must start with 0x".to_owned())?;
    let base = u64::from_str_radix(digits, 16)
        .map_err(|_| "--console-uart address is not valid hexadecimal".to_owned())?;
    if base == 0 || base >= (1u64 << 48) || base & 0xfff != 0 {
        return Err(
            "--console-uart address must be nonzero, 4 KiB-aligned, and below 2^48".to_owned(),
        );
    }
    Ok(base)
}

fn parse_hardware_target(value: &str) -> Result<HardwareTarget, String> {
    match value {
        "x13s"
        | "thinkpad-x13s"
        | "thinkpad-x13s-gen1"
        | "lenovo-thinkpad-x13s"
        | "sc8280xp-lenovo-thinkpad-x13s" => Ok(HardwareTarget::ThinkPadX13sGen1),
        "qemu" | "qemu-virt" | "qemu-virt-aarch64" => Ok(HardwareTarget::QemuVirtAarch64),
        "rpi5" | "pi5" | "raspberry-pi-5" | "raspberrypi5" | "raspberry-pi5" => {
            Ok(HardwareTarget::RaspberryPi5)
        }
        "opi5plus"
        | "orange-pi-5-plus"
        | "orangepi-5-plus"
        | "orangepi5plus"
        | "rk3588-orangepi-5-plus" => Ok(HardwareTarget::OrangePi5Plus),
        "generic-x86_64" | "generic-uefi-x86_64" | "x86_64" => {
            Ok(HardwareTarget::GenericUefiX86_64)
        }
        other => Err(format!("unknown hardware target '{other}'")),
    }
}

fn workspace_root() -> Result<PathBuf, String> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| "could not find workspace root".to_owned())
}

fn build(root: &Path, arch: Arch) -> Result<(), String> {
    run_cargo(root, &["check", "--workspace", "--exclude", "xtask"])?;
    for backend in Arch::ALL {
        check_kernel_backend(root, backend)?;
    }

    println!(
        "KUMO build guardrail green: checked both HAL backends; selected image arch is {arch}"
    );
    let products = build_products(root)?;
    println!("KUMO host product: {}", products.host_stage.display());
    println!(
        "KUMO arm64 boot image: {}",
        products.arm64_qemu.image.display()
    );
    Ok(())
}

fn test(root: &Path, arch: Arch) -> Result<(), String> {
    run_cargo(root, &["test", "--workspace", "--exclude", "xtask"])?;
    for backend in Arch::ALL {
        test_kernel_backend(root, backend)?;
    }

    println!("KUMO test guardrail green: tested both HAL backends; selected image arch is {arch}");
    let products = build_products(root)?;
    run_product_self_test(&products.host_stage)?;
    verify_arm64_qemu_boot_files(&products.arm64_qemu)?;
    run_qemu_smoke_if_available(&products.arm64_qemu)?;
    Ok(())
}

fn image(
    root: &Path,
    arch: Arch,
    hardware: HardwareTarget,
    pl011_console_base: Option<u64>,
) -> Result<(), String> {
    let out_dir = root.join("build/images");
    fs::create_dir_all(&out_dir).map_err(|err| format!("create {}: {err}", out_dir.display()))?;

    let plan = ImagePlan::new("", hardware);
    let bootloader = stage_uefi_bootloader(root, &out_dir, &plan)?;
    let staged = stage_image_assets(root, &out_dir, &plan)?;
    let kernel = stage_kernel(root, &out_dir, &plan)?;
    let initrd = stage_initrd(&out_dir, &plan)?;
    let initrd_zstd = stage_initrd_zstd(&out_dir, &plan, initrd.as_ref())?;
    let boot_manifest_path =
        stage_boot_manifest(&out_dir, &plan, pl011_console_base, initrd_zstd.as_ref())?;
    let mut manifest = image_manifest(&plan, bootloader.as_ref(), &staged);
    manifest.push_str(&format!(
        "boot_manifest_esp_path={BOOT_MANIFEST_ESP_PATH}\nboot_manifest_staged_path={}\n",
        boot_manifest_path.display()
    ));
    manifest.push_str(&format!(
        "board_id={}\n",
        plan.hardware.board().map(|b| b.id()).unwrap_or("")
    ));
    if let Some(base) = pl011_console_base {
        manifest.push_str(&format!("pl011_console_base=0x{base:016x}\n"));
    }
    if let Some(asset) = &kernel {
        manifest.push_str(&format!(
            "kernel_source_path={}\n",
            asset.source_path.display()
        ));
        manifest.push_str(&format!("kernel_esp_path={}\n", asset.esp_path.display()));
        manifest.push_str(&format!(
            "kernel_staged_path={}\n",
            asset.staged_path.display()
        ));
        manifest.push_str(&format!("kernel_size={}\n", asset.byte_len));
        manifest.push_str(&format!("kernel_entry=0x{:016x}\n", asset.entry));
        manifest.push_str(&format!(
            "kernel_fingerprint=fnv1a64:{:016x}\n",
            asset.fingerprint
        ));
    }
    if let Some(asset) = &initrd {
        manifest.push_str(&format!("initrd_esp_path={}\n", asset.esp_path.display()));
        manifest.push_str(&format!(
            "initrd_staged_path={}\n",
            asset.staged_path.display()
        ));
        manifest.push_str(&format!("initrd_size={}\n", asset.byte_len));
        manifest.push_str(&format!(
            "initrd_fingerprint=fnv1a64:{:016x}\n",
            asset.fingerprint
        ));
    }
    if let Some(z) = &initrd_zstd {
        manifest.push_str(&format!(
            "initrd_zstd_esp_path={INITRD_ZSTD_ESP_PATH}\ninitrd_zstd_size={}\ninitrd_zstd_sha256={}\n",
            z.compressed_len, z.sha256_hex
        ));
    }
    let manifest_path = out_dir.join("kumo-image-plan.txt");
    let hardware_manifest_path = out_dir.join(format!("kumo-image-plan-{hardware}.txt"));
    fs::write(&manifest_path, manifest)
        .map_err(|err| format!("write {}: {err}", manifest_path.display()))?;
    fs::copy(&manifest_path, &hardware_manifest_path).map_err(|err| {
        format!(
            "copy {} to {}: {err}",
            manifest_path.display(),
            hardware_manifest_path.display()
        )
    })?;

    println!("KUMO image plan hardware target: {hardware} ({arch})");
    println!("{}", manifest_path.display());
    println!("{}", hardware_manifest_path.display());
    if let Some(asset) = &bootloader {
        println!("{}", asset.staged_path.display());
    }
    for asset in &staged {
        println!("{}", asset.staged_path.display());
    }
    if let Some(asset) = &kernel {
        println!("{}", asset.staged_path.display());
    }
    if let Some(asset) = &initrd {
        println!("{}", asset.staged_path.display());
    }
    Ok(())
}

#[derive(Debug)]
struct StagedBootloader {
    source_path: PathBuf,
    esp_path: PathBuf,
    staged_path: PathBuf,
    byte_len: u64,
    fingerprint: u64,
}

#[derive(Debug)]
struct StagedAsset {
    source_path: PathBuf,
    esp_path: PathBuf,
    staged_path: PathBuf,
    byte_len: u64,
    fingerprint: u64,
    dtb_model: Option<String>,
}

fn nvme_oracle_enabled(value: Option<&str>, board: &str) -> Result<bool, String> {
    match value {
        None | Some("0") => Ok(false),
        Some("1") if board == "orange-pi-5-plus" => Ok(true),
        Some("1") => Err("NVMe firmware oracle requires the Orange Pi 5 Plus target".into()),
        _ => Err("KUMO_NVME_ORACLE must be 0 or 1".into()),
    }
}

fn ax88_oracle_enabled(value: Option<&str>, board: &str) -> Result<bool, String> {
    nvme_oracle_enabled(value, board).map_err(|e| {
        e.replace("NVMe", "ax88")
            .replace("KUMO_NVME_ORACLE", "KUMO_AX88_ORACLE")
    })
}

fn nvme_write_proof_enabled(board: &str) -> Result<bool, String> {
    let value = env::var("KUMO_NVME_WRITE_PROOF")
        .map(Some)
        .or_else(|e| match e {
            env::VarError::NotPresent => Ok(None),
            _ => Err("KUMO_NVME_WRITE_PROOF must be UTF-8 0 or 1".to_string()),
        })?;
    nvme_oracle_enabled(value.as_deref(), board).map_err(|e| {
        e.replace("oracle", "write proof")
            .replace("KUMO_NVME_ORACLE", "KUMO_NVME_WRITE_PROOF")
    })
}

fn stage_uefi_bootloader(
    root: &Path,
    out_dir: &Path,
    plan: &ImagePlan,
) -> Result<Option<StagedBootloader>, String> {
    let (target, src_name) = match plan.arch {
        ImageArch::Aarch64 => ("aarch64-unknown-uefi", "niji-uefi.efi"),
        ImageArch::X86_64 => ("x86_64-unknown-uefi", "niji-uefi.efi"),
    };

    let oracle_env = match env::var("KUMO_NVME_ORACLE") {
        Ok(value) => Some(value),
        Err(env::VarError::NotPresent) => None,
        Err(_) => return Err("KUMO_NVME_ORACLE must be UTF-8 0 or 1".into()),
    };
    let oracle = nvme_oracle_enabled(
        oracle_env.as_deref(),
        plan.hardware.board().map(|b| b.id()).unwrap_or(""),
    )?;
    let prepare_env = env::var("KUMO_NVME_PREPARE")
        .map(Some)
        .or_else(|e| match e {
            env::VarError::NotPresent => Ok(None),
            _ => Err("KUMO_NVME_PREPARE must be UTF-8 0 or 1".to_string()),
        })?;
    let prepare = nvme_oracle_enabled(
        prepare_env.as_deref(),
        plan.hardware.board().map(|b| b.id()).unwrap_or(""),
    )
    .map_err(|e| {
        e.replace("oracle", "preparation")
            .replace("KUMO_NVME_ORACLE", "KUMO_NVME_PREPARE")
    })?;
    let mut args = vec![
        "build",
        "-p",
        "niji-uefi",
        "--bin",
        "niji-uefi",
        "--target",
        target,
    ];
    let write = nvme_write_proof_enabled(plan.hardware.board().map(|b| b.id()).unwrap_or(""))?;
    if prepare && write {
        return Err("NVMe preparation and write proof must be separate images".into());
    }
    // j933 (SH8-g): KUMO_NVME_PREPARE_ROOT=1 adds the RedoxFS root partition to the J804 SSD.
    let prepare_root_env = env::var("KUMO_NVME_PREPARE_ROOT")
        .map(Some)
        .or_else(|e| match e {
            env::VarError::NotPresent => Ok(None),
            _ => Err("KUMO_NVME_PREPARE_ROOT must be UTF-8 0 or 1".to_string()),
        })?;
    // `reimage` (j933): rewrite an already prepared root partition; contents are lost.
    let reimage = prepare_root_env.as_deref() == Some("reimage");
    let prepare_root = nvme_oracle_enabled(
        if reimage {
            Some("1")
        } else {
            prepare_root_env.as_deref()
        },
        plan.hardware.board().map(|b| b.id()).unwrap_or(""),
    )
    .map_err(|e| {
        e.replace("oracle", "root preparation")
            .replace("KUMO_NVME_ORACLE", "KUMO_NVME_PREPARE_ROOT")
    })?;
    if prepare_root && (prepare || write) {
        return Err("NVMe root preparation must be its own image".into());
    }
    let extent_path = out_dir
        .join(plan.hardware.to_string())
        .join(redoxfs_image::ROOT_EXTENT_ESP_PATH);
    let zstd_path = extent_path.with_extension("ext.zst");
    let keys_path = root_extent_keys_path(out_dir, plan);
    // Only the root-preparation image carries the extent file (raw or compressed) and its keys.
    let _ = fs::remove_file(&extent_path);
    let _ = fs::remove_file(&zstd_path);
    let _ = fs::remove_file(&keys_path);
    if prepare_root {
        // j934 (SH8-h): KUMO_NVME_ROOT_TREE=cargo adds SH7-g's tree, from the SDK snapshot that
        // KUMO_PERSONA_SDK_SOURCE names (its pinned hashes still apply).
        let cargo = match env::var("KUMO_NVME_ROOT_TREE").as_deref() {
            Err(_) | Ok("") | Ok("probes") => None,
            Ok("cargo") => Some(env::var("KUMO_PERSONA_SDK_SOURCE").ok().map(PathBuf::from)),
            Ok(other) => {
                return Err(format!(
                    "KUMO_NVME_ROOT_TREE must be probes or cargo, not {other}"
                ))
            }
        };
        let (extents, uuid) =
            redoxfs_image::nvme_root_extents(cargo.as_ref().map(|sdk| sdk.as_deref()))?;
        if let Some(parent) = extent_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("create {}: {err}", parent.display()))?;
        }
        fs::write(&extent_path, &extents)
            .map_err(|err| format!("write {}: {err}", extent_path.display()))?;
        // j934: a large tree travels compressed (Z1's scheme): Nijigumo checks the compressed
        // stream's SHA-256 against the manifest, then decodes. The raw file stays only if there
        // is no `zstd` on the host.
        if command_exists("zstd") {
            let status = Command::new("zstd")
                .args(["-3", "-T0", "-q", "-f", "-o"])
                .arg(&zstd_path)
                .arg(&extent_path)
                .status()
                .map_err(|e| format!("zstd: {e}"))?;
            if !status.success() {
                return Err("zstd failed on the root extent file".into());
            }
            let compressed =
                fs::read(&zstd_path).map_err(|e| format!("read {}: {e}", zstd_path.display()))?;
            let digest: String = kumo_sha256::digest(&compressed)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            fs::write(
                &keys_path,
                format!(
                    "root_extents_zstd = {}\nroot_extents_zstd_sha256 = {digest}\nroot_extents_size = {}\n",
                    esp_uefi_path(&format!("{}.zst", redoxfs_image::ROOT_EXTENT_ESP_PATH)),
                    extents.len()
                ),
            )
            .map_err(|e| format!("write {}: {e}", keys_path.display()))?;
            let _ = fs::remove_file(&extent_path);
            println!(
                "xtask: root extents compressed {} -> {} bytes",
                extents.len(),
                compressed.len()
            );
        }
        println!(
            "xtask: SH8-g root extents staged ({} bytes, {}, root = uuid:{})",
            extents.len(),
            if cargo.is_some() {
                "with the SH7-g Cargo tree"
            } else {
                "probes"
            },
            uuid.iter().map(|b| format!("{b:02x}")).collect::<String>()
        );
    }
    if prepare_root && reimage {
        args.extend(["--features", "nvme-prepare-root-reimage"]);
    } else if prepare_root {
        args.extend(["--features", "nvme-prepare-root"]);
    } else if prepare {
        args.extend(["--features", "nvme-prepare"]);
    } else if write {
        args.extend(["--features", "nvme-write-reference"]);
    } else if oracle {
        args.extend(["--features", "nvme-oracle"]);
    }
    let ax88_env = env::var("KUMO_AX88_ORACLE")
        .map(Some)
        .or_else(|e| match e {
            env::VarError::NotPresent => Ok(None),
            _ => Err("KUMO_AX88_ORACLE must be UTF-8 0 or 1".to_string()),
        })?;
    if ax88_oracle_enabled(
        ax88_env.as_deref(),
        plan.hardware.board().map(|b| b.id()).unwrap_or(""),
    )? {
        args.extend(["--features", "ax88-oracle"]);
    }
    run_cargo(root, &args)?;

    let source_path = root
        .join("target")
        .join(target)
        .join("debug")
        .join(src_name);
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    // Validate EFI application for the matching arch.
    match plan.arch {
        ImageArch::Aarch64 => validate_aarch64_efi_application(&bytes)
            .map_err(|err| format!("validate {source_path:?} as AA64 EFI app: {err}"))?,
        ImageArch::X86_64 => validate_x86_64_efi_application(&bytes)
            .map_err(|err| format!("validate {source_path:?} as x64 EFI app: {err}"))?,
    }

    let staged_path = out_dir
        .join(plan.hardware.to_string())
        .join(&plan.esp_boot_path);
    if let Some(parent) = staged_path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    fs::write(&staged_path, &bytes)
        .map_err(|err| format!("write {}: {err}", staged_path.display()))?;

    Ok(Some(StagedBootloader {
        source_path,
        esp_path: plan.esp_boot_path.clone(),
        staged_path,
        byte_len: bytes.len() as u64,
        fingerprint: fnv1a64(&bytes),
    }))
}

/// Rewrite an imager ESP path (`/`-separated, relative) into the absolute backslash form
/// UEFI's file protocol expects, which is how the manifest names its files.
fn esp_uefi_path(path: &str) -> String {
    format!("\\{}", path.replace('/', "\\"))
}

/// Render the declarative boot manifest Nijigumo reads from the ESP
/// (`niji_uefi::BootConfig`). An image is built for exactly one board, so the board identity
/// is a build-time fact stamped here rather than one the kernel sniffs from present hardware
/// (DESIGN/017 §3); the loader forwards it into `BootInfo` and the kernel resolves it with
/// `kumo_bsp::Board::from_id`.
///
/// The manifest already describes the kernel/initrd/DTB the loader should take. Nijigumo still
/// reads those paths from its own constants and consumes only the fixed-size `board` and optional
/// `console-uart` policy — migrating the path reads onto the manifest is a later slice, and the
/// parser ignores keys it does not use.
fn render_boot_manifest(
    plan: &ImagePlan,
    pl011_console_base: Option<u64>,
    initrd_zstd: Option<&InitrdZstd>,
) -> String {
    let mut out =
        String::from("# KUMO boot manifest - generated by `cargo xtask image`. Do not edit.\n");
    out.push_str(&format!("kernel = {}\n", esp_uefi_path(KERNEL_ESP_PATH)));
    out.push_str(&format!("initrd = {}\n", esp_uefi_path(INITRD_ESP_PATH)));
    match &plan.dtb_path {
        Some(dtb) => out.push_str(&format!(
            "dtb = esp:{}\n",
            esp_uefi_path(&dtb.to_string_lossy())
        )),
        None => out.push_str("dtb = firmware\n"),
    }
    // x86_64 has no aarch64 BSP entry, so it stamps no board and the kernel reports it
    // unstamped — the same as before this manifest existed.
    if let Some(board) = plan.hardware.board() {
        out.push_str(&format!("board = {}\n", board.id()));
    }
    if let Some(base) = pl011_console_base {
        out.push_str(&format!("console-uart = pl011@0x{base:016x}\n"));
    }
    if let Some(z) = initrd_zstd {
        out.push_str(&format!(
            "initrd_zstd = {}\ninitrd_zstd_sha256 = {}\ninitrd_size = {}\n",
            esp_uefi_path(INITRD_ZSTD_ESP_PATH),
            z.sha256_hex,
            z.size
        ));
    }
    out
}

/// J978_r46_001: the manifest's `options = ...` line for `KUMO_BOOT_OPTIONS`, or nothing when
/// it is unset or blank. Printable ASCII on one line, no `#` (the manifest's comment mark),
/// and short enough to share the kernel's command line with a `root=` word.
fn boot_options_line(value: Option<&str>) -> Result<Option<String>, String> {
    let Some(words) = value.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    if words.len() > kumo_abi::boot::CMDLINE_MAX - 48
        || !words
            .bytes()
            .all(|b| (0x20..0x7f).contains(&b) && b != b'#')
    {
        return Err(format!(
            "KUMO_BOOT_OPTIONS must be printable ASCII without '#', at most {} bytes",
            kumo_abi::boot::CMDLINE_MAX - 48
        ));
    }
    let words: Vec<&str> = words.split_ascii_whitespace().collect();
    Ok(Some(format!("options = {}\n", words.join(" "))))
}

/// What the manifest needs to name a compressed initrd.
struct InitrdZstd {
    sha256_hex: String,
    size: u64,
    compressed_len: u64,
}

/// Write `initrd.img.zst` beside the staged initrd with the `zstd` CLI (level 19, which
/// shrank the 9.5 MB opi5 initrd to 1.7 MB; the pure-Rust encoder only has level-1-class
/// output, 4.3 MB). No `zstd` on the host, or `KUMO_INITRD_ZSTD=0`, stages the raw initrd
/// alone and the manifest names no compressed copy, which is how every image booted before.
fn stage_initrd_zstd(
    out_dir: &Path,
    plan: &ImagePlan,
    initrd: Option<&StagedSimpleAsset>,
) -> Result<Option<InitrdZstd>, String> {
    let zst_path = out_dir
        .join(plan.hardware.to_string())
        .join(INITRD_ZSTD_ESP_PATH);
    if zst_path.exists() {
        fs::remove_file(&zst_path)
            .map_err(|err| format!("remove {}: {err}", zst_path.display()))?;
    }
    let Some(initrd) = initrd else {
        return Ok(None);
    };
    match env::var("KUMO_INITRD_ZSTD").as_deref() {
        Ok("0") => return Ok(None),
        Ok("1") | Err(_) => {}
        Ok(_) => return Err("KUMO_INITRD_ZSTD must be 0 or 1".into()),
    }
    if !command_exists("zstd") {
        println!("note: zstd not found; staging the raw initrd only (brew install zstd)");
        return Ok(None);
    }
    let status = Command::new("zstd")
        .args(["-19", "-q", "-f", "-o"])
        .arg(&zst_path)
        .arg(&initrd.staged_path)
        .status()
        .map_err(|err| format!("run zstd: {err}"))?;
    if !status.success() {
        return Err(format!("zstd failed for {}", initrd.staged_path.display()));
    }
    let compressed =
        fs::read(&zst_path).map_err(|err| format!("read {}: {err}", zst_path.display()))?;
    let sha256_hex = kumo_sha256::digest(&compressed)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(Some(InitrdZstd {
        sha256_hex,
        size: initrd.byte_len,
        compressed_len: compressed.len() as u64,
    }))
}

/// j934: where the root-preparation staging leaves the manifest lines for its zstd extent file
/// (beside the ESP tree, never in it).
fn root_extent_keys_path(out_dir: &Path, plan: &ImagePlan) -> PathBuf {
    out_dir.join(format!("{}.root-extents.conf", plan.hardware))
}

/// Write the boot manifest into the staged ESP tree. Returns its staged path.
fn stage_boot_manifest(
    out_dir: &Path,
    plan: &ImagePlan,
    pl011_console_base: Option<u64>,
    initrd_zstd: Option<&InitrdZstd>,
) -> Result<PathBuf, String> {
    let staged_path = out_dir
        .join(plan.hardware.to_string())
        .join(BOOT_MANIFEST_ESP_PATH);
    if let Some(parent) = staged_path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    let mut manifest = render_boot_manifest(plan, pl011_console_base, initrd_zstd);
    if let Ok(keys) = fs::read_to_string(root_extent_keys_path(out_dir, plan)) {
        manifest.push_str(&keys);
    }
    // j933 (SH8-g, D6): a proof image names its root explicitly; default images never do.
    match env::var("KUMO_ROOT_UUID") {
        Ok(hex) if kumo_abi::boot::parse_uuid(hex.as_bytes()).is_some() => {
            manifest.push_str(&format!("root = uuid:{hex}\n"))
        }
        Ok(hex) if hex.is_empty() => {}
        Ok(_) => return Err("KUMO_ROOT_UUID must be 32 hex digits".into()),
        Err(env::VarError::NotPresent) => {}
        Err(_) => return Err("KUMO_ROOT_UUID must be UTF-8".into()),
    }
    // J978_r46_001: boot command-line words, as GRUB_CMDLINE_LINUX (`quiet`, `loglevel=3`).
    // The file on the ESP can also be edited by hand; this only seeds it at image time.
    if let Some(line) = boot_options_line(env::var("KUMO_BOOT_OPTIONS").ok().as_deref())? {
        manifest.push_str(&line);
    }
    fs::write(&staged_path, manifest)
        .map_err(|err| format!("write {}: {err}", staged_path.display()))?;
    Ok(staged_path)
}

fn stage_image_assets(
    root: &Path,
    out_dir: &Path,
    plan: &ImagePlan,
) -> Result<Vec<StagedAsset>, String> {
    let mut staged = Vec::new();

    let Some(dtb_source_path) = &plan.dtb_source_path else {
        return Ok(staged);
    };
    let Some(dtb_esp_path) = &plan.dtb_path else {
        return Err(format!(
            "hardware target '{}' has a DTB source but no ESP DTB path",
            plan.hardware
        ));
    };

    let source_path = root.join(dtb_source_path);
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    let summary = DtbSummary::parse(&bytes)
        .map_err(|err| format!("validate {} as DTB: {err}", source_path.display()))?;
    if !summary.has_compatibles(&plan.dtb_compatibles) {
        return Err(format!(
            "{} root compatibles {:?} do not satisfy {:?}",
            source_path.display(),
            summary.root_compatibles,
            plan.dtb_compatibles
        ));
    }

    let staged_path = out_dir.join(plan.hardware.to_string()).join(dtb_esp_path);
    if let Some(parent) = staged_path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    fs::write(&staged_path, &bytes)
        .map_err(|err| format!("write {}: {err}", staged_path.display()))?;

    staged.push(StagedAsset {
        source_path,
        esp_path: dtb_esp_path.clone(),
        staged_path,
        byte_len: bytes.len() as u64,
        fingerprint: fnv1a64(&bytes),
        dtb_model: summary.model,
    });

    Ok(staged)
}

fn image_manifest(
    plan: &ImagePlan,
    bootloader: Option<&StagedBootloader>,
    staged: &[StagedAsset],
) -> String {
    let mut manifest = plan.manifest();
    if let Some(asset) = bootloader {
        manifest.push_str(&format!(
            "bootloader_source_path={}\n",
            asset.source_path.display()
        ));
        manifest.push_str(&format!(
            "bootloader_esp_path={}\n",
            asset.esp_path.display()
        ));
        manifest.push_str(&format!(
            "bootloader_staged_path={}\n",
            asset.staged_path.display()
        ));
        manifest.push_str(&format!("bootloader_size={}\n", asset.byte_len));
        manifest.push_str(&format!(
            "bootloader_fingerprint=fnv1a64:{:016x}\n",
            asset.fingerprint
        ));
    }
    for asset in staged {
        manifest.push_str(&format!(
            "dtb_asset_source_path={}\n",
            asset.source_path.display()
        ));
        manifest.push_str(&format!(
            "dtb_asset_esp_path={}\n",
            asset.esp_path.display()
        ));
        manifest.push_str(&format!(
            "dtb_staged_path={}\n",
            asset.staged_path.display()
        ));
        manifest.push_str(&format!("dtb_size={}\n", asset.byte_len));
        manifest.push_str(&format!(
            "dtb_fingerprint=fnv1a64:{:016x}\n",
            asset.fingerprint
        ));
        if let Some(model) = &asset.dtb_model {
            manifest.push_str(&format!("dtb_model={model}\n"));
        }
    }
    manifest
}

#[derive(Debug)]
struct StagedKernel {
    source_path: PathBuf,
    esp_path: PathBuf,
    staged_path: PathBuf,
    byte_len: u64,
    fingerprint: u64,
    entry: u64,
}

#[derive(Debug)]
struct StagedSimpleAsset {
    esp_path: PathBuf,
    staged_path: PathBuf,
    byte_len: u64,
    fingerprint: u64,
}

fn stage_kernel(
    root: &Path,
    out_dir: &Path,
    plan: &ImagePlan,
) -> Result<Option<StagedKernel>, String> {
    let (target, features, bin_name) = match plan.arch {
        ImageArch::Aarch64 => ("aarch64-unknown-none", "arch_aarch64", "kumo-kernel"),
        ImageArch::X86_64 => ("x86_64-unknown-none", "arch_x86_64", "kumo-kernel"),
    };

    run_cargo(
        root,
        &[
            "build",
            "-p",
            "kernel",
            "--bin",
            bin_name,
            "--target",
            target,
            "--release",
            "--no-default-features",
            "--features",
            features,
        ],
    )?;

    let source_path = root
        .join("target")
        .join(target)
        .join("release")
        .join(bin_name);
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    let entry = match plan.arch {
        ImageArch::Aarch64 => validate_aarch64_kernel_elf(&bytes)
            .map_err(|err| format!("validate {} as kernel ELF: {err}", source_path.display()))?,
        ImageArch::X86_64 => validate_x86_64_kernel_elf(&bytes)
            .map_err(|err| format!("validate {} as kernel ELF: {err}", source_path.display()))?,
    };
    // Higher-half check only applies to aarch64 TTBR1.
    if plan.arch == ImageArch::Aarch64 && entry < 0xffff_0000_0000_0000 {
        return Err(format!(
            "validate {} as higher-half kernel ELF: entry {entry:#x} is not in TTBR1",
            source_path.display()
        ));
    }

    let staged_path = out_dir
        .join(plan.hardware.to_string())
        .join(KERNEL_ESP_PATH);
    if let Some(parent) = staged_path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    fs::write(&staged_path, &bytes)
        .map_err(|err| format!("write {}: {err}", staged_path.display()))?;

    Ok(Some(StagedKernel {
        source_path,
        esp_path: PathBuf::from(KERNEL_ESP_PATH),
        staged_path,
        byte_len: bytes.len() as u64,
        fingerprint: fnv1a64(&bytes),
        entry,
    }))
}

//j890
/// The RAM FAT32 image Sora serves as the `fatfs` filesystem (`bin/fat32.img`).
///
/// SH7-d2 replaced the hand-laid 2 MiB image with a builder that lays out any tree of files with
/// **VFAT long names**, because Linux programs name paths such as `/lib/ld-musl-aarch64.so.1`
/// that 8.3 cannot hold. The image sizes itself to its contents plus [`FAT_FREE_CLUSTERS`] free
/// clusters (writes under `/tmp`), and keeps every fixture the older image carried at the same
/// path: the `KUMO` label, `README.TXT` (a 128-byte entry with no data), `HELLO.TXT`,
/// `EFI/BOOT/BOOTAA64.EFI` and `SMOKE.ELF` (the SH4 spawn preview). The host tests mount the
/// result with `kumo-fatfs`'s own reader, the one that runs on target. — TEAL
///
/// Geometry: 512-byte sectors, one sector per cluster, 32 reserved sectors, two FATs, the root
/// directory at cluster 2; every file and directory is one contiguous run of clusters.
const FAT_SEC_SIZE: u16 = 512;
const FAT_RESERVED: u16 = 32;
const FAT_NUM_FATS: u8 = 2;
const FAT_SPC: u8 = 1;
const ROOT_CLUSTER: u32 = 2;
/// Free clusters left after the contents: 1 MiB, about what the old fixed image had spare.
const FAT_FREE_CLUSTERS: u32 = 2048;
const FAT_EOF: u32 = 0x0FFF_FFFF;

/// A node of the image's tree.
enum FatNode<'a> {
    Dir(Vec<(String, FatNode<'a>)>),
    File(&'a [u8]),
    /// A directory entry that claims `size` bytes but owns no cluster (the old README.TXT).
    Phantom(u32),
}

impl<'a> FatNode<'a> {
    /// Insert `bytes` at `path` (absolute, `/`-separated), creating directories on the way.
    fn insert(&mut self, path: &str, node: FatNode<'a>) {
        let FatNode::Dir(children) = self else {
            panic!("fat image: {path} lies under a file");
        };
        let path = path.trim_start_matches('/');
        let (first, rest) = match path.split_once('/') {
            Some((first, rest)) => (first, Some(rest)),
            None => (path, None),
        };
        match (children.iter().position(|(name, _)| name == first), rest) {
            (None, None) => children.push((first.to_string(), node)),
            (None, Some(rest)) => {
                children.push((first.to_string(), FatNode::Dir(Vec::new())));
                let last = children.len() - 1;
                children[last].1.insert(rest, node);
            }
            (Some(index), Some(rest)) => children[index].1.insert(rest, node),
            (Some(_), None) => panic!("fat image: {path} inserted twice"),
        }
    }
}

/// The 8.3 form a name can take exactly (upper case, at most 8.3, only valid characters), or
/// `None` when it needs a long name.
fn fat_exact_83(name: &str) -> Option<[u8; 11]> {
    let valid =
        |c: u8| c.is_ascii_uppercase() || c.is_ascii_digit() || b"$%'-_@~`!(){}^#&".contains(&c);
    let (base, ext) = match name.rsplit_once('.') {
        Some((base, ext)) => (base, ext),
        None => (name, ""),
    };
    if base.is_empty()
        || base.len() > 8
        || ext.len() > 3
        || !base.bytes().chain(ext.bytes()).all(valid)
    {
        return None;
    }
    let mut out = [b' '; 11];
    out[..base.len()].copy_from_slice(base.as_bytes());
    out[8..8 + ext.len()].copy_from_slice(ext.as_bytes());
    Some(out)
}

/// A unique `BASE~N.EXT` short alias for a long `name` among `taken`.
fn fat_alias(name: &str, taken: &[[u8; 11]]) -> [u8; 11] {
    let clean = |s: &str| -> Vec<u8> {
        s.bytes()
            .map(|c| c.to_ascii_uppercase())
            .filter(|&c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_' || c == b'-')
            .collect()
    };
    let (base, ext) = match name.rsplit_once('.') {
        Some((base, ext)) if !base.is_empty() => (clean(base), clean(ext)),
        _ => (clean(name), Vec::new()),
    };
    for n in 1..1000u32 {
        let tail = format!("~{n}");
        let keep = (8 - tail.len()).min(base.len());
        let mut out = [b' '; 11];
        let stem = if base.is_empty() {
            b"_".to_vec()
        } else {
            base[..keep].to_vec()
        };
        out[..stem.len()].copy_from_slice(&stem);
        out[stem.len()..stem.len() + tail.len()].copy_from_slice(tail.as_bytes());
        let ext_len = ext.len().min(3);
        out[8..8 + ext_len].copy_from_slice(&ext[..ext_len]);
        if !taken.contains(&out) {
            return out;
        }
    }
    panic!("fat image: no free short alias for {name}");
}

/// The VFAT checksum of a short name, stored in each of its long-name slots.
fn fat_lfn_checksum(short: &[u8; 11]) -> u8 {
    short.iter().fold(0u8, |sum, &c| {
        ((sum & 1) << 7).wrapping_add(sum >> 1).wrapping_add(c)
    })
}

/// The 32-byte directory slots naming `name` with a short entry carrying `attr`, `cluster` and
/// `size`: long-name slots first (highest order first) when the name needs them.
fn fat_dir_slots(
    name: &str,
    taken: &mut Vec<[u8; 11]>,
    attr: u8,
    cluster: u32,
    size: u32,
) -> Vec<[u8; 32]> {
    let mut slots = Vec::new();
    let short = match fat_exact_83(name) {
        Some(short) if !taken.contains(&short) => short,
        _ => {
            let alias = fat_alias(name, taken);
            let checksum = fat_lfn_checksum(&alias);
            let units: Vec<u16> = name.encode_utf16().collect();
            assert!(units.len() <= 255, "fat image: name too long: {name}");
            let count = units.len().div_ceil(13);
            for order in (1..=count).rev() {
                let mut slot = [0u8; 32];
                slot[0] = order as u8 | if order == count { 0x40 } else { 0 };
                slot[11] = 0x0F;
                slot[13] = checksum;
                let unit = |i: usize| -> u16 {
                    let at = (order - 1) * 13 + i;
                    match at.cmp(&units.len()) {
                        std::cmp::Ordering::Less => units[at],
                        std::cmp::Ordering::Equal => 0x0000,
                        std::cmp::Ordering::Greater => 0xFFFF,
                    }
                };
                let offsets = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
                for (i, &off) in offsets.iter().enumerate() {
                    slot[off..off + 2].copy_from_slice(&unit(i).to_le_bytes());
                }
                slots.push(slot);
            }
            alias
        }
    };
    taken.push(short);
    slots.push(fat_short_entry(&short, attr, cluster, size));
    slots
}

/// One 32-byte short directory entry.
fn fat_short_entry(short: &[u8; 11], attr: u8, cluster: u32, size: u32) -> [u8; 32] {
    let mut entry = [0u8; 32];
    entry[..11].copy_from_slice(short);
    entry[11] = attr;
    entry[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
    entry[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
    entry[28..32].copy_from_slice(&size.to_le_bytes());
    entry
}

/// Directory slots a node's children take (with `.`/`..` for a subdirectory), for sizing.
fn fat_dir_slot_count(children: &[(String, FatNode)], is_root: bool) -> usize {
    let mut taken = Vec::new();
    let named: usize = children
        .iter()
        .map(|(name, _)| fat_dir_slots(name, &mut taken, 0, 0, 0).len())
        .sum();
    named + if is_root { 1 } else { 2 } + 1 // label or dot entries, plus an end marker
}

/// Clusters a node and everything under it occupy.
fn fat_clusters(node: &FatNode, is_root: bool) -> u32 {
    match node {
        FatNode::Dir(children) => {
            let own =
                (fat_dir_slot_count(children, is_root) * 32).div_ceil(FAT_SEC_SIZE as usize) as u32;
            own + children
                .iter()
                .map(|(_, child)| fat_clusters(child, false))
                .sum::<u32>()
        }
        FatNode::File(bytes) => bytes.len().div_ceil(FAT_SEC_SIZE as usize) as u32,
        FatNode::Phantom(_) => 0,
    }
}

struct FatLayout {
    img: Vec<u8>,
    fat: Vec<u32>,
    next: u32,
    data_start: usize,
}

impl FatLayout {
    fn cluster_off(&self, cluster: u32) -> usize {
        (self.data_start + (cluster as usize - 2) * FAT_SPC as usize) * FAT_SEC_SIZE as usize
    }

    /// Claim `count` contiguous clusters, chained in the FAT; 0 for an empty run.
    fn claim(&mut self, count: u32) -> u32 {
        if count == 0 {
            return 0;
        }
        let first = self.next;
        for c in first..first + count {
            self.fat[c as usize] = if c + 1 == first + count {
                FAT_EOF
            } else {
                c + 1
            };
        }
        self.next += count;
        first
    }

    /// Write directory `children` into the run at `first`, laying out each child as it goes.
    fn place_dir(
        &mut self,
        children: &[(String, FatNode)],
        first: u32,
        parent: u32,
        is_root: bool,
    ) {
        let mut slots: Vec<[u8; 32]> = Vec::new();
        let mut taken = Vec::new();
        if is_root {
            let mut label = [0u8; 32];
            label[..11].copy_from_slice(b"KUMO       ");
            label[11] = 0x08;
            slots.push(label);
        } else {
            // A subdirectory opens with `.` (itself) and `..` (its parent; the root is cluster 0).
            let dotdot = if parent == ROOT_CLUSTER { 0 } else { parent };
            slots.push(fat_short_entry(b".          ", 0x10, first, 0));
            slots.push(fat_short_entry(b"..         ", 0x10, dotdot, 0));
        }
        for (name, child) in children {
            let (attr, cluster, size) = match child {
                FatNode::Dir(grand) => {
                    let own = (fat_dir_slot_count(grand, false) * 32)
                        .div_ceil(FAT_SEC_SIZE as usize) as u32;
                    let at = self.claim(own);
                    self.place_dir(grand, at, first, false);
                    (0x10, at, 0)
                }
                FatNode::File(bytes) => {
                    let at = self.claim(bytes.len().div_ceil(FAT_SEC_SIZE as usize) as u32);
                    if at != 0 {
                        let off = self.cluster_off(at);
                        self.img[off..off + bytes.len()].copy_from_slice(bytes);
                    }
                    (0x20, at, bytes.len() as u32)
                }
                FatNode::Phantom(size) => (0x20, 0, *size),
            };
            slots.extend(fat_dir_slots(name, &mut taken, attr, cluster, size));
        }
        let off = self.cluster_off(first);
        for (i, slot) in slots.iter().enumerate() {
            self.img[off + i * 32..off + i * 32 + 32].copy_from_slice(slot);
        }
        // The cluster run was zeroed, so the byte after the last slot is the end marker.
    }
}

/// The file SH7-d3a's `bigread` reads: 6 MiB and a bit (so neither its size nor its last page
/// is round), byte `i` = `(i >> 9) ^ (i * 7)` truncated to 8 bits (the probe recomputes it).
fn bigread_data() -> Vec<u8> {
    (0..(6 << 20) + 1234u64)
        .map(|i| ((i >> 9) ^ (i * 7)) as u8)
        .collect()
}

/// The 1000-byte file SH7-d2's `fileprobe` reads: byte `i` is `\n` when `i % 50 == 49`, else
/// `a + (i * 7) % 26` (the probe recomputes it).
fn fileprobe_text() -> Vec<u8> {
    (0..1000u32)
        .map(|i| {
            if i % 50 == 49 {
                b'\n'
            } else {
                b'a' + ((i * 7) % 26) as u8
            }
        })
        .collect()
}

fn build_fat32_image(smoke: &[u8], extra: &[(&str, &[u8])]) -> Vec<u8> {
    let mut root = FatNode::Dir(Vec::new());
    root.insert("/README.TXT", FatNode::Phantom(128));
    root.insert("/HELLO.TXT", FatNode::File(b"hello!"));
    root.insert("/EFI/BOOT/BOOTAA64.EFI", FatNode::File(b"esp-ok"));
    root.insert("/SMOKE.ELF", FatNode::File(smoke));
    // Without a disk root this image is `/`, and programs expect a `/tmp`. (J995_r62_001)
    root.insert("/tmp", FatNode::Dir(Vec::new()));
    for (path, bytes) in extra {
        root.insert(path, FatNode::File(bytes));
    }
    let FatNode::Dir(ref children) = root else {
        unreachable!()
    };

    let used = fat_clusters(&root, true);
    let clusters = used + FAT_FREE_CLUSTERS;
    let spf = ((clusters as usize + 2) * 4).div_ceil(FAT_SEC_SIZE as usize) as u32;
    let data_start = FAT_RESERVED as usize + FAT_NUM_FATS as usize * spf as usize;
    let total = data_start as u32 + clusters;
    let mut layout = FatLayout {
        img: vec![0u8; total as usize * FAT_SEC_SIZE as usize],
        fat: vec![0u32; clusters as usize + 2],
        next: ROOT_CLUSTER,
        data_start,
    };
    layout.fat[0] = 0x0FFF_FFF8;
    layout.fat[1] = FAT_EOF;
    let root_own = (fat_dir_slot_count(children, true) * 32).div_ceil(FAT_SEC_SIZE as usize) as u32;
    let root_first = layout.claim(root_own);
    assert_eq!(root_first, ROOT_CLUSTER);
    layout.place_dir(children, root_first, 0, true);
    assert_eq!(
        layout.next,
        ROOT_CLUSTER + used,
        "fat image: cluster accounting"
    );

    let img = &mut layout.img;
    // ---- sector 0: BPB ----
    let s = &mut img[..512];
    s[0..3].copy_from_slice(&[0xEB, 0xFE, 0x90]);
    s[3..11].copy_from_slice(b"MSDOS5.0");
    s[0x0B..0x0D].copy_from_slice(&FAT_SEC_SIZE.to_le_bytes());
    s[0x0D] = FAT_SPC;
    s[0x0E..0x10].copy_from_slice(&FAT_RESERVED.to_le_bytes());
    s[0x10] = FAT_NUM_FATS;
    s[0x15] = 0xF8;
    s[0x18..0x1A].copy_from_slice(&63u16.to_le_bytes());
    s[0x1A..0x1C].copy_from_slice(&255u16.to_le_bytes());
    s[0x20..0x24].copy_from_slice(&total.to_le_bytes());
    s[0x24..0x28].copy_from_slice(&spf.to_le_bytes());
    s[0x2C..0x30].copy_from_slice(&ROOT_CLUSTER.to_le_bytes());
    s[0x30..0x32].copy_from_slice(&1u16.to_le_bytes()); // FSInfo sector
    s[0x32..0x34].copy_from_slice(&6u16.to_le_bytes()); // backup boot sector
    s[0x40] = 0x80;
    s[0x42] = 0x29;
    s[0x43..0x47].copy_from_slice(&[0x12, 0x34, 0x56, 0x78]);
    s[0x47..0x52].copy_from_slice(b"KUMO       ");
    s[0x52..0x5A].copy_from_slice(b"FAT32   ");
    s[0x1FE..0x200].copy_from_slice(&[0x55, 0xAA]);
    // ---- sector 1: FSInfo (signatures only) ----
    img[512..516].copy_from_slice(b"RRaA");
    img[512 + 0x1E4..512 + 0x1E8].copy_from_slice(b"rrAa");
    // ---- both FATs ----
    let fat_off = FAT_RESERVED as usize * FAT_SEC_SIZE as usize;
    let fat_bytes = spf as usize * FAT_SEC_SIZE as usize;
    for copy in 0..FAT_NUM_FATS as usize {
        let base = fat_off + copy * fat_bytes;
        for (i, entry) in layout.fat.iter().enumerate() {
            img[base + i * 4..base + i * 4 + 4].copy_from_slice(&entry.to_le_bytes());
        }
    }
    layout.img
}

fn stage_initrd(out_dir: &Path, plan: &ImagePlan) -> Result<Option<StagedSimpleAsset>, String> {
    let initrd = match plan.arch {
        ImageArch::Aarch64 => {
            let sora = build_sora_image(
                &workspace_root()?,
                plan.hardware.board().map(|b| b.id()).unwrap_or(""),
            )?;
            let svc_health = build_svc_health_image(&workspace_root()?)?;
            let ttyd = build_ttyd_image(&workspace_root()?)?;
            let drv_serial = build_drv_serial_image(&workspace_root()?)?;
            let drv_fb = build_drv_fb_image(&workspace_root()?)?;
            let drv_gpu = build_drv_gpu_image(&workspace_root()?)?;
            let mali_firmware = build_mali_firmware(&workspace_root()?)?;
            let persona_payloads = build_persona_payloads(&workspace_root()?)?;
            let persona_rustc = build_persona_rustc(&workspace_root()?)?;
            let persona_link = build_persona_link(&workspace_root()?)?;
            let persona_cargo = build_persona_cargo(&workspace_root()?)?;
            let drv_i2c_hid = build_drv_i2c_hid_image(&workspace_root()?)?;
            let drv_xhci = build_drv_xhci_image(&workspace_root()?)?;
            let drv_nvme = build_drv_nvme_image(&workspace_root()?)?;
            let drv_blk = build_drv_blk_image(&workspace_root()?)?;
            let fatfs = build_fatfs_image(&workspace_root()?)?;
            // j928 (SH8-b): the RedoxFS server; `workvol` starts it for the RAM work volume.
            let redoxfsd = build_native_bin(&workspace_root()?, "redoxfsd")?;
            // j930 (SH8-d): the virtio-blk disk driver (QEMU's persistent disk).
            let drv_virtio_blk = build_native_bin(&workspace_root()?, "drv-virtio-blk")?;
            // J992_r60_001: the other virtio drivers and the Baton client, for a board that is a
            // virtual machine; real boards do not carry them.
            let mut virtual_machine = Vec::new();
            if plan
                .hardware
                .board()
                .is_some_and(|board| board.spec().virtio_mmio.is_some())
            {
                for (path, name) in [
                    (kumo_abi::DRV_VIRTIO_CONSOLE_PATH, "drv-virtio-console"),
                    (kumo_abi::DRV_VIRTIO_NET_PATH, "drv-virtio-net"),
                    (kumo_abi::DRV_VIRTIO_VSOCK_PATH, "drv-virtio-vsock"),
                    (kumo_abi::BATON_PATH, "baton"),
                ] {
                    virtual_machine.push((path, build_native_bin(&workspace_root()?, name)?));
                }
            }
            let redoxprobe = build_redoxprobe(&workspace_root()?)?;
            let identityd = build_identityd_image(&workspace_root()?)?;
            let netstack = build_native_bin(&workspace_root()?, "netstack")?;
            let netprobe = build_native_bin(&workspace_root()?, "netprobe")?;
            let actorprobe = build_native_bin(&workspace_root()?, "actorprobe")?;
            let asidpair = build_native_bin(&workspace_root()?, "asidpair")?;
            let actorcall = build_native_bin(&workspace_root()?, "actorcall")?;
            let ax4idle = build_native_bin(&workspace_root()?, "ax4idle")?;
            // computed just below, once the smoke binary is in hand
            let persona_linux_hello = build_persona_linux_hello_elf();
            let hello = build_hello_image(&workspace_root()?)?;
            let gfx_client = build_graphics_client_image(&workspace_root()?, "gfx-client")?;
            let gfx_keys = build_graphics_client_image(&workspace_root()?, "gfx-keys")?;
            let gfx_hold = build_graphics_client_image(&workspace_root()?, "gfx-hold")?;
            let bmp_view = build_graphics_client_image(&workspace_root()?, "bmp-view")?;
            let gpu_client = build_gpu_client_image(&workspace_root()?)?;
            let persona_linux_shim = build_persona_linux_shim_image(&workspace_root()?)?;
            let gpu_contain_server =
                build_gpu_contain_image(&workspace_root()?, "gpu-contain-server")?;
            let gpu_contain_client =
                build_gpu_contain_image(&workspace_root()?, "gpu-contain-client")?;
            let ls = build_ls_image(&workspace_root()?)?;
            let args = build_args_image(&workspace_root()?)?;
            let cat = build_cat_image(&workspace_root()?)?;
            let wc = build_wc_image(&workspace_root()?)?;
            let lua_repl = build_lua_repl_image(&workspace_root()?)?;
            let threads = build_threads_image(&workspace_root()?)?;
            let relibc_smoke = build_relibc_smoke_image(&workspace_root()?)?;
            let std_smoke = build_std_smoke_image(&workspace_root()?)?;
            let sdk_smoke = build_sdk_smoke_image(&workspace_root()?)?;
            let kilo = build_kilo_image(&workspace_root()?)?;
            let dmesg = build_dmesg_image(&workspace_root()?)?;
            let brush = load_optional_brush_elf(&workspace_root()?)?;
            let coreutils = load_optional_coreutils(&workspace_root()?)?;
            let coreutils_paths: Vec<(String, &str)> = coreutils
                .as_ref()
                .map(|c| {
                    c.utils
                        .iter()
                        .map(|u| (format!("/bin/{u}"), u.as_str()))
                        .collect()
                })
                .unwrap_or_default();
            let autoexec = build_autoexec()?;
            let sysctl_conf = sysctl_conf()?;
            let shadow = identity::shadow_file()?;
            // SH7-d2: the Linux tree the persona shim reads through its filesystem grant.
            // J972_r38_001 (PLAN/028 NS4): also expose the unprivileged userland tools under
            // /bin so native `brush` can launch kilo/ls/cat/args and persona-linux-shim from
            // PATH without ever receiving the raw initrd VMO (which carries etc/shadow).
            let fileprobe_txt = fileprobe_text();
            let mut linux_files: Vec<(&str, &[u8])> = persona_payloads
                .iter()
                .map(|(path, bytes)| (*path, bytes.as_slice()))
                .collect();
            linux_files.push(("/bin/m10-hello", persona_linux_hello.as_slice()));
            linux_files.push(("/bin/kilo", kilo.as_slice()));
            linux_files.push(("/bin/dmesg", dmesg.as_slice()));
            // J973_r39_001 (PLAN/029): uutils, when built, owns the names it provides; the
            // kumo-rt `ls`/`cat` stay only where it does not.
            let from_uutils = |name: &str| coreutils_paths.iter().any(|(_, u)| *u == name);
            if !from_uutils("ls") {
                linux_files.push(("/bin/ls", ls.as_slice()));
            }
            if !from_uutils("cat") {
                linux_files.push(("/bin/cat", cat.as_slice()));
            }
            linux_files.push(("/bin/args", args.as_slice()));
            linux_files.push(("/bin/persona-linux-shim", persona_linux_shim.as_slice()));
            if let Some(brush_elf) = &brush {
                linux_files.push(("/bin/brush", brush_elf.as_slice()));
            }
            if let Some(coreutils) = &coreutils {
                linux_files.push((COREUTILS_PATH, coreutils.elf.as_slice()));
                for (path, _) in &coreutils_paths {
                    linux_files.push((path.as_str(), COREUTILS_STUB));
                }
            }
            linux_files.push(("/etc/fileprobe.txt", fileprobe_txt.as_slice()));
            // SH7-d3a: the bulk-read probe's file.
            let big = bigread_data();
            linux_files.push(("/etc/big.bin", big.as_slice()));
            // SH7-d3d (j917): the opt-in rustc tree.
            if !persona_rustc.is_empty() {
                linux_files.push(("/w/add.rs", include_bytes!("../../persona/add.rs")));
            }
            for (path, bytes) in &persona_rustc {
                linux_files.push((path, bytes.as_slice()));
            }
            // j924 (SH7-f): the opt-in link set and the hello rustc links on KUMO.
            if !persona_link.is_empty() {
                linux_files.push(("/w/hello.rs", include_bytes!("../../persona/sh7f-hello.rs")));
                linux_files.push((
                    "/w/hello.args",
                    include_bytes!("../../persona/sh7f-hello.args"),
                ));
            }
            for (path, bytes) in &persona_link {
                linux_files.push((path, bytes.as_slice()));
            }
            // j925 (SH7-g): the opt-in Cargo set and its workspace.
            for (path, bytes) in &persona_cargo {
                linux_files.push((path, bytes.as_slice()));
            }
            let fat32_img = build_fat32_image(std_smoke.as_slice(), &linux_files);
            let payloadd = build_native_bin(&workspace_root()?, "payloadd")?;
            let drv_thermal = build_native_bin(&workspace_root()?, "drv-thermal")?;
            let mut files: Vec<(&str, &[u8])> = vec![
                (SORA_INIT_PATH, sora.as_slice()),
                (SVC_HEALTH_PATH, svc_health.as_slice()),
                (TTYD_PATH, ttyd.as_slice()),
                (DRV_SERIAL_PATH, drv_serial.as_slice()),
                (DRV_FB_PATH, drv_fb.as_slice()),
                (DRV_GPU_PATH, drv_gpu.as_slice()),
                (MALI_FIRMWARE_PATH, mali_firmware.as_slice()),
                (DRV_I2C_HID_PATH, drv_i2c_hid.as_slice()),
                (DRV_XHCI_PATH, drv_xhci.as_slice()),
                (DRV_NVME_PATH, drv_nvme.as_slice()),
                (DRV_BLK_PATH, drv_blk.as_slice()),
                (kumo_abi::DRV_THERMAL_PATH, drv_thermal.as_slice()),
                (FATFS_PATH, fatfs.as_slice()),
                (kumo_abi::REDOXFSD_PATH, redoxfsd.as_slice()),
                (kumo_abi::DRV_VIRTIO_BLK_PATH, drv_virtio_blk.as_slice()),
                (IDENTITYD_PATH, identityd.as_slice()),
                (kumo_abi::initrd::NETSTACK_PATH, netstack.as_slice()),
                (kumo_abi::initrd::NETPROBE_PATH, netprobe.as_slice()),
                ("bin/actorprobe", actorprobe.as_slice()),
                ("bin/asidpair", asidpair.as_slice()),
                (ACTORCALL_PATH, actorcall.as_slice()),
                (AX4IDLE_PATH, ax4idle.as_slice()),
                (FAT32_IMG_PATH, fat32_img.as_slice()),
                (
                    kumo_abi::initrd::PERSONA_LINUX_SHIM_PATH,
                    persona_linux_shim.as_slice(),
                ),
                (HELLO_PATH, hello.as_slice()),
                (GFX_CLIENT_PATH, gfx_client.as_slice()),
                (kumo_abi::initrd::GFX_KEYS_PATH, gfx_keys.as_slice()),
                (kumo_abi::initrd::GFX_HOLD_PATH, gfx_hold.as_slice()),
                (BMP_VIEW_PATH, bmp_view.as_slice()),
                (
                    "share/images/sample.bmp",
                    include_bytes!("../../userland/bmp-view/assets/sample.bmp"),
                ),
                (kumo_abi::initrd::GPU_CLIENT_PATH, gpu_client.as_slice()),
                (GPU_CONTAIN_SERVER_PATH, gpu_contain_server.as_slice()),
                (GPU_CONTAIN_CLIENT_PATH, gpu_contain_client.as_slice()),
                (LS_PATH, ls.as_slice()),
                (ARGS_PATH, args.as_slice()),
                (CAT_PATH, cat.as_slice()),
                (WC_PATH, wc.as_slice()),
                (LUA_REPL_PATH, lua_repl.as_slice()),
                (THREADS_PATH, threads.as_slice()),
                (RELIBC_SMOKE_PATH, relibc_smoke.as_slice()),
                (STD_SMOKE_PATH, std_smoke.as_slice()),
                (SDK_SMOKE_PATH, sdk_smoke.as_slice()),
                (KILO_PATH, kilo.as_slice()),
                (kumo_abi::initrd::DMESG_PATH, dmesg.as_slice()),
                (AUTOEXEC_PATH, autoexec.as_slice()),
                (HOSTNAME_PATH, identity::HOSTNAME.as_bytes()),
                (PASSWD_PATH, identity::PASSWD.as_bytes()),
                (GROUP_PATH, identity::GROUP.as_bytes()),
                (SHADOW_PATH, shadow.as_bytes()),
                (SYSCTL_CONF_PATH, sysctl_conf.as_slice()),
                (kumo_abi::PAYLOADD_PATH, payloadd.as_slice()),
            ];
            for (path, elf) in &virtual_machine {
                files.push((path, elf.as_slice()));
            }
            if let Some(probe) = &redoxprobe {
                files.push((kumo_abi::REDOXPROBE_PATH, probe.as_slice()));
            }
            if let Some(brush) = &brush {
                files.push((kumo_abi::BRUSH_PATH, brush.as_slice()));
            }
            split_payload(out_dir, plan, files)?
        }
        ImageArch::X86_64 => build_x86_initrd(&workspace_root()?)?,
    };

    let staged_path = out_dir
        .join(plan.hardware.to_string())
        .join(INITRD_ESP_PATH);
    if let Some(parent) = staged_path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    fs::write(&staged_path, &initrd)
        .map_err(|err| format!("write {}: {err}", staged_path.display()))?;

    Ok(Some(StagedSimpleAsset {
        esp_path: PathBuf::from(INITRD_ESP_PATH),
        staged_path,
        byte_len: initrd.len() as u64,
        fingerprint: fnv1a64(&initrd),
    }))
}

/// PROPOSAL/025 N3, opt-in (`KUMO_PAYLOAD_SPLIT=1`): these move out of the boot initrd into
/// `EFI/KUMO/payload.img`, which `payload fetch` brings over the AX88 after boot. Nothing the
/// boot itself launches is here; the default build keeps everything in the boot set.
const PAYLOAD_DEFERRED: &[&str] = &[
    KILO_PATH,
    BMP_VIEW_PATH,
    "share/images/sample.bmp",
    STD_SMOKE_PATH,
    SDK_SMOKE_PATH,
    RELIBC_SMOKE_PATH,
    THREADS_PATH,
    ARGS_PATH,
];
const PAYLOAD_ESP_PATH: &str = "EFI/KUMO/payload.img";

/// Build the boot initrd from `files`, splitting off the payload archive when asked. The split
/// writes payload.img beside the initrd, pins it in the boot set (`etc/payload`: name, size,
/// SHA-256) and replaces the autoexec with one that runs only boot-set programs.
/// `KUMO_PAYLOAD_SERVER=<ip>` adds `payload fetch <ip>` plus the J845 late-wave trigger.
fn split_payload(
    out_dir: &Path,
    plan: &ImagePlan,
    files: Vec<(&str, &[u8])>,
) -> Result<Vec<u8>, String> {
    let payload_path = out_dir
        .join(plan.hardware.to_string())
        .join(PAYLOAD_ESP_PATH);
    if payload_path.exists() {
        fs::remove_file(&payload_path)
            .map_err(|err| format!("remove {}: {err}", payload_path.display()))?;
    }
    match env::var("KUMO_PAYLOAD_SPLIT").as_deref() {
        Ok("1") => {}
        Ok("0") | Err(_) => return build_initrd(&files),
        Ok(_) => return Err("KUMO_PAYLOAD_SPLIT must be 0 or 1".into()),
    }
    let (payload, boot): (Vec<_>, Vec<_>) = files
        .into_iter()
        .partition(|(path, _)| PAYLOAD_DEFERRED.contains(path));
    let payload_img = build_initrd(&payload)?;
    if let Some(parent) = payload_path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    fs::write(&payload_path, &payload_img)
        .map_err(|err| format!("write {}: {err}", payload_path.display()))?;
    let sha: String = kumo_sha256::digest(&payload_img)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let pin = format!(
        "name = {PAYLOAD_ESP_PATH}\nsize = {}\nsha256 = {sha}\n",
        payload_img.len()
    );
    let mut autoexec = String::from(
        "# KUMO autoexec (payload split): boot-set programs only; the rest arrive with `payload`\n\
         echo kumo autoexec online\n\
         ls\n\
         run hello\n",
    );
    if let Ok(server) = env::var("KUMO_PAYLOAD_SERVER") {
        // The fetch returns at once; the fast-failing ping is J845's late-wave trigger (the
        // NIC starts only after a foreground autoexec child exits).
        autoexec.push_str(&format!(
            "payload fetch {server}\nnet netprobe ping {server} 1 1\n"
        ));
    }
    let mut boot: Vec<(&str, &[u8])> = boot
        .into_iter()
        .filter(|(path, _)| *path != AUTOEXEC_PATH)
        .collect();
    boot.push((AUTOEXEC_PATH, autoexec.as_bytes()));
    boot.push((kumo_abi::PAYLOAD_PIN_PATH, pin.as_bytes()));
    let boot_img = build_initrd(&boot)?;
    println!(
        "payload split: boot initrd {} bytes ({} entries), payload {} bytes ({} entries)",
        boot_img.len(),
        boot.len(),
        payload_img.len(),
        payload.len()
    );
    Ok(boot_img)
}

fn net_restart_proof_enabled(value: Option<&str>, board: &str) -> Result<bool, String> {
    match value {
        None | Some("0") => Ok(false),
        Some("1") if board == "qemu-virt-aarch64" => Ok(true),
        Some("1") => Err("netstack restart proof requires the QEMU target".into()),
        _ => Err("KUMO_NET_RESTART_PROOF must be 0 or 1".into()),
    }
}

fn build_sora_image(root: &Path, board: &str) -> Result<Vec<u8>, String> {
    let mut args = vec![
        "build",
        "-p",
        "sora",
        "--bin",
        "sora",
        "--target",
        "aarch64-unknown-none",
        "--release",
    ];
    if nvme_write_proof_enabled(board)? {
        args.extend(["--features", "nvme-write-proof"]);
    }
    let proof = match env::var("KUMO_NET_RESTART_PROOF") {
        Ok(value) => Some(value),
        Err(env::VarError::NotPresent) => None,
        Err(_) => return Err("KUMO_NET_RESTART_PROOF must be UTF-8 0 or 1".into()),
    };
    if net_restart_proof_enabled(proof.as_deref(), board)? {
        args.extend(["--features", "netstack-restart-proof"]);
    }
    // j929 (SH8-c): the RedoxFS proof image carries the probe and the crash word together.
    if env::var("KUMO_REDOXPROBE").as_deref() == Ok("1") {
        args.extend(["--features", "fsd-crash-proof"]);
    }
    run_cargo(root, &args)?;

    let source_path = root
        .join("target/aarch64-unknown-none/release")
        .join("sora");
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    validate_aarch64_kernel_elf(&bytes)
        .map_err(|err| format!("validate {} as Sora ELF: {err}", source_path.display()))?;
    Ok(bytes)
}

fn build_svc_health_image(root: &Path) -> Result<Vec<u8>, String> {
    run_cargo(
        root,
        &[
            "build",
            "-p",
            "svc-health",
            "--bin",
            "svc-health",
            "--target",
            "aarch64-unknown-none",
            "--release",
        ],
    )?;

    let source_path = root
        .join("target/aarch64-unknown-none/release")
        .join("svc-health");
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    validate_aarch64_kernel_elf(&bytes).map_err(|err| {
        format!(
            "validate {} as svc-health ELF: {err}",
            source_path.display()
        )
    })?;
    Ok(bytes)
}

fn build_ttyd_image(root: &Path) -> Result<Vec<u8>, String> {
    run_cargo(
        root,
        &[
            "build",
            "-p",
            "ttyd",
            "--bin",
            "ttyd",
            "--target",
            "aarch64-unknown-none",
            "--release",
        ],
    )?;

    let source_path = root
        .join("target/aarch64-unknown-none/release")
        .join("ttyd");
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    validate_aarch64_kernel_elf(&bytes)
        .map_err(|err| format!("validate {} as ttyd ELF: {err}", source_path.display()))?;
    Ok(bytes)
}

/// J978_r46_001: the image's `/etc/sysctl.conf`. By default a commented file that sets
/// nothing, as a fresh Linux install ships; `KUMO_SYSCTL_CONF=<file>` stages that file
/// instead (e.g. one holding `kernel.printk = 4 4 1 7` for a quiet console).
const DEFAULT_SYSCTL_CONF: &str = "\
# /etc/sysctl.conf - kernel parameters Sora applies at boot (systemd-sysctl's syntax).
# Lines are `key = value`; '#' and ';' start comments. KUMO honors:
#
#   kernel.printk = CONSOLE [DEFAULT MIN BOOT]
#       The console log level, with Linux's meaning: messages more urgent than
#       CONSOLE reach the screen; every message is kept for `dmesg`. 4 shows errors
#       and worse (Linux `quiet`), 5 adds warnings (KUMO's default), 8 shows all.
#       Only the first number is used. It overrides `quiet`/`loglevel=` given on the
#       boot command line (Nijigumo's `options` key).
#
#kernel.printk = 4 4 1 7
";

fn sysctl_conf() -> Result<Vec<u8>, String> {
    match env::var_os("KUMO_SYSCTL_CONF") {
        Some(path) if !path.is_empty() => fs::read(&path)
            .map_err(|err| format!("KUMO_SYSCTL_CONF {}: {err}", Path::new(&path).display())),
        _ => Ok(DEFAULT_SYSCTL_CONF.as_bytes().to_vec()),
    }
}

//J985_r52_001
/// The image's `etc/autoexec`: shell command lines Sora runs once at boot, before the first
/// prompt, through the same `eval_command` as typed input (`kumoza::autoexec_lines`: `#`
/// comments and blank lines skipped). PLAN/032 D3: by default a commented file that runs
/// nothing, like `rc.local`; the boot proofs it used to run (`ls`, `run hello`, the relibc and
/// std smokes) are commands a proof passes as `KUMO_AUTOEXEC=<file>`, staged instead. It stays
/// short because several proofs append to it under a 256-byte budget. — TEAL
const DEFAULT_AUTOEXEC: &str = "\
# /etc/autoexec - shell commands Sora runs once at boot, before the first
# prompt (like rc.local). '#' starts a comment. Runs nothing by default.
";

fn build_autoexec() -> Result<Vec<u8>, String> {
    match env::var_os("KUMO_AUTOEXEC") {
        Some(path) if !path.is_empty() => fs::read(&path)
            .map_err(|err| format!("KUMO_AUTOEXEC {}: {err}", Path::new(&path).display())),
        _ => Ok(DEFAULT_AUTOEXEC.as_bytes().to_vec()),
    }
}

fn build_hello_image(root: &Path) -> Result<Vec<u8>, String> {
    run_cargo(
        root,
        &[
            "build",
            "-p",
            "hello",
            "--bin",
            "hello",
            "--target",
            "aarch64-unknown-none",
            "--release",
        ],
    )?;

    let source_path = root
        .join("target/aarch64-unknown-none/release")
        .join("hello");
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    validate_aarch64_kernel_elf(&bytes)
        .map_err(|err| format!("validate {} as hello ELF: {err}", source_path.display()))?;
    Ok(bytes)
}

fn build_graphics_client_image(root: &Path, program: &str) -> Result<Vec<u8>, String> {
    run_cargo(
        root,
        &[
            "build",
            "-p",
            program,
            "--bin",
            program,
            "--target",
            "aarch64-unknown-none",
            "--release",
        ],
    )?;

    let source_path = root
        .join("target/aarch64-unknown-none/release")
        .join(program);
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    validate_aarch64_kernel_elf(&bytes)
        .map_err(|err| format!("validate {} as {program} ELF: {err}", source_path.display()))?;
    Ok(bytes)
}

/// SH7: the persona-linux shim, linked high (0x1c00_0000) so a Linux image can sit low.
fn build_persona_linux_shim_image(root: &Path) -> Result<Vec<u8>, String> {
    run_cargo(
        root,
        &[
            "build",
            "-p",
            "persona-linux-shim",
            "--bin",
            "persona-linux-shim",
            "--target",
            "aarch64-unknown-none",
            "--release",
        ],
    )?;
    let path = root.join("target/aarch64-unknown-none/release/persona-linux-shim");
    let bytes = fs::read(&path).map_err(|err| format!("read {}: {err}", path.display()))?;
    validate_aarch64_kernel_elf(&bytes).map_err(|err| {
        format!(
            "validate {} as persona-linux-shim ELF: {err}",
            path.display()
        )
    })?;
    Ok(bytes)
}

fn build_gpu_client_image(root: &Path) -> Result<Vec<u8>, String> {
    run_cargo(
        root,
        &[
            "build",
            "-p",
            "gpu-client",
            "--bin",
            "gpu-client",
            "--target",
            "aarch64-unknown-none",
            "--release",
        ],
    )?;
    let path = root.join("target/aarch64-unknown-none/release/gpu-client");
    let bytes = fs::read(&path).map_err(|err| format!("read {}: {err}", path.display()))?;
    validate_aarch64_kernel_elf(&bytes)
        .map_err(|err| format!("validate {} as gpu-client ELF: {err}", path.display()))?;
    Ok(bytes)
}

/// G8d-a's QEMU-only fake session pair, built from one package with two binaries.
fn build_gpu_contain_image(root: &Path, program: &str) -> Result<Vec<u8>, String> {
    run_cargo(
        root,
        &[
            "build",
            "-p",
            "gpu-contain",
            "--bin",
            program,
            "--target",
            "aarch64-unknown-none",
            "--release",
        ],
    )?;
    let path = root
        .join("target/aarch64-unknown-none/release")
        .join(program);
    let bytes = fs::read(&path).map_err(|err| format!("read {}: {err}", path.display()))?;
    validate_aarch64_kernel_elf(&bytes)
        .map_err(|err| format!("validate {} as {program} ELF: {err}", path.display()))?;
    Ok(bytes)
}

fn build_x86_hello_image(root: &Path) -> Result<Vec<u8>, String> {
    run_cargo(
        root,
        &[
            "build",
            "-p",
            "hello",
            "--bin",
            "hello",
            "--target",
            "x86_64-unknown-none",
            "--release",
        ],
    )?;

    let source_path = root
        .join("target/x86_64-unknown-none/release")
        .join("hello");
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    validate_x86_64_kernel_elf(&bytes)
        .map_err(|err| format!("validate {} as hello ELF: {err}", source_path.display()))?;
    Ok(bytes)
}

/// j911 (PLAN/026 U1): Sora for AMD64. kumo-rt's syscall wrappers and Sora's `_start` now have
/// x86 forms, so this is the whole supervisor (arm64-sized), linked fixed-address by Sora's
/// build.rs. The x86 initrds carry it as `bin/sora`; the first-light harness still only runs
/// `bin/hello` until U2 starts Sora.
fn build_x86_sora_image(root: &Path) -> Result<Vec<u8>, String> {
    let mut args = vec![
        "build",
        "-p",
        "sora",
        "--bin",
        "sora",
        "--target",
        "x86_64-unknown-none",
        "--release",
    ];
    // As on arm64: the proof image carries the probe and the crash words together.
    if redoxprobe_wanted()? {
        args.extend(["--features", "fsd-crash-proof"]);
    }
    run_cargo(root, &args)?;
    let source_path = root.join("target/x86_64-unknown-none/release").join("sora");
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    validate_x86_64_kernel_elf(&bytes)
        .map_err(|err| format!("validate {} as x86 Sora ELF: {err}", source_path.display()))?;
    Ok(bytes)
}

/// j913 (PLAN/026 U3a): build one native KUMO program for AMD64 (its build.rs links it with the
/// x86 user script) and check it is an x86_64 ELF.
fn build_x86_user_bin(root: &Path, package: &str) -> Result<Vec<u8>, String> {
    run_cargo(
        root,
        &[
            "build",
            "-p",
            package,
            "--bin",
            package,
            "--target",
            "x86_64-unknown-none",
            "--release",
        ],
    )?;
    let source_path = root
        .join("target/x86_64-unknown-none/release")
        .join(package);
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    validate_x86_64_kernel_elf(&bytes).map_err(|err| {
        format!(
            "validate {} as x86 {package} ELF: {err}",
            source_path.display()
        )
    })?;
    Ok(bytes)
}

/// The AMD64 boot initrd: the first-light program, the supervisor and (j913, U3a) the
/// architecture-neutral services Sora starts — svc-health, ttyd, drv-blk + fatfs over a FAT32
/// image, identityd and its files, the Lua REPL and the small tools; and the VirtIO drivers with
/// what they serve (redoxfsd, netstack, netprobe, baton). Board drivers (Mali, xHCI, NVMe, I2C-HID,
/// thermal, PL011, AX88), the graphics clients, relibc/std programs and the Linux persona stay
/// arm64-only for now.
fn build_x86_initrd(root: &Path) -> Result<Vec<u8>, String> {
    let hello = build_x86_hello_image(root)?;
    let sora = build_x86_sora_image(root)?;
    let svc_health = build_x86_user_bin(root, "svc-health")?;
    let ttyd = build_x86_user_bin(root, "ttyd")?;
    let drv_blk = build_x86_user_bin(root, "drv-blk")?;
    let drv_virtio_blk = build_x86_user_bin(root, "drv-virtio-blk")?;
    let drv_virtio_console = build_x86_user_bin(root, "drv-virtio-console")?;
    let drv_virtio_net = build_x86_user_bin(root, "drv-virtio-net")?;
    let drv_virtio_vsock = build_x86_user_bin(root, "drv-virtio-vsock")?;
    let baton = build_x86_user_bin(root, "baton")?;
    let netstack = build_x86_user_bin(root, "netstack")?;
    let netprobe = build_x86_user_bin(root, "netprobe")?;
    let fatfs = build_x86_user_bin(root, "fatfs")?;
    let redoxfsd = build_x86_user_bin(root, "redoxfsd")?;
    let redoxprobe = if redoxprobe_wanted()? {
        Some(build_x86_user_bin(root, "redoxprobe")?)
    } else {
        None
    };
    let identityd = build_x86_user_bin(root, "identityd")?;
    let lua_repl = build_x86_user_bin(root, "lua-repl")?;
    let ls = build_x86_user_bin(root, "ls")?;
    let args = build_x86_user_bin(root, "args")?;
    let cat = build_x86_user_bin(root, "cat")?;
    let wc = build_x86_user_bin(root, "wc")?;
    let shadow = identity::shadow_file()?;
    let sysctl_conf = sysctl_conf()?;
    let fat32_img = build_fat32_image(hello.as_slice(), &[]);
    let mut files = vec![
        // The shared block POST reads the first entry's path as bin/sora. — MILVUS
        (kumo_abi::SORA_INIT_PATH, sora.as_slice()),
        (HELLO_PATH, hello.as_slice()),
        (SVC_HEALTH_PATH, svc_health.as_slice()),
        (TTYD_PATH, ttyd.as_slice()),
        (DRV_BLK_PATH, drv_blk.as_slice()),
        (kumo_abi::DRV_VIRTIO_BLK_PATH, drv_virtio_blk.as_slice()),
        (
            kumo_abi::DRV_VIRTIO_CONSOLE_PATH,
            drv_virtio_console.as_slice(),
        ),
        (kumo_abi::DRV_VIRTIO_NET_PATH, drv_virtio_net.as_slice()),
        (kumo_abi::DRV_VIRTIO_VSOCK_PATH, drv_virtio_vsock.as_slice()),
        (kumo_abi::BATON_PATH, baton.as_slice()),
        (kumo_abi::initrd::NETSTACK_PATH, netstack.as_slice()),
        (kumo_abi::initrd::NETPROBE_PATH, netprobe.as_slice()),
        (FATFS_PATH, fatfs.as_slice()),
        (kumo_abi::REDOXFSD_PATH, redoxfsd.as_slice()),
        (FAT32_IMG_PATH, fat32_img.as_slice()),
        (IDENTITYD_PATH, identityd.as_slice()),
        (LUA_REPL_PATH, lua_repl.as_slice()),
        (LS_PATH, ls.as_slice()),
        (ARGS_PATH, args.as_slice()),
        (CAT_PATH, cat.as_slice()),
        (WC_PATH, wc.as_slice()),
        (HOSTNAME_PATH, identity::HOSTNAME.as_bytes()),
        (PASSWD_PATH, identity::PASSWD.as_bytes()),
        (GROUP_PATH, identity::GROUP.as_bytes()),
        (SHADOW_PATH, shadow.as_bytes()),
        (SYSCTL_CONF_PATH, sysctl_conf.as_slice()),
    ];
    if let Some(probe) = &redoxprobe {
        files.push((kumo_abi::REDOXPROBE_PATH, probe.as_slice()));
    }
    build_initrd(&files)
}

fn build_x86_multiboot_initrd(root: &Path) -> Result<PathBuf, String> {
    let initrd = build_x86_initrd(root)?;
    let hello_file = kumo_abi::find_file(&initrd, HELLO_PATH)
        .map_err(|err| format!("validate x86 initrd: {err:?}"))?
        .ok_or_else(|| format!("x86 initrd is missing {HELLO_PATH}"))?;
    validate_x86_64_kernel_elf(hello_file.bytes)
        .map_err(|err| format!("validate x86 initrd {HELLO_PATH}: {err}"))?;

    let path = root.join(X86_MULTIBOOT_INITRD_PATH);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    fs::write(&path, initrd).map_err(|err| format!("write {}: {err}", path.display()))?;
    Ok(path)
}

fn build_ls_image(root: &Path) -> Result<Vec<u8>, String> {
    run_cargo(
        root,
        &[
            "build",
            "-p",
            "ls",
            "--bin",
            "ls",
            "--target",
            "aarch64-unknown-none",
            "--release",
        ],
    )?;

    let source_path = root.join("target/aarch64-unknown-none/release").join("ls");
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    validate_aarch64_kernel_elf(&bytes)
        .map_err(|err| format!("validate {} as ls ELF: {err}", source_path.display()))?;
    Ok(bytes)
}

fn build_args_image(root: &Path) -> Result<Vec<u8>, String> {
    run_cargo(
        root,
        &[
            "build",
            "-p",
            "args",
            "--bin",
            "args",
            "--target",
            "aarch64-unknown-none",
            "--release",
        ],
    )?;

    let source_path = root
        .join("target/aarch64-unknown-none/release")
        .join("args");
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    validate_aarch64_kernel_elf(&bytes)
        .map_err(|err| format!("validate {} as args ELF: {err}", source_path.display()))?;
    Ok(bytes)
}

fn build_cat_image(root: &Path) -> Result<Vec<u8>, String> {
    run_cargo(
        root,
        &[
            "build",
            "-p",
            "cat",
            "--bin",
            "cat",
            "--target",
            "aarch64-unknown-none",
            "--release",
        ],
    )?;

    let source_path = root.join("target/aarch64-unknown-none/release").join("cat");
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    validate_aarch64_kernel_elf(&bytes)
        .map_err(|err| format!("validate {} as cat ELF: {err}", source_path.display()))?;
    Ok(bytes)
}

fn build_wc_image(root: &Path) -> Result<Vec<u8>, String> {
    run_cargo(
        root,
        &[
            "build",
            "-p",
            "wc",
            "--bin",
            "wc",
            "--target",
            "aarch64-unknown-none",
            "--release",
        ],
    )?;

    let source_path = root.join("target/aarch64-unknown-none/release").join("wc");
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    validate_aarch64_kernel_elf(&bytes)
        .map_err(|err| format!("validate {} as wc ELF: {err}", source_path.display()))?;
    Ok(bytes)
}

fn build_threads_image(root: &Path) -> Result<Vec<u8>, String> {
    run_cargo(
        root,
        &[
            "build",
            "-p",
            "threads",
            "--bin",
            "threads",
            "--target",
            "aarch64-unknown-none",
            "--release",
        ],
    )?;
    let source_path = root
        .join("target/aarch64-unknown-none/release")
        .join("threads");
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    validate_aarch64_kernel_elf(&bytes)
        .map_err(|err| format!("validate {} as threads ELF: {err}", source_path.display()))?;
    Ok(bytes)
}

fn build_kilo_image(root: &Path) -> Result<Vec<u8>, String> {
    // The sysroot must exist before any C port compiles; `relibc-headers.sh` builds it and
    // is already run for the smoke, so this only links.
    run_tool(
        root,
        "sh",
        &["scripts/kumo-cc.sh", "target/kilo/kilo", KILO_SOURCE],
    )?;
    let source_path = root.join("target/kilo/kilo");
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    validate_aarch64_kernel_elf(&bytes)
        .map_err(|err| format!("validate {} as kilo ELF: {err}", source_path.display()))?;
    Ok(bytes)
}

/// J986_r53_001: `/bin/dmesg`, built like kilo (the sysroot already exists). — TEAL
fn build_dmesg_image(root: &Path) -> Result<Vec<u8>, String> {
    run_tool(
        root,
        "sh",
        &["scripts/kumo-cc.sh", "target/dmesg/dmesg", DMESG_SOURCE],
    )?;
    let source_path = root.join("target/dmesg/dmesg");
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    validate_aarch64_kernel_elf(&bytes)
        .map_err(|err| format!("validate {} as dmesg ELF: {err}", source_path.display()))?;
    Ok(bytes)
}

/// PLAN/028 NS3/NS4: load a built native `brush` ELF for `bin/brush`.
/// - `KUMO_BRUSH_ELF=none` or `0`: omit `bin/brush` (used by lean SDK boot images).
/// - `KUMO_BRUSH_ELF=<path>`: validate and stage `<path>`.
/// - Unset: automatically stage `build/brush/brush.elf` when present (built by
///   `scripts/build-brush.sh`); otherwise omit so Sora falls back to `kumoza`. — PEREGRINE
fn load_optional_brush_elf(root: &Path) -> Result<Option<Vec<u8>>, String> {
    let path = match env::var("KUMO_BRUSH_ELF") {
        Ok(value) if value == "none" || value == "0" => return Ok(None),
        Ok(value) if !value.is_empty() => PathBuf::from(value),
        Ok(_) | Err(env::VarError::NotPresent) => {
            let default = root.join("build/brush/brush.elf");
            if default.is_file() {
                default
            } else {
                return Ok(None);
            }
        }
        Err(env::VarError::NotUnicode(_)) => {
            return Err("KUMO_BRUSH_ELF is not valid UTF-8".into());
        }
    };
    let bytes =
        fs::read(&path).map_err(|err| format!("read KUMO_BRUSH_ELF {}: {err}", path.display()))?;
    validate_aarch64_kernel_elf(&bytes)
        .map_err(|err| format!("validate KUMO_BRUSH_ELF {}: {err}", path.display()))?;
    Ok(Some(bytes))
}

/// J973_r39_001 (PLAN/029): where the uutils multicall binary lives in the RAM FAT image.
/// `/initrd/bin` is the read-only mount every brush session (and its children) receives,
/// whether `/` is that image or a RedoxFS root.
const COREUTILS_PATH: &str = "/bin/coreutils";
/// Each utility is a `#!` stub: relibc's spawn runs `/initrd/bin/coreutils /bin/<name> ...`
/// and the multicall dispatches on the stub's file name. FAT has no symlinks.
const COREUTILS_STUB: &[u8] = b"#!/initrd/bin/coreutils\n";

/// The uutils multicall binary and the utility names compiled into it.
struct Coreutils {
    elf: Vec<u8>,
    utils: Vec<String>,
}

/// PLAN/029: load `scripts/build-uutils.sh`'s output (`coreutils.elf` + `utils.txt`).
/// - `KUMO_UUTILS_DIR=none` or `0`: omit (lean SDK boot images).
/// - `KUMO_UUTILS_DIR=<dir>`: stage that directory's build; it must be complete.
/// - Unset: stage `build/uutils/` when present; otherwise omit. — TEAL
fn load_optional_coreutils(root: &Path) -> Result<Option<Coreutils>, String> {
    let dir = match env::var("KUMO_UUTILS_DIR") {
        Ok(value) if value == "none" || value == "0" => return Ok(None),
        Ok(value) if !value.is_empty() => PathBuf::from(value),
        Ok(_) | Err(env::VarError::NotPresent) => {
            let default = root.join("build/uutils");
            if default.join("coreutils.elf").is_file() {
                default
            } else {
                return Ok(None);
            }
        }
        Err(env::VarError::NotUnicode(_)) => {
            return Err("KUMO_UUTILS_DIR is not valid UTF-8".into());
        }
    };
    let elf_path = dir.join("coreutils.elf");
    let elf = fs::read(&elf_path)
        .map_err(|err| format!("read KUMO_UUTILS_DIR {}: {err}", elf_path.display()))?;
    validate_aarch64_kernel_elf(&elf)
        .map_err(|err| format!("validate {}: {err}", elf_path.display()))?;
    let list_path = dir.join("utils.txt");
    let list = fs::read_to_string(&list_path)
        .map_err(|err| format!("read {}: {err}", list_path.display()))?;
    let utils =
        parse_coreutils_list(&list).map_err(|err| format!("{}: {err}", list_path.display()))?;
    Ok(Some(Coreutils { elf, utils }))
}

/// One utility name per line; each must be a plain file name.
fn parse_coreutils_list(list: &str) -> Result<Vec<String>, String> {
    let mut utils = Vec::new();
    for name in list.lines() {
        let plain = !name.is_empty()
            && name.len() <= 64
            && name != "."
            && name != ".."
            && name != "coreutils"
            && name
                .bytes()
                .all(|b| b.is_ascii_graphic() && b != b'/' && b != b'\\');
        if !plain {
            return Err(format!("bad utility name {name:?}"));
        }
        if utils.iter().any(|u: &String| u.eq_ignore_ascii_case(name)) {
            return Err(format!(
                "duplicate utility name {name:?} (FAT is case-insensitive)"
            ));
        }
        utils.push(name.to_owned());
    }
    if utils.is_empty() {
        return Err("no utilities".into());
    }
    Ok(utils)
}

fn build_relibc_smoke_image(root: &Path) -> Result<Vec<u8>, String> {
    // j511: the smoke `#include`s KUMO's own headers now, so the sysroot must be built
    // before it can be compiled. `relibc-headers.sh` runs `relibc-check.sh` itself, so
    // every source and toolchain identity check still gates this.
    run_tool(root, "sh", &["scripts/relibc-headers.sh"])?;
    let source_path = root.join("target/relibc-smoke/relibc-smoke");
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    validate_aarch64_kernel_elf(&bytes).map_err(|err| {
        format!(
            "validate {} as relibc smoke ELF: {err}",
            source_path.display()
        )
    })?;
    Ok(bytes)
}

fn build_std_smoke_image(root: &Path) -> Result<Vec<u8>, String> {
    // The Rust std gate (DESIGN/008 I-b): scripts/rust-std-check.sh stages the pinned
    // nightly's library tree, admits kumo into the linux arms, and builds the smoke with
    // -Z build-std against relibc's archive.
    run_tool(root, "sh", &["scripts/rust-std-check.sh"])?;
    let source_path = root.join("target/rust-std-smoke/aarch64-unknown-kumo/release/std-smoke");
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    validate_aarch64_kernel_elf(&bytes)
        .map_err(|err| format!("validate {} as std-smoke ELF: {err}", source_path.display()))?;
    Ok(bytes)
}

fn build_sdk_smoke_image(root: &Path) -> Result<Vec<u8>, String> {
    // SH0 (PLAN/022): the consumer proof builds against the prebuilt sysroot with no
    // -Z build-std. A clean checkout grows the sysroot first; the driver is idempotent.
    let sysroot = root.join("build/sysroot/aarch64-unknown-kumo");
    // j897: the sysroot carries a copy of relibc's libc.a, and the image build rebuilds
    // relibc first. A copy that no longer matches is reinstalled, or a relibc fix never
    // reaches sdk-smoke (it kept aborting at std start-up after /dev/null landed).
    let built_libc = fs::read(root.join("target/kumo-sysroot/lib/libc.a")).ok();
    let installed_libc = fs::read(sysroot.join("share/kumo/libc.a")).ok();
    if !sysroot.join("manifest.json").is_file()
        || (built_libc.is_some() && built_libc != installed_libc)
    {
        run_tool(root, "sh", &["scripts/rust-sysroot.sh"])?;
    }
    run_tool(root, "sh", &["scripts/kumo-rust-build.sh"])?;
    let source_path = root.join("target/sdk-smoke/aarch64-unknown-kumo/release/sdk-smoke");
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    validate_aarch64_kernel_elf(&bytes)
        .map_err(|err| format!("validate {} as sdk-smoke ELF: {err}", source_path.display()))?;
    Ok(bytes)
}

fn build_lua_repl_image(root: &Path) -> Result<Vec<u8>, String> {
    run_cargo(
        root,
        &[
            "build",
            "-p",
            "lua-repl",
            "--bin",
            "lua-repl",
            "--target",
            "aarch64-unknown-none",
            "--release",
        ],
    )?;

    let source_path = root
        .join("target/aarch64-unknown-none/release")
        .join("lua-repl");
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    validate_aarch64_kernel_elf(&bytes)
        .map_err(|err| format!("validate {} as lua-repl ELF: {err}", source_path.display()))?;
    Ok(bytes)
}

fn build_drv_serial_image(root: &Path) -> Result<Vec<u8>, String> {
    run_cargo(
        root,
        &[
            "build",
            "-p",
            "drv-serial",
            "--bin",
            "drv-serial",
            "--target",
            "aarch64-unknown-none",
            "--release",
        ],
    )?;

    let source_path = root
        .join("target/aarch64-unknown-none/release")
        .join("drv-serial");
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    validate_aarch64_kernel_elf(&bytes).map_err(|err| {
        format!(
            "validate {} as drv-serial ELF: {err}",
            source_path.display()
        )
    })?;
    Ok(bytes)
}

fn build_drv_fb_image(root: &Path) -> Result<Vec<u8>, String> {
    run_cargo(
        root,
        &[
            "build",
            "-p",
            "drv-fb",
            "--bin",
            "drv-fb",
            "--target",
            "aarch64-unknown-none",
            "--release",
        ],
    )?;

    let source_path = root
        .join("target/aarch64-unknown-none/release")
        .join("drv-fb");
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    validate_aarch64_kernel_elf(&bytes)
        .map_err(|err| format!("validate {} as drv-fb ELF: {err}", source_path.display()))?;
    Ok(bytes)
}

/// The vendored Arm Mali CSF firmware (PLAN/013 decision 1): read from the tree so the initrd
/// carries exactly the bytes the licence in `firmware/` covers. — TIMBERDOODLE
fn build_mali_firmware(root: &Path) -> Result<Vec<u8>, String> {
    let path = root.join("firmware/mali_csffw.bin");
    fs::read(&path).map_err(|err| format!("read {}: {err}", path.display()))
}

//j888
//j890
/// The vendored Linux-side persona payloads (persona/, rebuilt by scripts/persona-payloads.sh from
/// a pinned Alpine image), each with the Linux path it takes on the FAT image. SH7-d2 moved them
/// out of the initrd: the persona shim now opens programs and libraries by path through its
/// filesystem grant, as Linux `execve` and musl's loader expect. Each file is checked against the
/// digest persona/MANIFEST records, so the image carries exactly the bytes that manifest and musl's
/// COPYRIGHT describe. — TEAL
const PERSONA_PAYLOADS: [(&str, &str, &str); 16] = [
    (
        "persona/libmd-COPYING",
        "/usr/share/licenses/libmd/COPYING",
        "143d61c17c7f39521080e4c0c2e1285fb078884fb9148e47b70f6fb481381fbf",
    ),
    (
        "persona/objprobe",
        "/bin/objprobe",
        "efbb647e3b5dadf42f35c4a30e4b9401b9b533b2be1a11fec3814b7d75f8cae1",
    ),
    (
        "persona/sigprobe",
        "/bin/sigprobe",
        "bf6367753015b26b088eebc72ec6d6251555fa0870e4483e7fceeb97f372e46c",
    ),
    (
        "persona/spawnprobe",
        "/bin/spawnprobe",
        "40b10c1cf4a0c2f056ad8fa092debea7133fd89ae93aed3cb953e09b8dc7ec8a",
    ),
    (
        "persona/forkprobe",
        "/bin/forkprobe",
        "d68084c7545ac3869a85465b127d651bdb33512d387f1635af11c8a846ec5dea",
    ),
    (
        "persona/writeprobe",
        "/bin/writeprobe",
        "2df497d3872574d5d2e0ef31feb8dbc4239753ec7c5b62c274a8e4a823ecef49",
    ),
    (
        "persona/threadprobe",
        "/bin/threadprobe",
        "20a3538d87e85547c8f64dfcdeb9f72b868cdaaa1c16f3bd1843bc29f275174f",
    ),
    (
        "persona/pipeprobe",
        "/bin/pipeprobe",
        "e704ab6e631bbb2efac56bd96296d29f443a97ec0fc48a81e5d74949eb623455",
    ),
    (
        "persona/hello-dyn",
        "/bin/hello-dyn",
        "9d5c57f5fd8dd7f905baa7d5f28253081dd53750128366528f7e80a6db8bdbbf",
    ),
    (
        "persona/musl/ld-musl-aarch64.so.1",
        "/lib/ld-musl-aarch64.so.1",
        "42fb025bc758b76e60e7b3b0fcdcfab93b6ba1694b363244c2e8e6f51847e28c",
    ),
    (
        "persona/vmprobe",
        "/bin/vmprobe",
        "0e84821cf1431fe44d67939403a5094b7646c48dc72bd88e0b4d05c0056c4743",
    ),
    (
        "persona/greet",
        "/bin/greet",
        "02f75bff61ab33904b62ff58a6e2199c468cdfec1fb5a8ffcbc95f787674c806",
    ),
    (
        "persona/libgreet.so",
        "/lib/libgreet.so",
        "fd6a3056417ccd32ab30d26fa68f11128c4769040556d58a7eb7043680879c8a",
    ),
    (
        "persona/fileprobe",
        "/bin/fileprobe",
        "d0ab5f72cb929f2e64ceb1ed9e2d3e35f117f7551ba781ff57f6cfa7fa36af60",
    ),
    (
        "persona/bigread",
        "/bin/bigread",
        "cbc27a4eff02d33406e84b6df75e38eda2322883828b272bd1e3686d61c672f1",
    ),
    (
        "persona/musl/COPYRIGHT",
        "/usr/share/licenses/musl/COPYRIGHT",
        "f9bc4423732350eb0b3f7ed7e91d530298476f8fec0c6c427a1c04ade22655af",
    ),
];

/// SH7-d3d (j917): the Linux rustc tree, packed into the image's FAT tree only when
/// `KUMO_PERSONA_RUSTC=1` (the SH7-d3 cut's Q1: an opt-in QEMU image; default images are
/// unchanged). `scripts/persona-rustc.sh` fetches it into build/persona-rustc/tree, never
/// committed (the driver alone is 290 MiB): the pinned nightly's unmodified musl `rustc`
/// component, its aarch64-unknown-none target libraries, and Alpine 3.22's libgcc_s.
const PERSONA_RUSTC: [(&str, &str, &str); 9] = [
    (
        "build/persona-rustc/tree/opt/rust/bin/rustc",
        "/opt/rust/bin/rustc",
        "c4742590a4a083a1343941f00f0730edbdfe780b7a16e5f2d88494c9b6063f9c",
    ),
    (
        "build/persona-rustc/tree/opt/rust/lib/librustc_driver-814edb8bd1ddf471.so",
        "/opt/rust/lib/librustc_driver-814edb8bd1ddf471.so",
        "b7b785e44c682f134c1ab90589604cfb6a038d94b56d3287063fa701ab5daff0",
    ),
    (
        "build/persona-rustc/tree/lib/libgcc_s.so.1",
        "/lib/libgcc_s.so.1",
        "2d945d6ce360769b41fbffc652c2440014bbd69416f13fe206fbac19d32c9431",
    ),
    (
        "build/persona-rustc/tree/opt/rust/lib/rustlib/aarch64-unknown-none/lib/liballoc-e7dd7d8211fee4be.rlib",
        "/opt/rust/lib/rustlib/aarch64-unknown-none/lib/liballoc-e7dd7d8211fee4be.rlib",
        "4e89dab3b4938053d0a0b92bd34f3b1c5189d05bf18d46f7c26356b61c8a6c1d",
    ),
    (
        "build/persona-rustc/tree/opt/rust/lib/rustlib/aarch64-unknown-none/lib/liballoc-e7dd7d8211fee4be.rmeta",
        "/opt/rust/lib/rustlib/aarch64-unknown-none/lib/liballoc-e7dd7d8211fee4be.rmeta",
        "7d095451ef66c054c807c7d990a4f49c2d9cb4d8c477f29b5fde8b369089996c",
    ),
    (
        "build/persona-rustc/tree/opt/rust/lib/rustlib/aarch64-unknown-none/lib/libcompiler_builtins-d1e347987669791e.rlib",
        "/opt/rust/lib/rustlib/aarch64-unknown-none/lib/libcompiler_builtins-d1e347987669791e.rlib",
        "d66b25a7acfe706557eda67001170cdeff1aec1f34b6886b33f7e6362e80ff5e",
    ),
    (
        "build/persona-rustc/tree/opt/rust/lib/rustlib/aarch64-unknown-none/lib/libcompiler_builtins-d1e347987669791e.rmeta",
        "/opt/rust/lib/rustlib/aarch64-unknown-none/lib/libcompiler_builtins-d1e347987669791e.rmeta",
        "6e13fee72d9708b5412ff440b9d3bb03935045a7d01cbca1724473e86937a812",
    ),
    (
        "build/persona-rustc/tree/opt/rust/lib/rustlib/aarch64-unknown-none/lib/libcore-bf137cc3142afd85.rlib",
        "/opt/rust/lib/rustlib/aarch64-unknown-none/lib/libcore-bf137cc3142afd85.rlib",
        "f743f925e93779c189dc5574dc919002409fe5ce7c83836ed3f8bad6a26eed29",
    ),
    (
        "build/persona-rustc/tree/opt/rust/lib/rustlib/aarch64-unknown-none/lib/libcore-bf137cc3142afd85.rmeta",
        "/opt/rust/lib/rustlib/aarch64-unknown-none/lib/libcore-bf137cc3142afd85.rmeta",
        "51696641966b07d28020dca5628f211b81221690b6c547687c09613845d3857d",
    ),
];

/// j924 (SH7-f): what the Linux rustc needs on KUMO to link a native `aarch64-unknown-kumo`
/// executable, packed only when `KUMO_PERSONA_LINK=1` (with `KUMO_PERSONA_RUSTC=1`): the
/// pinned rustc component's own `rust-lld` (fetched by `scripts/persona-rustc.sh`) at
/// `/tools/rust-lld`, and the KUMO SDK's target spec, link script, core and compiler_builtins
/// under `/sdk`. They are SH7-g's own SDK, kept in build/persona-rustc/sh7g-sdk, because a rebuilt
/// build/sysroot has other hashes and the proof compares objects with Linux's. (J995_r62_001)
const PERSONA_LINK: [(&str, &str, &str); 7] = [
    (
        "build/persona-rustc/tree/opt/rust/lib/rustlib/aarch64-unknown-linux-musl/bin/rust-lld",
        "/tools/rust-lld",
        "236909a842ad8970e3f7ab01a9077d254a003cfb047221e5219f211a18919520",
    ),
    (
        "build/persona-rustc/sh7g-sdk/share/kumo/aarch64-unknown-kumo.json",
        "/sdk/share/kumo/aarch64-unknown-kumo.json",
        "f428c94824d5cc122e9267be9a8e02d6bfdae28a07ce8bd891fc1319217f2a1c",
    ),
    (
        "build/persona-rustc/sh7g-sdk/share/kumo/link.ld",
        "/sdk/share/kumo/link.ld",
        "1e8facfd30c28139c1b7d5f8d487cf7ae20ef18d4a464a35259dbb9cca9be35f",
    ),
    (
        "build/persona-rustc/sh7g-sdk/lib/rustlib/aarch64-unknown-kumo/lib/libcore-28cd1bfd6d024663.rlib",
        "/sdk/lib/rustlib/aarch64-unknown-kumo/lib/libcore-28cd1bfd6d024663.rlib",
        "14996fe68c735583a4e69088c06cb5a1c9728b34220d280f66ff40259020379e",
    ),
    (
        "build/persona-rustc/sh7g-sdk/lib/rustlib/aarch64-unknown-kumo/lib/libcore-28cd1bfd6d024663.rmeta",
        "/sdk/lib/rustlib/aarch64-unknown-kumo/lib/libcore-28cd1bfd6d024663.rmeta",
        "837810e6af3393da2eb421e29ed14a183931a9330b531868f1ac0ad01fa97164",
    ),
    (
        "build/persona-rustc/sh7g-sdk/lib/rustlib/aarch64-unknown-kumo/lib/libcompiler_builtins-27c7035795673418.rlib",
        "/sdk/lib/rustlib/aarch64-unknown-kumo/lib/libcompiler_builtins-27c7035795673418.rlib",
        "6b00dd313a2e425278a788b1fd8cfbb92361a92ca46935a7bdfcc011933d6d9c",
    ),
    (
        "build/persona-rustc/sh7g-sdk/lib/rustlib/aarch64-unknown-kumo/lib/libcompiler_builtins-27c7035795673418.rmeta",
        "/sdk/lib/rustlib/aarch64-unknown-kumo/lib/libcompiler_builtins-27c7035795673418.rmeta",
        "cefacb61bbb3b788f26bdd7745cca415618db5050361520f896054452cc80175",
    ),
];

/// j925 (SH7-g): what Cargo needs on KUMO beyond the link set, packed when
/// `KUMO_PERSONA_CARGO=1` (with `KUMO_PERSONA_RUSTC=1 KUMO_PERSONA_LINK=1`): the pinned nightly's
/// `cargo` and the `aarch64-unknown-linux-musl` std files a host proc macro is built and linked
/// from (persona/sh7g-tree.sha256 pins every one; scripts/persona-rustc.sh fetches them), musl's
/// `libc.so` and `libgcc_s.so` where the host link looks (`-L/usr/lib`), and the oracle's
/// two-crate workspace at /w (persona/sh7g-crate).
fn build_persona_cargo(root: &Path) -> Result<Vec<(&'static str, Vec<u8>)>, String> {
    if env::var("KUMO_PERSONA_CARGO").as_deref() != Ok("1") {
        return Ok(Vec::new());
    }
    persona_cargo_files(root)
}

fn persona_cargo_files(root: &Path) -> Result<Vec<(&'static str, Vec<u8>)>, String> {
    let mut list: Vec<(&str, &'static str, &str)> = Vec::new();
    for line in include_str!("../../persona/sh7g-tree.sha256").lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let (sha, rel) = line
            .split_once("  ")
            .ok_or_else(|| format!("persona/sh7g-tree.sha256: bad line {line:?}"))?;
        let tree: &'static str =
            Box::leak(format!("build/persona-rustc/tree/{rel}").into_boxed_str());
        let linux: &'static str = Box::leak(format!("/{rel}").into_boxed_str());
        list.push((tree, linux, sha));
    }
    // musl's libc.so is its dynamic loader; libgcc_s.so is the runtime rustc's driver uses too.
    list.push((
        "persona/musl/ld-musl-aarch64.so.1",
        "/usr/lib/libc.so",
        "42fb025bc758b76e60e7b3b0fcdcfab93b6ba1694b363244c2e8e6f51847e28c",
    ));
    list.push((
        "build/persona-rustc/tree/lib/libgcc_s.so.1",
        "/usr/lib/libgcc_s.so",
        "2d945d6ce360769b41fbffc652c2440014bbd69416f13fe206fbac19d32c9431",
    ));
    let mut files = pinned_files(root, &list, "run scripts/persona-rustc.sh")?;
    for (rel, linux) in [
        ("persona/sh7g-crate/Cargo.toml", "/w/Cargo.toml"),
        ("persona/sh7g-crate/Cargo.lock", "/w/Cargo.lock"),
        (
            "persona/sh7g-crate/.cargo/config.toml",
            "/w/.cargo/config.toml",
        ),
        ("persona/sh7g-crate/src/main.rs", "/w/src/main.rs"),
        ("persona/sh7g-crate/src/generated.rs", "/w/src/generated.rs"),
        (
            "persona/sh7g-crate/message/Cargo.toml",
            "/w/message/Cargo.toml",
        ),
        (
            "persona/sh7g-crate/message/src/lib.rs",
            "/w/message/src/lib.rs",
        ),
    ] {
        let bytes = fs::read(root.join(rel)).map_err(|err| format!("read {rel}: {err}"))?;
        files.push((linux, bytes));
    }
    // Cargo's TMPDIR exists before it runs.
    files.push(("/tmp/.keep", Vec::new()));
    Ok(files)
}

/// Read and verify [`PERSONA_LINK`] when `KUMO_PERSONA_LINK=1`; empty otherwise.
fn build_persona_link(root: &Path) -> Result<Vec<(&'static str, Vec<u8>)>, String> {
    if env::var("KUMO_PERSONA_LINK").as_deref() != Ok("1") {
        return Ok(Vec::new());
    }
    pinned_files(
        root,
        &PERSONA_LINK,
        "run scripts/persona-rustc.sh and cargo xtask sdk",
    )
}

/// Read and verify [`PERSONA_RUSTC`] when `KUMO_PERSONA_RUSTC=1`; empty otherwise.
fn build_persona_rustc(root: &Path) -> Result<Vec<(&'static str, Vec<u8>)>, String> {
    if env::var("KUMO_PERSONA_RUSTC").as_deref() != Ok("1") {
        return Ok(Vec::new());
    }
    pinned_files(root, &PERSONA_RUSTC, "run scripts/persona-rustc.sh")
}

/// Read each `(repo-relative path, linux path, sha256)` and refuse any byte that differs.
fn pinned_files(
    root: &Path,
    list: &[(&str, &'static str, &str)],
    remedy: &str,
) -> Result<Vec<(&'static str, Vec<u8>)>, String> {
    list.iter()
        .map(|&(rel, linux, want)| {
            let path = root.join(rel);
            let bytes = fs::read(&path)
                .map_err(|err| format!("read {}: {err}; {remedy}", path.display()))?;
            let got: String = kumo_sha256::digest(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            if got != want {
                return Err(format!(
                    "{}: sha256 {got} is not the pinned {want}; {remedy}",
                    path.display()
                ));
            }
            Ok((linux, bytes))
        })
        .collect()
}

/// Read and verify [`PERSONA_PAYLOADS`]: `(linux path, bytes)` for each.
fn build_persona_payloads(root: &Path) -> Result<Vec<(&'static str, Vec<u8>)>, String> {
    PERSONA_PAYLOADS
        .iter()
        .map(|&(rel, linux, want)| {
            let path = root.join(rel);
            let bytes = fs::read(&path).map_err(|err| format!("read {}: {err}", path.display()))?;
            let got: String = kumo_sha256::digest(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            if got != want {
                return Err(format!(
                    "{}: sha256 {got} does not match persona/MANIFEST ({want}); rerun \
                     scripts/persona-payloads.sh and update both",
                    path.display()
                ));
            }
            Ok((linux, bytes))
        })
        .collect()
}

fn build_drv_gpu_image(root: &Path) -> Result<Vec<u8>, String> {
    run_cargo(
        root,
        &[
            "build",
            "-p",
            "drv-gpu",
            "--bin",
            "drv-gpu",
            "--target",
            "aarch64-unknown-none",
            "--release",
        ],
    )?;

    let source_path = root
        .join("target/aarch64-unknown-none/release")
        .join("drv-gpu");
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    validate_aarch64_kernel_elf(&bytes)
        .map_err(|err| format!("validate {} as drv-gpu ELF: {err}", source_path.display()))?;
    Ok(bytes)
}

fn build_drv_nvme_image(root: &Path) -> Result<Vec<u8>, String> {
    let mut args = vec![
        "build",
        "-p",
        "drv-nvme",
        "--bin",
        "drv-nvme",
        "--target",
        "aarch64-unknown-none",
        "--release",
    ];
    match env::var("KUMO_NVME_SECTOR_PROOF").as_deref() {
        Ok("1") => args.extend(["--features", "sector-proof"]),
        Ok("0") | Err(_) => {}
        _ => return Err("KUMO_NVME_SECTOR_PROOF must be 0 or 1".into()),
    }
    run_cargo(root, &args)?;
    let path = root.join("target/aarch64-unknown-none/release/drv-nvme");
    let bytes = fs::read(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
    validate_aarch64_kernel_elf(&bytes).map_err(|e| format!("validate {}: {e}", path.display()))?;
    Ok(bytes)
}

fn build_drv_i2c_hid_image(root: &Path) -> Result<Vec<u8>, String> {
    run_cargo(
        root,
        &[
            "build",
            "-p",
            "drv-i2c-hid",
            "--bin",
            "drv-i2c-hid",
            "--target",
            "aarch64-unknown-none",
            "--release",
        ],
    )?;

    let source_path = root
        .join("target/aarch64-unknown-none/release")
        .join("drv-i2c-hid");
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    validate_aarch64_kernel_elf(&bytes).map_err(|err| {
        format!(
            "validate {} as drv-i2c-hid ELF: {err}",
            source_path.display()
        )
    })?;
    Ok(bytes)
}

fn build_drv_xhci_image(root: &Path) -> Result<Vec<u8>, String> {
    run_cargo(
        root,
        &[
            "build",
            "-p",
            "drv-xhci",
            "--bin",
            "drv-xhci",
            "--target",
            "aarch64-unknown-none",
            "--release",
        ],
    )?;

    let source_path = root
        .join("target/aarch64-unknown-none/release")
        .join("drv-xhci");
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    validate_aarch64_kernel_elf(&bytes)
        .map_err(|err| format!("validate {} as drv-xhci ELF: {err}", source_path.display()))?;
    Ok(bytes)
}

fn build_drv_blk_image(root: &Path) -> Result<Vec<u8>, String> {
    run_cargo(
        root,
        &[
            "build",
            "-p",
            "drv-blk",
            "--bin",
            "drv-blk",
            "--target",
            "aarch64-unknown-none",
            "--release",
        ],
    )?;

    let source_path = root
        .join("target/aarch64-unknown-none/release")
        .join("drv-blk");
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    validate_aarch64_kernel_elf(&bytes)
        .map_err(|err| format!("validate {} as drv-blk ELF: {err}", source_path.display()))?;
    Ok(bytes)
}

fn build_fatfs_image(root: &Path) -> Result<Vec<u8>, String> {
    run_cargo(
        root,
        &[
            "build",
            "-p",
            "fatfs",
            "--bin",
            "fatfs",
            "--target",
            "aarch64-unknown-none",
            "--release",
        ],
    )?;

    let source_path = root
        .join("target/aarch64-unknown-none/release")
        .join("fatfs");
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    validate_aarch64_kernel_elf(&bytes)
        .map_err(|err| format!("validate {} as fatfs ELF: {err}", source_path.display()))?;
    Ok(bytes)
}

/// Build one aarch64 native bin whose package and bin share `name` (J815: netstack, netprobe).
/// j928 (SH8-b): the RedoxFS VFS probe, packed only when `KUMO_REDOXPROBE=1` (the proof image
/// `scripts/redoxfs-smoke.py` builds); default images stay one entry lighter.
fn build_redoxprobe(root: &Path) -> Result<Option<Vec<u8>>, String> {
    if redoxprobe_wanted()? {
        build_native_bin(root, "redoxprobe").map(Some)
    } else {
        Ok(None)
    }
}

fn redoxprobe_wanted() -> Result<bool, String> {
    match env::var("KUMO_REDOXPROBE").as_deref() {
        Ok("1") => Ok(true),
        Ok("0") | Err(_) => Ok(false),
        Ok(_) => Err("KUMO_REDOXPROBE must be 0 or 1".into()),
    }
}

fn build_native_bin(root: &Path, name: &str) -> Result<Vec<u8>, String> {
    run_cargo(
        root,
        &[
            "build",
            "-p",
            name,
            "--bin",
            name,
            "--target",
            "aarch64-unknown-none",
            "--release",
        ],
    )?;
    let source_path = root.join("target/aarch64-unknown-none/release").join(name);
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    validate_aarch64_kernel_elf(&bytes)
        .map_err(|err| format!("validate {} as {name} ELF: {err}", source_path.display()))?;
    Ok(bytes)
}

fn build_identityd_image(root: &Path) -> Result<Vec<u8>, String> {
    run_cargo(
        root,
        &[
            "build",
            "-p",
            "identityd",
            "--bin",
            "identityd",
            "--target",
            "aarch64-unknown-none",
            "--release",
        ],
    )?;

    let source_path = root
        .join("target/aarch64-unknown-none/release")
        .join("identityd");
    let bytes =
        fs::read(&source_path).map_err(|err| format!("read {}: {err}", source_path.display()))?;
    validate_aarch64_kernel_elf(&bytes)
        .map_err(|err| format!("validate {} as identityd ELF: {err}", source_path.display()))?;
    Ok(bytes)
}

fn build_persona_linux_hello_elf() -> Vec<u8> {
    const ELF_HEADER_LEN: usize = 64;
    const ELF_PHDR_LEN: usize = 56;
    const ET_EXEC: u16 = 2;
    const EM_AARCH64: u16 = 0xb7;
    const PT_LOAD: u32 = 1;
    const PF_X: u32 = 1 << 0;
    const PF_R: u32 = 1 << 2;
    const ENTRY: u64 = 0x1000_1000;
    const DATA: u64 = 0x1000_2000;
    const CODE_OFFSET: usize = 0x1000;
    const DATA_OFFSET: usize = 0x2000;

    fn put_u16(buf: &mut [u8], offset: usize, value: u16) {
        buf[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }
    fn put_u32(buf: &mut [u8], offset: usize, value: u32) {
        buf[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    fn put_u64(buf: &mut [u8], offset: usize, value: u64) {
        buf[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }

    let mut elf = vec![0u8; 0x3000];
    elf[0..4].copy_from_slice(b"\x7fELF");
    elf[4] = 2; // ELFCLASS64
    elf[5] = 1; // little-endian
    elf[6] = 1; // current version
    put_u16(&mut elf, 16, ET_EXEC);
    put_u16(&mut elf, 18, EM_AARCH64);
    put_u32(&mut elf, 20, 1);
    put_u64(&mut elf, 24, ENTRY);
    put_u64(&mut elf, 32, ELF_HEADER_LEN as u64);
    put_u16(&mut elf, 52, ELF_HEADER_LEN as u16);
    put_u16(&mut elf, 54, ELF_PHDR_LEN as u16);
    put_u16(&mut elf, 56, 2);

    let code_ph = ELF_HEADER_LEN;
    put_u32(&mut elf, code_ph, PT_LOAD);
    put_u32(&mut elf, code_ph + 4, PF_R | PF_X);
    put_u64(&mut elf, code_ph + 8, CODE_OFFSET as u64);
    put_u64(&mut elf, code_ph + 16, ENTRY);
    put_u64(&mut elf, code_ph + 24, ENTRY);
    put_u64(&mut elf, code_ph + 32, 36);
    put_u64(&mut elf, code_ph + 40, 36);
    put_u64(&mut elf, code_ph + 48, 0x1000);

    let data_ph = ELF_HEADER_LEN + ELF_PHDR_LEN;
    let msg = b"M10 elf linux hi\n";
    put_u32(&mut elf, data_ph, PT_LOAD);
    put_u32(&mut elf, data_ph + 4, PF_R);
    put_u64(&mut elf, data_ph + 8, DATA_OFFSET as u64);
    put_u64(&mut elf, data_ph + 16, DATA);
    put_u64(&mut elf, data_ph + 24, DATA);
    put_u64(&mut elf, data_ph + 32, msg.len() as u64);
    put_u64(&mut elf, data_ph + 40, msg.len() as u64);
    put_u64(&mut elf, data_ph + 48, 0x1000);

    // Payload verified with `llvm-mc -triple=aarch64 --show-encoding`.
    let code: [u32; 9] = [
        0xd2800020, // movz x0, #1
        0xd2a20001, // movz x1, #0x1000, lsl #16
        0xf2840001, // movk x1, #0x2000
        0xd2800222, // movz x2, #17
        0xd2800808, // movz x8, #64
        0xd4000001, // svc #0
        0xd2800000, // movz x0, #0
        0xd2800bc8, // movz x8, #94
        0xd4000001, // svc #0
    ];
    for (index, word) in code.iter().enumerate() {
        elf[CODE_OFFSET + index * 4..CODE_OFFSET + (index + 1) * 4]
            .copy_from_slice(&word.to_le_bytes());
    }
    elf[DATA_OFFSET..DATA_OFFSET + msg.len()].copy_from_slice(msg);
    elf
}

fn build_initrd(files: &[(&str, &[u8])]) -> Result<Vec<u8>, String> {
    if files.len() > INITRD_MAX_ENTRIES {
        return Err(format!(
            "initrd has {} entries; programs that read its table hold at most {INITRD_MAX_ENTRIES} \
             (kumo_abi::INITRD_MAX_ENTRIES)",
            files.len()
        ));
    }
    let table_bytes = files
        .len()
        .checked_mul(INITRD_ENTRY_LEN)
        .ok_or_else(|| "initrd entry table too large".to_owned())?;
    let data_offset = INITRD_HEADER_LEN
        .checked_add(table_bytes)
        .ok_or_else(|| "initrd header too large".to_owned())?;
    let mut initrd = vec![0; data_offset];

    initrd[..8].copy_from_slice(&INITRD_MAGIC);
    initrd[8..12].copy_from_slice(&INITRD_VERSION.to_le_bytes());
    initrd[12..16].copy_from_slice(&(files.len() as u32).to_le_bytes());

    let mut cursor = data_offset;
    for (index, (path, bytes)) in files.iter().enumerate() {
        let path_bytes = path.as_bytes();
        if path_bytes.is_empty() || path_bytes.len() >= INITRD_PATH_MAX {
            return Err(format!("initrd path '{path}' does not fit"));
        }

        let entry = INITRD_HEADER_LEN + index * INITRD_ENTRY_LEN;
        initrd[entry..entry + path_bytes.len()].copy_from_slice(path_bytes);
        initrd[entry + INITRD_PATH_MAX..entry + INITRD_PATH_MAX + 8]
            .copy_from_slice(&(cursor as u64).to_le_bytes());
        initrd[entry + INITRD_PATH_MAX + 8..entry + INITRD_PATH_MAX + 16]
            .copy_from_slice(&(bytes.len() as u64).to_le_bytes());

        initrd.extend_from_slice(bytes);
        cursor = initrd.len();
    }

    Ok(initrd)
}

fn validate_x86_64_kernel_elf(bytes: &[u8]) -> Result<u64, String> {
    const ET_EXEC: u16 = 2;
    const EM_X86_64: u16 = 0x3E;

    if bytes.len() < 64 || &bytes[0..4] != b"\x7fELF" {
        return Err("missing ELF magic".to_owned());
    }
    if bytes[4] != 2 {
        return Err("not ELFCLASS64".to_owned());
    }
    if bytes[5] != 1 {
        return Err("not little-endian".to_owned());
    }
    let e_type = read_le_u16(bytes, 16)?;
    if e_type != ET_EXEC {
        return Err(format!("e_type is {e_type}, expected EXEC (2)"));
    }
    let e_machine = read_le_u16(bytes, 18)?;
    if e_machine != EM_X86_64 {
        return Err(format!("e_machine is 0x{e_machine:04x}, expected x86_64"));
    }
    read_le_u64(bytes, 24)
}

fn validate_aarch64_kernel_elf(bytes: &[u8]) -> Result<u64, String> {
    const ET_EXEC: u16 = 2;
    const EM_AARCH64: u16 = 0xB7;

    if bytes.len() < 64 || &bytes[0..4] != b"\x7fELF" {
        return Err("missing ELF magic".to_owned());
    }
    if bytes[4] != 2 {
        return Err("not ELFCLASS64".to_owned());
    }
    if bytes[5] != 1 {
        return Err("not little-endian".to_owned());
    }
    let e_type = read_le_u16(bytes, 16)?;
    if e_type != ET_EXEC {
        return Err(format!("e_type is {e_type}, expected EXEC (2)"));
    }
    let e_machine = read_le_u16(bytes, 18)?;
    if e_machine != EM_AARCH64 {
        return Err(format!("e_machine is 0x{e_machine:04x}, expected AArch64"));
    }
    read_le_u64(bytes, 24)
}

fn validate_aarch64_efi_application(bytes: &[u8]) -> Result<(), String> {
    const ARM64_MACHINE: u16 = 0xaa64;
    const PE32_PLUS: u16 = 0x20b;
    const EFI_APPLICATION_SUBSYSTEM: u16 = 10;

    if bytes.len() < 0x40 || &bytes[..2] != b"MZ" {
        return Err("missing DOS MZ header".to_owned());
    }

    let pe_offset = read_le_u32(bytes, 0x3c)? as usize;
    let signature_end = pe_offset
        .checked_add(4)
        .ok_or_else(|| "invalid PE signature offset".to_owned())?;
    if signature_end > bytes.len() || &bytes[pe_offset..signature_end] != b"PE\0\0" {
        return Err("missing PE signature".to_owned());
    }

    let machine = read_le_u16(bytes, pe_offset + 4)?;
    if machine != ARM64_MACHINE {
        return Err(format!("PE machine is 0x{machine:04x}, expected 0xaa64"));
    }

    let optional_header_size = read_le_u16(bytes, pe_offset + 20)? as usize;
    let optional_header = pe_offset
        .checked_add(24)
        .ok_or_else(|| "invalid PE optional-header offset".to_owned())?;
    if optional_header_size < 70 {
        return Err(format!(
            "PE optional header too small ({optional_header_size} bytes)"
        ));
    }

    let magic = read_le_u16(bytes, optional_header)?;
    if magic != PE32_PLUS {
        return Err(format!(
            "PE optional-header magic is 0x{magic:04x}, expected PE32+"
        ));
    }

    let subsystem = read_le_u16(bytes, optional_header + 68)?;
    if subsystem != EFI_APPLICATION_SUBSYSTEM {
        return Err(format!(
            "PE subsystem is {subsystem}, expected EFI application"
        ));
    }

    Ok(())
}

fn validate_x86_64_efi_application(bytes: &[u8]) -> Result<(), String> {
    const AMD64_MACHINE: u16 = 0x8664;
    const PE32_PLUS: u16 = 0x20b;
    const EFI_APPLICATION_SUBSYSTEM: u16 = 10;

    if bytes.len() < 0x40 || &bytes[..2] != b"MZ" {
        return Err("missing DOS MZ header".to_owned());
    }
    let pe_offset = read_le_u32(bytes, 0x3c)? as usize;
    let sig_end = pe_offset.checked_add(4).ok_or("invalid PE offset")?;
    if sig_end > bytes.len() || &bytes[pe_offset..sig_end] != b"PE\0\0" {
        return Err("missing PE signature".to_owned());
    }
    let machine = read_le_u16(bytes, pe_offset + 4)?;
    if machine != AMD64_MACHINE {
        return Err(format!("PE machine 0x{machine:04x}, expected 0x8664"));
    }
    let opt_hdr_size = read_le_u16(bytes, pe_offset + 20)? as usize;
    let opt_hdr = pe_offset.checked_add(24).ok_or("invalid PE optional-hdr")?;
    if opt_hdr_size < 70 {
        return Err(format!("PE optional header too small ({opt_hdr_size})"));
    }
    let magic = read_le_u16(bytes, opt_hdr)?;
    if magic != PE32_PLUS {
        return Err(format!(
            "PE optional-header magic 0x{magic:04x}, expected PE32+"
        ));
    }
    let subsystem = read_le_u16(bytes, opt_hdr + 68)?;
    if subsystem != EFI_APPLICATION_SUBSYSTEM {
        return Err(format!(
            "PE subsystem {subsystem}, expected EFI application"
        ));
    }
    Ok(())
}

fn read_le_u16(bytes: &[u8], offset: usize) -> Result<u16, String> {
    let end = offset
        .checked_add(2)
        .ok_or_else(|| "integer overflow while reading u16".to_owned())?;
    if end > bytes.len() {
        return Err(format!("offset {offset} is outside {} bytes", bytes.len()));
    }
    Ok(u16::from_le_bytes([bytes[offset], bytes[offset + 1]]))
}

fn read_le_u32(bytes: &[u8], offset: usize) -> Result<u32, String> {
    let end = offset
        .checked_add(4)
        .ok_or_else(|| "integer overflow while reading u32".to_owned())?;
    if end > bytes.len() {
        return Err(format!("offset {offset} is outside {} bytes", bytes.len()));
    }
    Ok(u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ]))
}

fn read_le_u64(bytes: &[u8], offset: usize) -> Result<u64, String> {
    let end = offset
        .checked_add(8)
        .ok_or_else(|| "integer overflow while reading u64".to_owned())?;
    if end > bytes.len() {
        return Err(format!("offset {offset} is outside {} bytes", bytes.len()));
    }
    let mut buf = [0u8; 8];
    buf.copy_from_slice(&bytes[offset..end]);
    Ok(u64::from_le_bytes(buf))
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn run_smoke(root: &Path, arch: Arch) -> Result<(), String> {
    build(root, arch)?;
    image(
        root,
        arch,
        HardwareTarget::default_for_arch(arch.image_arch()),
        None,
    )?;
    let products = build_products(root)?;
    run_product_self_test(&products.host_stage)?;
    maybe_run_qemu(&products.arm64_qemu)?;
    println!("KUMO Stage-A host smoke complete for {arch}");
    println!("Testable host product: {}", products.host_stage.display());
    println!(
        "Arm64 QEMU boot image: {}",
        products.arm64_qemu.image.display()
    );
    println!("UEFI/AAVMF boot is still deferred until Nijigumo has a real UEFI entry.");
    Ok(())
}

/// Run the mechanical guardrail tripwires (GUIDANCE/006 §5): fmt, the VEIL-identifier
/// grep, and the kernel register-leak ratchet. Delegates to `scripts/preflight.sh` so the
/// same checks run identically from the shell and from CI. Pass `--full` through env
/// (`KUMO_PREFLIGHT_FULL=1 cargo xtask preflight`) to also build both backends + smoke.
fn preflight(root: &Path) -> Result<(), String> {
    let script = root.join("scripts/preflight.sh");
    let mut cmd = Command::new("sh");
    cmd.arg(&script).current_dir(root);
    if env::var_os("KUMO_PREFLIGHT_FULL").is_some() {
        cmd.arg("--full");
    }
    let status = cmd
        .status()
        .map_err(|err| format!("spawn {}: {err}", script.display()))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("preflight tripwire failed with {status}"))
    }
}

/// J968_r34_002 (PLAN/027 SDK1): every build through `run_cargo` remaps the checkout root, so
/// no builder path (vendored crates are absolute under `vendor/cargo`) reaches a shipped image.
/// Cargo ignores `build.rustflags` whenever `RUSTFLAGS` is set, so a caller's flags still win.
fn remap_rustflags_config(root: &Path) -> String {
    format!(
        "build.rustflags=[\"--remap-path-prefix={}=/nimbus/src\"]",
        root.display()
    )
}

fn run_cargo(root: &Path, args: &[&str]) -> Result<(), String> {
    let status = Command::new("cargo")
        .arg("--config")
        .arg(remap_rustflags_config(root))
        .args(args)
        .current_dir(root)
        .status()
        .map_err(|err| format!("spawn cargo {}: {err}", args.join(" ")))?;

    if status.success() {
        Ok(())
    } else {
        Err(format!("cargo {} failed with {status}", args.join(" ")))
    }
}

fn check_kernel_backend(root: &Path, arch: Arch) -> Result<(), String> {
    run_cargo(
        root,
        &[
            "check",
            "-p",
            "kernel",
            "--no-default-features",
            "--features",
            arch.kernel_feature(),
        ],
    )
}

fn test_kernel_backend(root: &Path, arch: Arch) -> Result<(), String> {
    run_cargo(
        root,
        &[
            "test",
            "-p",
            "kernel",
            "--no-default-features",
            "--features",
            arch.kernel_feature(),
        ],
    )
}

#[derive(Debug)]
struct Products {
    host_stage: PathBuf,
    arm64_qemu: Arm64QemuBootFiles,
}

#[derive(Debug)]
struct Arm64QemuBootFiles {
    elf: PathBuf,
    image: PathBuf,
    object: PathBuf,
    readme: PathBuf,
    run_script: PathBuf,
    expected_serial: PathBuf,
}

fn build_products(root: &Path) -> Result<Products, String> {
    Ok(Products {
        host_stage: build_host_stage_product(root)?,
        arm64_qemu: build_arm64_qemu_boot_files(root)?,
    })
}

fn build_host_stage_product(root: &Path) -> Result<PathBuf, String> {
    run_cargo(root, &["build", "-p", "kumo-stage-a-smoke"])?;

    let src = root
        .join("target/debug")
        .join(format!("kumo-stage-a-smoke{}", env::consts::EXE_SUFFIX));
    let dst = host_stage_product_path(root);
    let out_dir = dst
        .parent()
        .ok_or_else(|| format!("invalid product path {}", dst.display()))?;
    fs::create_dir_all(out_dir).map_err(|err| format!("create {}: {err}", out_dir.display()))?;
    fs::copy(&src, &dst)
        .map_err(|err| format!("copy {} to {}: {err}", src.display(), dst.display()))?;

    Ok(dst)
}

fn build_arm64_qemu_boot_files(root: &Path) -> Result<Arm64QemuBootFiles, String> {
    let src_dir = root.join("boot/niji-raw-aarch64/qemu-virt");
    let out_dir = root.join("build/aarch64/qemu-virt");
    fs::create_dir_all(&out_dir).map_err(|err| format!("create {}: {err}", out_dir.display()))?;

    let files = Arm64QemuBootFiles {
        object: out_dir.join("stage_a.o"),
        elf: out_dir.join("kumo-qemu-virt.elf"),
        image: out_dir.join("kumo-qemu-virt.img"),
        readme: out_dir.join("README.txt"),
        run_script: out_dir.join("run-qemu.sh"),
        expected_serial: out_dir.join("expected-serial.txt"),
    };

    run_tool(
        root,
        "clang",
        &[
            "-target",
            "aarch64-none-elf",
            "-c",
            path_arg(&src_dir.join("stage_a.S"))?,
            "-o",
            path_arg(&files.object)?,
        ],
    )?;
    run_tool(
        root,
        "ld.lld",
        &[
            "-T",
            path_arg(&src_dir.join("link.ld"))?,
            "-nostdlib",
            "-o",
            path_arg(&files.elf)?,
            path_arg(&files.object)?,
        ],
    )?;
    run_tool(
        root,
        "llvm-objcopy",
        &[
            "-O",
            "binary",
            path_arg(&files.elf)?,
            path_arg(&files.image)?,
        ],
    )?;

    fs::write(&files.readme, boot_readme(&files))
        .map_err(|err| format!("write {}: {err}", files.readme.display()))?;
    fs::write(&files.expected_serial, expected_arm64_serial())
        .map_err(|err| format!("write {}: {err}", files.expected_serial.display()))?;
    fs::write(&files.run_script, qemu_run_script())
        .map_err(|err| format!("write {}: {err}", files.run_script.display()))?;

    #[cfg(unix)]
    {
        let mut perms = fs::metadata(&files.run_script)
            .map_err(|err| format!("metadata {}: {err}", files.run_script.display()))?
            .permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&files.run_script, perms)
            .map_err(|err| format!("chmod {}: {err}", files.run_script.display()))?;
    }

    Ok(files)
}

fn verify_arm64_qemu_boot_files(files: &Arm64QemuBootFiles) -> Result<(), String> {
    let image_len = fs::metadata(&files.image)
        .map_err(|err| format!("metadata {}: {err}", files.image.display()))?
        .len();
    if image_len == 0 {
        return Err(format!("{} is empty", files.image.display()));
    }

    run_tool(
        files
            .elf
            .parent()
            .ok_or_else(|| format!("invalid ELF path {}", files.elf.display()))?,
        "llvm-readelf",
        &["-h", path_arg(&files.elf)?],
    )?;
    println!(
        "KUMO arm64 boot files verified: {} ({} bytes)",
        files.image.display(),
        image_len
    );
    Ok(())
}

fn maybe_run_qemu(files: &Arm64QemuBootFiles) -> Result<(), String> {
    if command_exists("qemu-system-aarch64") {
        println!(
            "qemu-system-aarch64 found; interactive boot script is {}",
            files.run_script.display()
        );
    } else {
        println!(
            "qemu-system-aarch64 not found; boot with {} once QEMU is installed",
            files.run_script.display()
        );
    }
    Ok(())
}

fn run_qemu_smoke_if_available(files: &Arm64QemuBootFiles) -> Result<(), String> {
    if !command_exists("qemu-system-aarch64") {
        println!("qemu-system-aarch64 not found; skipping arm64 QEMU smoke");
        return Ok(());
    }

    run_qemu_serial_smoke(files)
}

fn run_qemu_serial_smoke(files: &Arm64QemuBootFiles) -> Result<(), String> {
    let mut child = Command::new("qemu-system-aarch64")
        .args([
            "-M",
            "virt",
            "-cpu",
            "cortex-a72",
            "-display",
            "none",
            "-serial",
            "stdio",
            "-monitor",
            "none",
            "-kernel",
            path_arg(&files.elf)?,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("spawn qemu-system-aarch64 qemu smoke: {err}"))?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "qemu smoke stdout unavailable".to_owned())?;
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut reader = stdout;
        let mut buffer = [0_u8; 4096];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    if tx.send(buffer[..n].to_vec()).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "qemu smoke stdin unavailable".to_owned())?;

    let smoke_result: Result<(), String> = (|| {
        let mut transcript = Vec::new();
        read_serial_until(
            &rx,
            &mut transcript,
            "boot transcript",
            &[b"[NIJIGUMO] HANDOFF COMPLETE", b"READY\n"],
            Duration::from_secs(3),
        )?;

        // Fail the smoke if Sora faulted at runtime. The kernel masks
        // `SoraExhausted` by falling back to the EL0 payload, so `READY`
        // alone is false confidence (FORECAST/001 §5.1).
        let transcript_str = String::from_utf8_lossy(&transcript);
        if transcript_str.contains("*** EL0 FAULT")
            || transcript_str.contains("SoraExhausted")
            || transcript_str.contains("payload fallback")
        {
            return Err(format!(
                "Sora EL0 fault detected in smoke transcript:\n{transcript_str}"
            ));
        }

        stdin
            .write_all(b"HELLO\r")
            .map_err(|err| format!("write qemu smoke serial input: {err}"))?;
        stdin
            .flush()
            .map_err(|err| format!("flush qemu smoke serial input: {err}"))?;
        read_serial_until(
            &rx,
            &mut transcript,
            "serial echo",
            &[b"HELLO\r\n"],
            Duration::from_secs(3),
        )?;

        stdin
            .write_all(b"AB\x7fC\r")
            .map_err(|err| format!("write qemu smoke delete input: {err}"))?;
        stdin
            .flush()
            .map_err(|err| format!("flush qemu smoke delete input: {err}"))?;
        read_serial_until(
            &rx,
            &mut transcript,
            "serial delete echo",
            &[b"AB\x08 \x08C\r\n"],
            Duration::from_secs(3),
        )?;
        Ok(())
    })();

    stop_qemu_child(&mut child);

    let mut stderr = String::new();
    if let Some(mut pipe) = child.stderr.take() {
        let _ = pipe.read_to_string(&mut stderr);
    }

    smoke_result?;

    println!("KUMO QEMU smoke green: READY reached, serial echo worked, Delete erased");
    Ok(())
}

/// The x86 smokes read the kernel's INFO-level checkpoint lines from COM1. Since J559 the
/// default console level is WARNING (INFO goes to dmesg only), which left every x86 smoke
/// blind, so they build a verbose kernel unless the caller already chose a level.
fn x86_smoke_console_level() {
    // The glass has its own level since J984_r51_001 (quiet by default), and the Nijigumo smoke
    // reads first light there as well. — TEAL (J987_r54_002)
    for level in ["KUMO_CONSOLE_LOGLEVEL", "KUMO_GLASS_LOGLEVEL"] {
        if env::var_os(level).is_none() {
            env::set_var(level, "7");
        }
    }
}

fn run_x86_qemu_smoke(root: &Path) -> Result<(), String> {
    if !command_exists("qemu-system-x86_64") {
        return Err("qemu-system-x86_64 is required for the x86 smoke".to_owned());
    }
    x86_smoke_console_level();

    let build_script = root.join("scripts/x86-multiboot.sh");
    run_tool(root, "bash", &[path_arg(&build_script)?, "build"])?;

    let kernel = root.join("target/x86_64-unknown-none/release/kumo-kernel.bin");
    let kernel_len = fs::metadata(&kernel)
        .map_err(|err| format!("metadata {}: {err}", kernel.display()))?
        .len();
    if kernel_len == 0 {
        return Err(format!("{} is empty", kernel.display()));
    }
    let initrd = root.join(X86_MULTIBOOT_INITRD_PATH);
    let initrd_bytes = fs::read(&initrd)
        .map_err(|err| format!("read x86 Multiboot initrd {}: {err}", initrd.display()))?;
    let hello = kumo_abi::find_file(&initrd_bytes, HELLO_PATH)
        .map_err(|err| format!("validate x86 Multiboot initrd: {err:?}"))?
        .ok_or_else(|| format!("{} does not contain {HELLO_PATH}", initrd.display()))?;
    validate_x86_64_kernel_elf(hello.bytes)
        .map_err(|err| format!("validate {} from x86 initrd: {err}", HELLO_PATH))?;

    let mut child = Command::new("qemu-system-x86_64")
        .args([
            "-kernel",
            path_arg(&kernel)?,
            "-initrd",
            path_arg(&initrd)?,
            "-cpu",
            "max,+x2apic",
            "-m",
            "1088",
            "-display",
            "none",
            "-no-reboot",
            "-serial",
            "stdio",
            "-monitor",
            "none",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("spawn qemu-system-x86_64 x86 smoke: {err}"))?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "x86 smoke stdout unavailable".to_owned())?;
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut reader = stdout;
        let mut buffer = [0_u8; 4096];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    if tx.send(buffer[..n].to_vec()).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    let bootinfo = x86_bootinfo_marker("MULTIBOOT");
    let mut transcript = Vec::new();
    let smoke_result = read_serial_until(
        &rx,
        &mut transcript,
        "x86 first-light proof",
        &[
            b"[MUREX] KUMO x86_64 first light (Multiboot/GRUB)",
            b"MULTIBOOT INITRD   Check     1 module  KUMORD01",
            b"bin/hello",
            bootinfo.as_bytes(),
            b"phys<512G   OK",
            b"M1 MEMORY PLAN     Check",
            b"kernel+initrd excluded",
            b"KERNEL CR3 / PHYSMAP Check",
            b"RAM WB  holes UC/NX  high RAM yes",
            b"GDT / TSS          Check     kernel 0x08/0x10  user 0x23/0x1b  TR 0x28",
            b"ACPI TABLES        Check     RSDP",
            b"ACPI MADT          Check     APIC",
            b"ACPI IRQ ROUTE     Check     ISA IRQ 0 -> GSI 2  IOAPIC 0xfec00000 base 0  high edge  override candidate   OK",
            b"IOAPIC HW          Check     id 0  ver 0x20  entries 24  GSI 0-23 contains 2   OK",
            b"IOAPIC INPUT       Check     GSI 2 pin 2  vec 0x00 fixed physical dest 0  high edge masked idle rirr 0   OK",
            b"IOAPIC PLAN        Check     GSI 2 pin 2  vec 0x31 fixed physical dest 0  high edge masked  raw 0x00000000:0x00010031   OK",
            b"IOAPIC WRITE       Check     GSI 2 pin 2  wrote 0x00000000:0x00010031  readback 0x00000000:0x00010031 masked   OK",
            b"IDT / TOWER        Check     int3 caught + resumed",
            // FP/SIMD boundary (j455): CR0/CR4 values are CPU-dependent; match the OK-only
            // "SSE on" prefix (the FAIL branch has no such text). — KESTREL
            b"FPSIMD / SSE       Check     SSE on",
            b"FPSIMD / XSAVE     Check     AVX on  XCR0 0x7  standard 832b image   OK",
            b"RING3 / FRAMES     Check",
            b"RING3 / PAGING     Check     private CR3  RX code 0x8000000000  NX stack 0x10000000000  4K guard   OK",
            b"RING3 / INT80      Check     CPL3 entered  2 calls  ping 0x4b554d4fc0decafe  exit 0   OK",
            b"FPSIMD / SWITCH   Check     CPL3 2 contexts  4 int80  private CR3",
            b"distinct ymm[255:128] survived   OK",
            b"PIC / PIT          Check     1193182 Hz input  20 Hz tick  IRQ 0  hb 3t   OK",
            b"x2APIC / TIMER    Check",
            b"20 Hz tick  vec 48  hb 3t   OK",
            b"IOAPIC DISPATCH    Check     vec 0x31 software probe counted + EOI  seen 1   OK",
            b"IOAPIC TIMER       Check     PIC IRQ0 masked  GSI 2 vec 0x31 unmasked  hb 3t via I/O APIC   OK",
            b"TIMER SOURCE       Check     local APIC vec 0x30 canonical  I/O APIC route re-masked  hb 3t  ioapic +0   OK",
            b"CONTEXT SWITCH     Check     2 kthreads  16 switches  work 6  callee-saved + stack resume   OK",
            b"PREEMPT SCHED      Check     2 kthreads",
            b"timer-preempted both bodies   OK",
            b"hello from a native KUMO program!",
            b"USER ELF / FRAMES  Check",
            b"USER ELF / ENGINE  Check     3 PT_LOAD  entry 0x8000000000  boot h1  5 int80",
            b"wrote 34b  2 switches  exit 0   OK",
            b"x86_64 MUREX core online, first light reached; starting Sora.",
            b"hello from Sora via SVC",
            b"SORA EL0           Check",
            b"SORA HANDSHAKE     Check     root channel: \"sora ack\"   OK",
            b"x86_64 MUREX userland online: Sora serving; HALTING.",
        ],
        Duration::from_secs(40),
    )
    .and_then(|()| validate_x86_smoke_transcript(&transcript));

    stop_qemu_child(&mut child);

    let mut stderr = String::new();
    if let Some(mut pipe) = child.stderr.take() {
        let _ = pipe.read_to_string(&mut stderr);
    }
    smoke_result.map_err(|err| {
        if stderr.is_empty() {
            err
        } else {
            format!("{err}\nqemu stderr:\n{stderr}")
        }
    })?;

    println!(
        "KUMO x86 QEMU smoke green: full Multiboot physical map + kernel-owned CR3/high-RAM probe, shared frame allocation + initrd native ELF on shared SyscallEngine, scheduled CPL3/int80, real cooperative/timer-preempted contexts, private process CR3, CPUID-gated AVX/XCR0 plus eager XSAVE ownership across two CPL3 contexts, int3 + interrupt-transparent FP/SIMD state, and the PIC/PIT/x2APIC/I/O APIC chain all proven"
    );
    Ok(())
}

/// What OVMF boots Nijigumo from in an x86 UEFI smoke.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum X86UefiMedia {
    /// `x86-niji-smoke`: the staged `generic-uefi-x86_64` ESP as a read-only QEMU FAT drive.
    EspDirectory,
    /// `x86-uefi-smoke`: the `scripts/mkiso.sh amd64` product (the media `./build.sh amd64 iso`
    /// ships) as a CD. j909 (PLAN/025 X4): this lane was OVMF -> GRUB -> Multiboot2 until the NUC
    /// proved Nijigumo on metal; Multiboot2 stays covered by the legacy-BIOS netboot smoke.
    Iso,
}

impl X86UefiMedia {
    fn name(self) -> &'static str {
        match self {
            Self::EspDirectory => "x86-niji-smoke",
            Self::Iso => "x86-uefi-smoke",
        }
    }
}

/// PLAN/025 X1: OVMF boots Nijigumo, Nijigumo hands the x86 kernel a BootInfo, and first light
/// completes with ACPI found through BootInfo, on COM1, on the glass (j905) and on a PCI serial
/// mirror (j907). No GRUB, no Multiboot.
fn run_x86_nijigumo_smoke(root: &Path, media: X86UefiMedia) -> Result<(), String> {
    if !command_exists("qemu-system-x86_64") {
        return Err(format!(
            "qemu-system-x86_64 is required for {}",
            media.name()
        ));
    }
    if media == X86UefiMedia::Iso {
        for program in ["mformat", "xorriso"] {
            if !command_exists(program) {
                return Err(format!(
                    "{program} is required for {} (brew install mtools xorriso)",
                    media.name()
                ));
            }
        }
    }
    x86_smoke_console_level();
    let (ovmf_code, ovmf_vars_template) = find_ovmf_firmware()?;
    image(root, Arch::X86_64, HardwareTarget::GenericUefiX86_64, None)?;
    let esp = root.join("build/images/generic-uefi-x86_64");
    if !esp.join("EFI/BOOT/BOOTX64.EFI").is_file() {
        return Err(format!("{} has no EFI/BOOT/BOOTX64.EFI", esp.display()));
    }

    let out_dir = root.join("target").join(media.name());
    fs::create_dir_all(&out_dir).map_err(|err| format!("create {}: {err}", out_dir.display()))?;
    let monitor = format!("target/{}/monitor.sock", media.name());
    let ovmf_vars = out_dir.join("OVMF_VARS.fd");
    fs::copy(&ovmf_vars_template, &ovmf_vars).map_err(|err| {
        format!(
            "copy OVMF variables {} to {}: {err}",
            ovmf_vars_template.display(),
            ovmf_vars.display()
        )
    })?;
    let code_drive = format!(
        "if=pflash,unit=0,format=raw,readonly=on,file={}",
        ovmf_code.display()
    );
    let vars_drive = format!("if=pflash,unit=1,format=raw,file={}", ovmf_vars.display());
    let boot_drive = match media {
        // Read-only vvfat behind a snapshot overlay: the disk looks writable to firmware, but any
        // write (NvVars and the like) lands in a throwaway temp file, never in the staged ESP.
        X86UefiMedia::EspDirectory => format!("format=raw,snapshot=on,file=fat:{}", esp.display()),
        X86UefiMedia::Iso => {
            let iso = out_dir.join("kumo-amd64.iso");
            let mkiso = root.join("scripts/mkiso.sh");
            run_tool(
                root,
                "bash",
                &[path_arg(&mkiso)?, "amd64", path_arg(&iso)?, path_arg(&esp)?],
            )?;
            format!("format=raw,media=cdrom,readonly=on,file={}", iso.display())
        }
    };
    // j907: a PCI 16550 standing in for the NUC's AMT Serial-over-LAN UART; KUMO must find it
    // and mirror COM1 to it.
    let sol_log = out_dir.join("pci-serial.log");
    let _ = fs::remove_file(&sol_log);
    let mut child = Command::new("qemu-system-x86_64")
        .args(["-machine", "q35", "-drive"])
        .arg(&code_drive)
        .args(["-drive"])
        .arg(&vars_drive)
        .args(["-drive"])
        .arg(&boot_drive)
        .args([
            "-net",
            "none",
            "-cpu",
            "max,+x2apic",
            "-m",
            "1088",
            "-display",
            "none",
            "-serial",
            "stdio",
            "-chardev",
        ])
        .arg(format!("file,id=sol,path={}", sol_log.display()))
        .args(["-device", "pci-serial,chardev=sol", "-monitor"])
        // j905: a monitor socket for the glass screendump. Relative to `root` (the QEMU cwd)
        // because macOS caps a unix socket path at 104 bytes and worktree paths are long.
        .arg(format!("unix:{monitor},server,nowait"))
        .arg("-no-reboot")
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("spawn qemu-system-x86_64 {}: {err}", media.name()))?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "x86 Nijigumo smoke stdout unavailable".to_owned())?;
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut reader = stdout;
        let mut buffer = [0_u8; 4096];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    if tx.send(buffer[..n].to_vec()).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    let mut transcript = Vec::new();
    let reached_first_light = read_serial_until(
        &rx,
        &mut transcript,
        "x86 UEFI/Nijigumo first-light proof",
        &[b"x86_64 MUREX userland online: Sora serving; HALTING."],
        Duration::from_secs(60),
    );
    let smoke_result = match reached_first_light {
        Ok(()) => validate_x86_niji_smoke_transcript(&transcript)
            .and_then(|()| x86_niji_glass_proof(root, &out_dir, &monitor))
            .and_then(|()| x86_niji_serial_mirror_proof(&transcript, &sol_log)),
        Err(err) => Err(format!(
            "{err}\nx86 Nijigumo transcript:\n{}",
            String::from_utf8_lossy(&transcript)
        )),
    };

    stop_qemu_child(&mut child);
    let mut stderr = String::new();
    if let Some(mut pipe) = child.stderr.take() {
        let _ = pipe.read_to_string(&mut stderr);
    }
    smoke_result.map_err(|err| {
        if stderr.is_empty() {
            err
        } else {
            format!("{err}\nqemu stderr:\n{stderr}")
        }
    })?;

    println!(
        "KUMO {} green: OVMF -> {} -> Nijigumo BOOTX64.EFI -> BootInfo carried the initrd, firmware memory map, ACPI RSDP and GOP; first light completed on COM1, on the glass and on the PCI serial mirror",
        media.name(),
        match media {
            X86UefiMedia::EspDirectory => "the staged ESP",
            X86UefiMedia::Iso => "the amd64 ISO product",
        }
    );
    Ok(())
}

fn validate_x86_niji_smoke_transcript(transcript: &[u8]) -> Result<(), String> {
    validate_x86_first_light_transcript(transcript, "Nijigumo/UEFI", "NIJIGUMO")?;
    let text = String::from_utf8_lossy(transcript);
    for marker in [
        "BOOTX64.EFI loaded",
        "ACPI RSDP    : 0x",
        "handoff      : VALID",
        "NIJIGUMO PAGE TABLES Check     firmware CR3",
        "via Nijigumo   OK",
        "FRAMEBUFFER CONSOLE Check",
        "write-combining",
        "SERIAL MIRROR      Check     PCI 00:",
        "drv-fb: snapshot fb geometry ",
        "RNG SEED           Check     seeded from firmware",
    ] {
        if !text.contains(marker) {
            return Err(format!(
                "x86 Nijigumo smoke transcript missing {marker:?}:\n{text}"
            ));
        }
    }
    if text.contains("GNU GRUB") || text.contains("multiboot:") {
        return Err(format!(
            "x86 Nijigumo smoke went through a Multiboot loader:\n{text}"
        ));
    }
    Ok(())
}

/// The last line of x86 first light, which the glass must show at HALTING.
const X86_FIRST_LIGHT_LAST_LINE: &str = "x86_64 MUREX userland online: Sora serving; HALTING.";
/// The kernel console's PSF2 font, the very bytes `kumo-fbcon` renders with.
const KUMO_CONSOLE_PSF: &[u8] = include_bytes!("../../hal/kumo-fbcon/font8x16.psf");
/// `kumo_fbcon::FG` / `BG` as the screendump's RGB bytes (grey, so RGB and BGR agree).
const KUMO_CONSOLE_FG: [u8; 3] = [0xee, 0xee, 0xee];
const KUMO_CONSOLE_BG: [u8; 3] = [0x00, 0x00, 0x00];

/// j905 (PLAN/025 X2): ask QEMU for the scanout and require the kernel's last first-light line
/// on it. Before X2 the glass at this point still showed Nijigumo's "Loading MUREX" text.
fn x86_niji_glass_proof(root: &Path, out_dir: &Path, monitor_path: &str) -> Result<(), String> {
    use std::os::unix::net::UnixStream;

    let ppm = out_dir.join("glass.ppm");
    let _ = fs::remove_file(&ppm);
    let mut monitor = UnixStream::connect(root.join(monitor_path))
        .map_err(|err| format!("connect to the QEMU monitor {monitor_path}: {err}"))?;
    monitor
        .set_read_timeout(Some(Duration::from_millis(500)))
        .map_err(|err| format!("monitor timeout: {err}"))?;
    // Give the final sfence'd line a moment, then ask for the scanout; QEMU writes the file
    // before it prints the next prompt.
    thread::sleep(Duration::from_millis(300));
    writeln!(monitor, "screendump {}", ppm.display())
        .map_err(|err| format!("send screendump: {err}"))?;
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut reply = Vec::new();
    let mut buffer = [0_u8; 1024];
    loop {
        if let Ok(bytes) = fs::read(&ppm) {
            if let Some((width, height, _)) = parse_ppm(&bytes) {
                if bytes.len()
                    >= ppm_pixel_offset(&bytes).unwrap_or(usize::MAX) + width * height * 3
                {
                    break;
                }
            }
        }
        if Instant::now() > deadline {
            return Err(format!(
                "QEMU wrote no screendump at {} (monitor said {:?})",
                ppm.display(),
                String::from_utf8_lossy(&reply)
            ));
        }
        if let Ok(n) = monitor.read(&mut buffer) {
            reply.extend_from_slice(&buffer[..n]);
        }
    }
    let bytes = fs::read(&ppm).map_err(|err| format!("read {}: {err}", ppm.display()))?;
    let (width, height, pixels) =
        parse_ppm(&bytes).ok_or_else(|| format!("{} is not a binary PPM", ppm.display()))?;
    match find_console_line(pixels, width, height, X86_FIRST_LIGHT_LAST_LINE) {
        Some(row) => {
            println!(
                "glass: {width}x{height} screendump {} shows {X86_FIRST_LIGHT_LAST_LINE:?} at text row {row}",
                ppm.display()
            );
            Ok(())
        }
        None => Err(format!(
            "the glass ({width}x{height}, {}) does not show {X86_FIRST_LIGHT_LAST_LINE:?} in the KUMO console font",
            ppm.display()
        )),
    }
}

/// j907: the PCI 16550 (QEMU's stand-in for AMT Serial-over-LAN) must carry exactly what COM1
/// carried, from the first-light banner through HALTING.
fn x86_niji_serial_mirror_proof(transcript: &[u8], sol_log: &Path) -> Result<(), String> {
    let mut mirror = Vec::new();
    for _ in 0..20 {
        mirror = fs::read(sol_log).unwrap_or_default();
        if find_bytes(&mirror, X86_FIRST_LIGHT_LAST_LINE.as_bytes()).is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    let com1 = kernel_console_span(transcript)
        .ok_or_else(|| "COM1 transcript has no first-light span".to_owned())?;
    let pci = kernel_console_span(&mirror).ok_or_else(|| {
        format!(
            "the PCI serial mirror {} has no first-light span:\n{}",
            sol_log.display(),
            String::from_utf8_lossy(&mirror)
        )
    })?;
    if com1 != pci {
        return Err(format!(
            "the PCI serial mirror differs from COM1 ({} vs {} bytes):\n{}",
            pci.len(),
            com1.len(),
            String::from_utf8_lossy(pci)
        ));
    }
    println!(
        "serial mirror: {} bytes of first light on the PCI 16550 match COM1 exactly",
        pci.len()
    );
    Ok(())
}

/// From the `[MUREX] KUMO x86_64 first light` banner through the end of the HALTING line.
fn kernel_console_span(bytes: &[u8]) -> Option<&[u8]> {
    let start = find_bytes(bytes, b"[MUREX] KUMO x86_64 first light")?;
    let end = start
        + find_bytes(&bytes[start..], X86_FIRST_LIGHT_LAST_LINE.as_bytes())?
        + X86_FIRST_LIGHT_LAST_LINE.len();
    Some(&bytes[start..end])
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Byte offset of a binary PPM's pixel data.
fn ppm_pixel_offset(bytes: &[u8]) -> Option<usize> {
    // "P6" ws width ws height ws maxval single-ws, comments not used by QEMU.
    let mut fields = 0;
    let mut i = 0;
    while fields < 4 {
        while bytes.get(i)?.is_ascii_whitespace() {
            i += 1;
        }
        while !bytes.get(i)?.is_ascii_whitespace() {
            i += 1;
        }
        fields += 1;
    }
    Some(i + 1)
}

/// `(width, height, rgb bytes)` of a binary 8-bit PPM (what QEMU's `screendump` writes).
fn parse_ppm(bytes: &[u8]) -> Option<(usize, usize, &[u8])> {
    if !bytes.starts_with(b"P6") {
        return None;
    }
    let offset = ppm_pixel_offset(bytes)?;
    let header = std::str::from_utf8(&bytes[..offset]).ok()?;
    let mut fields = header.split_ascii_whitespace().skip(1);
    let width: usize = fields.next()?.parse().ok()?;
    let height: usize = fields.next()?.parse().ok()?;
    let maxval: usize = fields.next()?.parse().ok()?;
    let end = offset.checked_add(width.checked_mul(height)?.checked_mul(3)?)?;
    (maxval == 255 && bytes.len() >= end).then(|| (width, height, &bytes[offset..end]))
}

/// The 8x16 PSF2 glyph rows for a printable ASCII byte (`?` otherwise), as kumo-fbcon picks them.
fn console_glyph(ch: u8) -> &'static [u8] {
    let field = |offset: usize| {
        u32::from_le_bytes(KUMO_CONSOLE_PSF[offset..offset + 4].try_into().unwrap()) as usize
    };
    let (header, charsize) = (field(8), field(20));
    let index = if (0x20..=0x7e).contains(&ch) {
        ch
    } else {
        b'?'
    } as usize;
    &KUMO_CONSOLE_PSF[header + index * charsize..header + (index + 1) * charsize]
}

/// The text row (counted in 16-pixel cells from the top) whose leftmost cells show `line`
/// exactly as the kernel console renders it, or `None`.
fn find_console_line(rgb: &[u8], width: usize, height: usize, line: &str) -> Option<usize> {
    const GLYPH_W: usize = 8;
    const GLYPH_H: usize = 16;
    if line.len() * GLYPH_W > width {
        return None;
    }
    (0..height / GLYPH_H).find(|&row| {
        line.bytes().enumerate().all(|(col, ch)| {
            console_glyph(ch).iter().enumerate().all(|(ry, &bits)| {
                (0..GLYPH_W).all(|rx| {
                    let on = (bits >> (7 - rx)) & 1 != 0;
                    let px = ((row * GLYPH_H + ry) * width + col * GLYPH_W + rx) * 3;
                    rgb[px..px + 3] == if on { KUMO_CONSOLE_FG } else { KUMO_CONSOLE_BG }
                })
            })
        })
    })
}

fn find_ovmf_firmware() -> Result<(PathBuf, PathBuf), String> {
    let code_override = env::var_os("KUMO_OVMF_CODE").map(PathBuf::from);
    let vars_override = env::var_os("KUMO_OVMF_VARS").map(PathBuf::from);
    match (code_override, vars_override) {
        (Some(code), Some(vars)) => {
            if !code.is_file() {
                return Err(format!("KUMO_OVMF_CODE is not a file: {}", code.display()));
            }
            if !vars.is_file() {
                return Err(format!("KUMO_OVMF_VARS is not a file: {}", vars.display()));
            }
            return Ok((code, vars));
        }
        (Some(_), None) | (None, Some(_)) => {
            return Err(
                "set both KUMO_OVMF_CODE and KUMO_OVMF_VARS when overriding OVMF discovery"
                    .to_owned(),
            );
        }
        (None, None) => {}
    }

    for (code, vars) in [
        (
            "/opt/homebrew/share/qemu/edk2-x86_64-code.fd",
            "/opt/homebrew/share/qemu/edk2-i386-vars.fd",
        ),
        (
            "/usr/local/share/qemu/edk2-x86_64-code.fd",
            "/usr/local/share/qemu/edk2-i386-vars.fd",
        ),
        (
            "/usr/share/qemu/edk2-x86_64-code.fd",
            "/usr/share/qemu/edk2-i386-vars.fd",
        ),
        (
            "/usr/share/OVMF/OVMF_CODE.fd",
            "/usr/share/OVMF/OVMF_VARS.fd",
        ),
        (
            "/usr/share/OVMF/OVMF_CODE_4M.fd",
            "/usr/share/OVMF/OVMF_VARS_4M.fd",
        ),
        (
            "/usr/share/edk2/x64/OVMF_CODE.fd",
            "/usr/share/edk2/x64/OVMF_VARS.fd",
        ),
        (
            "/usr/share/edk2/ovmf/OVMF_CODE.fd",
            "/usr/share/edk2/ovmf/OVMF_VARS.fd",
        ),
    ] {
        let code = PathBuf::from(code);
        let vars = PathBuf::from(vars);
        if code.is_file() && vars.is_file() {
            return Ok((code, vars));
        }
    }

    Err(
        "could not find a matching OVMF code/variables pair; set KUMO_OVMF_CODE and KUMO_OVMF_VARS"
            .to_owned(),
    )
}

/// The kernel's BootInfo line, with the ABI version this tree builds.
fn x86_bootinfo_marker(source: &str) -> String {
    format!("{source} BOOTINFO Check     ABIv{} ", kumo_abi::ABI_VERSION)
}

// U3b: these are emitted by the same POST function on both architectures. — MILVUS
const X86_USERLAND_POST_MARKERS: &[&str] = &[
    "CONSOLE ROUTE      Check     probe ",
    "BLOCK SERVE        Check     2 req  16b  via sora   OK",
    "BLOCK FAT32        Check     sector 0 BPB  via sora   OK",
    "BLOCK FILE         Check     HELLO.TXT +4b @1  via sora   OK",
    "HANDLE XFER        Check     net channel  via sora   OK",
    "PORT BIND          Check     channel signal  via eng   OK",
    "NET LOOPBACK       Check     ping +conn +pipe  via sora   OK",
];

fn validate_x86_smoke_transcript(transcript: &[u8]) -> Result<(), String> {
    validate_x86_first_light_transcript(transcript, "Multiboot/GRUB", "MULTIBOOT")
}

/// The x86 first-light checkpoints every loader must reach. `entry` names the loader in the
/// banner and `source` prefixes the handoff checks (PLAN/025: Multiboot or Nijigumo).
fn validate_x86_first_light_transcript(
    transcript: &[u8],
    entry: &str,
    source: &str,
) -> Result<(), String> {
    let text = String::from_utf8_lossy(transcript);
    let banner = format!("[MUREX] KUMO x86_64 first light ({entry})");
    let initrd = format!("{source} INITRD   Check     1 module  KUMORD01");
    let bootinfo = x86_bootinfo_marker(source);
    for marker in [
        banner.as_str(),
        initrd.as_str(),
        "bin/hello",
        bootinfo.as_str(),
        "phys<512G   OK",
        "M1 MEMORY PLAN     Check",
        "kernel+initrd excluded",
        "KERNEL CR3 / PHYSMAP Check",
        "RAM WB  holes UC/NX  high RAM yes",
        "GDT / TSS          Check     kernel 0x08/0x10  user 0x23/0x1b  TR 0x28",
        "ACPI TABLES        Check     RSDP",
        "ACPI MADT          Check     APIC",
        "ACPI IRQ ROUTE     Check     ISA IRQ 0 -> GSI 2  IOAPIC 0xfec00000 base 0  high edge  override candidate   OK",
        "IOAPIC HW          Check     id 0  ver 0x20  entries 24  GSI 0-23 contains 2   OK",
        "IOAPIC INPUT       Check     GSI 2 pin 2  vec 0x00 fixed physical dest 0  high edge masked idle rirr 0   OK",
        "IOAPIC PLAN        Check     GSI 2 pin 2  vec 0x31 fixed physical dest 0  high edge masked  raw 0x00000000:0x00010031   OK",
        "IOAPIC WRITE       Check     GSI 2 pin 2  wrote 0x00000000:0x00010031  readback 0x00000000:0x00010031 masked   OK",
        "IDT / TOWER        Check     int3 caught + resumed",
        "FPSIMD / SSE       Check     SSE on",
        "FPSIMD / XSAVE     Check     AVX on  XCR0 0x7  standard 832b image   OK",
        "RING3 / FRAMES     Check",
        "RING3 / PAGING     Check     private CR3  RX code 0x8000000000  NX stack 0x10000000000  4K guard   OK",
        "RING3 / INT80      Check     CPL3 entered  2 calls  ping 0x4b554d4fc0decafe  exit 0   OK",
        "FPSIMD / SWITCH   Check     CPL3 2 contexts  4 int80  private CR3",
        "distinct ymm[255:128] survived   OK",
        "PIC / PIT          Check     1193182 Hz input  20 Hz tick  IRQ 0  hb 3t   OK",
        "x2APIC / TIMER    Check",
        "20 Hz tick  vec 48  hb 3t   OK",
        "IOAPIC DISPATCH    Check     vec 0x31 software probe counted + EOI  seen 1   OK",
        "IOAPIC TIMER       Check     PIC IRQ0 masked  GSI 2 vec 0x31 unmasked  hb 3t via I/O APIC   OK",
        "TIMER SOURCE       Check     local APIC vec 0x30 canonical  I/O APIC route re-masked  hb 3t  ioapic +0   OK",
        "CONTEXT SWITCH     Check     2 kthreads  16 switches  work 6  callee-saved + stack resume   OK",
        "PREEMPT SCHED      Check     2 kthreads",
        "timer-preempted both bodies   OK",
        "hello from a native KUMO program!",
        "USER ELF / FRAMES  Check",
        "USER ELF / ENGINE  Check     3 PT_LOAD  entry 0x8000000000  boot h1  5 int80",
        "wrote 34b  2 switches  exit 0   OK",
        // j912 (PLAN/026 U2): first light hands over to Sora instead of halting.
        "x86_64 MUREX core online, first light reached; starting Sora.",
        "hello from Sora via SVC",
        "SORA INITRD        Check     bin/sora",
        "SORA EL0           Check",
        "serving   OK",
        "SORA HANDSHAKE     Check     root channel: \"sora ack\"   OK",
        "x86_64 MUREX userland online: Sora serving; HALTING.",
    ] {
        if !text.contains(marker) {
            return Err(format!("x86 smoke transcript missing {marker:?}:\n{text}"));
        }
    }
    // j913 (PLAN/026 U3a): Sora starts the architecture-neutral services on x86 too.
    for marker in [
        "[  OK  ] drv-blk: online, initrd block device",
        "blk-rt: ok",
        "blk-wr: ok",
        "fatfs-blk: HELLO.TXT = hello!",
        "lua-repl: 42",
        "persona-posix: tty read ok",
        "[  OK  ] identityd: online, 3 accounts",
        "[  OK  ] ttyd: online, console line discipline",
    ] {
        if !text.contains(marker) {
            return Err(format!(
                "x86 smoke transcript missing service line {marker:?}:\n{text}"
            ));
        }
    }
    for marker in X86_USERLAND_POST_MARKERS {
        if !text.contains(marker) {
            return Err(format!(
                "x86 smoke transcript missing userspace POST {marker:?}:\n{text}"
            ));
        }
    }
    if text.contains("FAIL")
        || text.contains("TOWER-x86: fatal exception")
        || text.contains("drv-fb: bootinfo map fail")
        || text.contains("sora: console koid fail")
    {
        return Err(format!("x86 smoke transcript contains a failure:\n{text}"));
    }
    Ok(())
}

fn read_serial_until(
    rx: &Receiver<Vec<u8>>,
    transcript: &mut Vec<u8>,
    context: &str,
    needles: &[&[u8]],
    timeout: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    loop {
        if needles
            .iter()
            .all(|needle| contains_bytes(transcript, needle))
        {
            return Ok(());
        }

        let now = Instant::now();
        if now >= deadline {
            return Err(format!(
                "qemu serial {context} missing {:?}; got {:?}",
                needles
                    .iter()
                    .map(|needle| String::from_utf8_lossy(needle).into_owned())
                    .collect::<Vec<_>>(),
                String::from_utf8_lossy(transcript)
            ));
        }

        let remaining = deadline.saturating_duration_since(now);
        match rx.recv_timeout(remaining.min(Duration::from_millis(100))) {
            Ok(bytes) => transcript.extend_from_slice(&bytes),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(format!(
                    "qemu serial stream closed while waiting for {context}"
                ));
            }
        }
    }
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

fn stop_qemu_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn host_stage_product_path(root: &Path) -> PathBuf {
    root.join("build/host")
        .join(format!("kumo-stage-a-smoke{}", env::consts::EXE_SUFFIX))
}

fn run_product_self_test(path: &Path) -> Result<(), String> {
    let status = Command::new(path)
        .arg("--self-test")
        .status()
        .map_err(|err| format!("run {} --self-test: {err}", path.display()))?;

    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "{} --self-test failed with {status}",
            path.display()
        ))
    }
}

fn run_tool(cwd: &Path, program: &str, args: &[&str]) -> Result<(), String> {
    let status = Command::new(program)
        .args(args)
        .current_dir(cwd)
        .status()
        .map_err(|err| format!("spawn {} {}: {err}", program, args.join(" ")))?;

    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "{} {} failed with {status}",
            program,
            args.join(" ")
        ))
    }
}

fn path_arg(path: &Path) -> Result<&str, String> {
    path.to_str()
        .ok_or_else(|| format!("path is not UTF-8: {}", path.display()))
}

fn command_exists(program: &str) -> bool {
    let Some(path) = env::var_os("PATH") else {
        return false;
    };

    env::split_paths(&path).any(|dir| dir.join(program).is_file())
}

fn expected_arm64_serial() -> &'static str {
    "[NIJIGUMO] HANDOFF COMPLETE abi=v1 arch=aarch64\n\
CPU MODE: Executive (EL1)\n\
AETHER: pending; boot map=QEMU-virt handoff unavailable in raw path\n\
READY\n"
}

fn qemu_run_script() -> &'static str {
    "#!/bin/sh\n\
set -eu\n\
DIR=$(CDPATH= cd -- \"$(dirname -- \"$0\")\" && pwd)\n\
exec qemu-system-aarch64 \\\n\
    -M virt \\\n\
    -cpu cortex-a72 \\\n\
    -display none \\\n\
    -serial stdio \\\n\
    -monitor none \\\n\
    -kernel \"$DIR/kumo-qemu-virt.elf\"\n"
}

fn boot_readme(files: &Arm64QemuBootFiles) -> String {
    format!(
        "KUMO arm64 QEMU virt boot files\n\n\
ELF: {}\n\
Raw image: {}\n\
Run script: {}\n\n\
Run once qemu-system-aarch64 is installed:\n\
  {}\n\n\
Expected serial transcript is in:\n\
  {}\n",
        files.elf.display(),
        files.image.display(),
        files.run_script.display(),
        files.run_script.display(),
        files.expected_serial.display()
    )
}

#[cfg(test)]
mod boot_manifest_tests {
    #[test]
    fn ax88_reference_is_default_off_and_orange_only() {
        for board in [
            "",
            "qemu-virt-aarch64",
            "thinkpad-x13s-gen1",
            "generic-uefi-x86_64",
            "orange-pi-5-plus",
        ] {
            assert_eq!(super::ax88_oracle_enabled(None, board), Ok(false));
            assert_eq!(super::ax88_oracle_enabled(Some("0"), board), Ok(false));
            assert_eq!(
                super::ax88_oracle_enabled(Some("1"), board).is_ok(),
                board == "orange-pi-5-plus"
            );
        }
        assert!(super::ax88_oracle_enabled(Some("true"), "orange-pi-5-plus").is_err());
    }

    #[test]
    fn firmware_nvme_oracle_is_explicit_and_orange_only() {
        use super::nvme_oracle_enabled;
        for board in [
            "",
            "qemu-virt-aarch64",
            "thinkpad-x13s-gen1",
            "generic-uefi-x86_64",
            "orange-pi-5-plus",
        ] {
            assert_eq!(nvme_oracle_enabled(None, board), Ok(false));
            assert_eq!(nvme_oracle_enabled(Some("0"), board), Ok(false));
            assert_eq!(
                nvme_oracle_enabled(Some("1"), board).is_ok(),
                board == "orange-pi-5-plus"
            );
        }
        assert_eq!(nvme_oracle_enabled(Some("1"), "orange-pi-5-plus"), Ok(true));
        assert!(nvme_oracle_enabled(Some("true"), "orange-pi-5-plus").is_err());
    }

    use super::{
        esp_uefi_path, parse_pl011_console_arg, render_boot_manifest, BOOT_MANIFEST_ESP_PATH,
    };
    use imager::{HardwareTarget, ImagePlan};
    use niji_uefi::{BootConfig, DtbSource};

    fn manifest_for(hardware: HardwareTarget) -> String {
        render_boot_manifest(&ImagePlan::new("", hardware), None, None)
    }

    /// The whole point of the manifest: what xtask writes, Nijigumo's own parser reads back,
    /// and the id it yields resolves to the same `kumo_bsp::Board` the imager built for. If
    /// producer and consumer ever drift, this fails rather than the board going unstamped on
    /// metal (DESIGN/017 §4 step 2).
    #[test]
    fn every_aarch64_target_round_trips_producer_to_consumer_to_board() {
        for hardware in [
            HardwareTarget::QemuVirtAarch64,
            HardwareTarget::ThinkPadX13sGen1,
            HardwareTarget::RaspberryPi5,
            HardwareTarget::OrangePi5Plus,
        ] {
            let text = manifest_for(hardware);
            let cfg = BootConfig::parse(&text).expect("manifest must parse");
            let id = cfg.board.expect("aarch64 target must stamp a board");
            assert_eq!(kumo_bsp::Board::from_id(id), hardware.board());
        }
    }

    /// x86_64 has no aarch64 BSP entry, so it stamps nothing and the kernel reports the board
    /// unstamped — but the manifest must still be a valid, parseable config.
    #[test]
    fn x86_64_target_stamps_no_board_but_still_parses() {
        let text = manifest_for(HardwareTarget::GenericUefiX86_64);
        let cfg = BootConfig::parse(&text).expect("manifest must parse");
        assert_eq!(cfg.board, None);
    }

    /// The loader opens these with UEFI's file protocol, which wants absolute, backslash
    /// paths — not the `/`-separated form the imager models.
    #[test]
    fn manifest_names_files_in_uefi_path_form() {
        assert_eq!(
            esp_uefi_path("EFI/KUMO/kernel/kumo-kernel.elf"),
            "\\EFI\\KUMO\\kernel\\kumo-kernel.elf"
        );
        let cfg_text = manifest_for(HardwareTarget::QemuVirtAarch64);
        let cfg = BootConfig::parse(&cfg_text).unwrap();
        assert_eq!(cfg.kernel, "\\EFI\\KUMO\\kernel\\kumo-kernel.elf");
        assert_eq!(cfg.initrd, Some("\\EFI\\KUMO\\initrd.img"));
        // And the manifest itself is staged where the loader looks for it.
        assert_eq!(
            esp_uefi_path(BOOT_MANIFEST_ESP_PATH),
            "\\EFI\\KUMO\\nijigumo.conf"
        );
    }

    /// A board that ships its own DTB gets an `esp:` override; one that trusts firmware gets
    /// the universal handoff. This is the existing `DtbSource` contract — asserted here so
    /// adding `board` to the manifest cannot silently change what the loader would load.
    #[test]
    fn dtb_source_matches_whether_the_target_stages_a_dtb() {
        let x13s = manifest_for(HardwareTarget::ThinkPadX13sGen1);
        assert_eq!(
            BootConfig::parse(&x13s).unwrap().dtb,
            DtbSource::Esp("\\EFI\\KUMO\\dtb\\qcom\\sc8280xp-lenovo-thinkpad-x13s.dtb")
        );
        // The Pi 5 has no staged DTB: EDK2 publishes one via the firmware handoff.
        let pi5 = manifest_for(HardwareTarget::RaspberryPi5);
        assert_eq!(BootConfig::parse(&pi5).unwrap().dtb, DtbSource::Firmware);
    }

    #[test]
    fn the_compressed_initrd_keys_round_trip_into_the_loader_parser() {
        let z = super::InitrdZstd {
            sha256_hex: "ab".repeat(32),
            size: 9_546_999,
            compressed_len: 1_712_052,
        };
        let text = render_boot_manifest(
            &ImagePlan::new("", HardwareTarget::OrangePi5Plus),
            None,
            Some(&z),
        );
        let cfg = BootConfig::parse(&text).unwrap();
        let got = cfg
            .initrd_zstd()
            .expect("manifest names the compressed initrd");
        assert_eq!(got.path, esp_uefi_path(super::INITRD_ZSTD_ESP_PATH));
        assert_eq!(got.size, 9_546_999);
        assert_eq!(got.sha256, [0xab; 32]);
        assert_eq!(
            cfg.initrd,
            Some(esp_uefi_path(super::INITRD_ESP_PATH).as_str())
        );
        assert_eq!(
            BootConfig::parse(&manifest_for(HardwareTarget::OrangePi5Plus))
                .unwrap()
                .initrd_zstd(),
            None
        );
    }

    #[test]
    fn explicit_rp1_uart_route_round_trips_into_the_loader_parser() {
        let base = parse_pl011_console_arg("pl011@0x1c00030000").unwrap();
        let text = render_boot_manifest(
            &ImagePlan::new("", HardwareTarget::RaspberryPi5),
            Some(base),
            None,
        );
        let cfg = BootConfig::parse(&text).unwrap();
        assert_eq!(
            cfg.console_uart.and_then(niji_uefi::parse_pl011_console),
            Some(0x1c_0003_0000)
        );
    }

    #[test]
    fn console_uart_cli_rejects_sentinels_and_misalignment() {
        assert!(parse_pl011_console_arg("dw8250@0x1c00030000").is_err());
        assert!(parse_pl011_console_arg("pl011@0xffffffffffffffff").is_err());
        assert!(parse_pl011_console_arg("pl011@0x1c00030001").is_err());
    }

    #[test]
    fn boot_options_round_trip_into_the_loader_and_kernel() {
        use super::boot_options_line;
        assert_eq!(boot_options_line(None), Ok(None));
        assert_eq!(boot_options_line(Some("  ")), Ok(None));
        let line = boot_options_line(Some("  quiet   loglevel=3 "))
            .unwrap()
            .unwrap();
        assert_eq!(line, "options = quiet loglevel=3\n");
        let text = format!(
            "{}{line}",
            render_boot_manifest(
                &ImagePlan::new("", HardwareTarget::OrangePi5Plus),
                None,
                None
            )
        );
        let (bytes, n) = BootConfig::parse(&text).unwrap().cmdline().unwrap();
        assert_eq!(&bytes[..n], b"quiet loglevel=3");
        assert_eq!(kumo_abi::boot::console_level(&bytes[..n]), Some(2));
        assert!(boot_options_line(Some("quiet # no")).is_err());
        assert!(boot_options_line(Some("quiet\nroot=uuid:0")).is_err());
        assert!(boot_options_line(Some(&"x".repeat(300))).is_err());
    }
}

#[cfg(test)]
mod fat32_image_tests {
    use super::build_fat32_image;
    use kumo_fatfs::{FatVolume, SectorReader, SECTOR_SIZE};

    /// A `SectorReader` over the in-memory image `build_fat32_image` produces, so
    /// the host test exercises the exact bytes the initrd ships, with the same
    /// reader that runs on target.
    struct ImageDisk(Vec<u8>);
    impl SectorReader for ImageDisk {
        fn read_sector(&mut self, lba: u32, buf: &mut [u8; SECTOR_SIZE]) -> bool {
            let off = lba as usize * SECTOR_SIZE;
            match self.0.get(off..off + SECTOR_SIZE) {
                Some(s) => {
                    buf.copy_from_slice(s);
                    true
                }
                None => false,
            }
        }
    }

    #[test]
    fn generated_image_resolves_root_and_esp_paths() {
        let mut disk = ImageDisk(build_fat32_image(&[], &[]));
        let vol = FatVolume::mount(&mut disk).expect("mount generated fat32.img");
        let tmp = vol
            .resolve_path(&mut disk, b"/tmp")
            .expect("the image has a /tmp");
        assert!(tmp.is_dir());

        // The existing root file still resolves (regression guard).
        let hello = vol
            .resolve_path(&mut disk, b"/HELLO.TXT")
            .expect("/HELLO.TXT");
        let mut out = [0u8; 16];
        let n = vol.read_file(&mut disk, &hello, &mut out);
        assert_eq!(&out[..n], b"hello!");

        // The new subtree: descend EFI/BOOT and read the boot-loader-shaped file.
        let app = vol
            .resolve_path(&mut disk, b"/EFI/BOOT/BOOTAA64.EFI")
            .expect("/EFI/BOOT/BOOTAA64.EFI");
        assert!(!app.is_dir());
        let mut out = [0u8; 16];
        let n = vol.read_file(&mut disk, &app, &mut out);
        assert_eq!(&out[..n], b"esp-ok");

        // Case-insensitive, leading-slash-optional lookup hits the same entry.
        assert_eq!(
            vol.resolve_path(&mut disk, b"efi/boot/bootaa64.efi"),
            Some(app)
        );
    }

    //j890
    /// SH7-d2: Linux paths with long names, multi-cluster files and a directory that spans
    /// clusters all read back through the target's own reader, beside the old fixtures.
    #[test]
    fn long_names_and_large_files_read_back_through_kumo_fatfs() {
        let big: Vec<u8> = (0..70_000u32).map(|i| (i * 31 % 251) as u8).collect();
        let text = super::fileprobe_text();
        let mut files: Vec<(String, Vec<u8>)> = vec![
            ("/lib/ld-musl-aarch64.so.1".into(), big.clone()),
            ("/etc/fileprobe.txt".into(), text.clone()),
            ("/bin/hello-dyn".into(), b"dyn".to_vec()),
            ("/bin/VMPROBE".into(), b"upper".to_vec()),
        ];
        // Enough long names that /bin spans several clusters.
        for i in 0..40 {
            files.push((
                format!("/bin/a-long-program-name-{i:02}"),
                format!("p{i}").into_bytes(),
            ));
        }
        let refs: Vec<(&str, &[u8])> = files
            .iter()
            .map(|(p, b)| (p.as_str(), b.as_slice()))
            .collect();
        let mut disk = ImageDisk(build_fat32_image(b"smoke!", &refs));
        let vol = FatVolume::mount(&mut disk).expect("mount");

        let read_all = |disk: &mut ImageDisk, path: &[u8]| -> Vec<u8> {
            let entry = vol
                .resolve_path(disk, path)
                .unwrap_or_else(|| panic!("resolve {}", String::from_utf8_lossy(path)));
            let mut out = vec![0u8; entry.size as usize];
            assert_eq!(vol.read_file(disk, &entry, &mut out), out.len());
            out
        };
        assert_eq!(read_all(&mut disk, b"/lib/ld-musl-aarch64.so.1"), big);
        assert_eq!(read_all(&mut disk, b"/etc/fileprobe.txt"), text);
        assert_eq!(read_all(&mut disk, b"/bin/hello-dyn"), b"dyn");
        assert_eq!(read_all(&mut disk, b"/bin/VMPROBE"), b"upper");
        assert_eq!(read_all(&mut disk, b"/bin/a-long-program-name-39"), b"p39");
        assert_eq!(read_all(&mut disk, b"/HELLO.TXT"), b"hello!");
        assert_eq!(read_all(&mut disk, b"/SMOKE.ELF"), b"smoke!");
        assert_eq!(read_all(&mut disk, b"/EFI/BOOT/BOOTAA64.EFI"), b"esp-ok");

        // Listing /bin yields every long name whole, once.
        let bin = vol.resolve_path(&mut disk, b"/bin").expect("/bin");
        assert!(bin.is_dir());
        let mut names = Vec::new();
        assert!(
            vol.for_each_named_in_dir(&mut disk, bin.first_cluster, |_, name| {
                names.push(String::from_utf8_lossy(name.as_bytes()).into_owned());
                true
            })
        );
        assert!(names.contains(&"hello-dyn".to_string()), "{names:?}");
        assert!(names.contains(&"VMPROBE".to_string()), "{names:?}");
        for i in 0..40 {
            let want = format!("a-long-program-name-{i:02}");
            assert_eq!(names.iter().filter(|n| **n == want).count(), 1, "{want}");
        }
    }

    /// J973_r39_001 (PLAN/029): every uutils name, `[` and the 8.3-shaped ones included,
    /// reads back as its `#!` stub beside the multicall binary.
    #[test]
    fn coreutils_stubs_read_back_by_name() {
        let utils = super::parse_coreutils_list("[\nb2sum\nls\ntest\nwc\nsha512sum\n").unwrap();
        let paths: Vec<String> = utils.iter().map(|u| format!("/bin/{u}")).collect();
        let mut refs: Vec<(&str, &[u8])> = vec![(super::COREUTILS_PATH, b"\x7fELF-multicall")];
        refs.extend(paths.iter().map(|p| (p.as_str(), super::COREUTILS_STUB)));
        let mut disk = ImageDisk(build_fat32_image(&[], &refs));
        let vol = FatVolume::mount(&mut disk).expect("mount");
        for path in paths
            .iter()
            .map(String::as_str)
            .chain([super::COREUTILS_PATH])
        {
            let entry = vol
                .resolve_path(&mut disk, path.as_bytes())
                .unwrap_or_else(|| panic!("resolve {path}"));
            let mut out = vec![0u8; entry.size as usize];
            assert_eq!(vol.read_file(&mut disk, &entry, &mut out), out.len());
            let want: &[u8] = if path == super::COREUTILS_PATH {
                b"\x7fELF-multicall"
            } else {
                super::COREUTILS_STUB
            };
            assert_eq!(out, want, "{path}");
        }
    }

    #[test]
    fn coreutils_list_rejects_unsafe_and_colliding_names() {
        assert!(super::parse_coreutils_list("").is_err());
        assert!(super::parse_coreutils_list("ls\n../x\n").is_err());
        assert!(super::parse_coreutils_list("ls\n.\n").is_err());
        assert!(super::parse_coreutils_list("ls\ncoreutils\n").is_err());
        assert!(super::parse_coreutils_list("ls\nLS\n").is_err());
        assert!(super::parse_coreutils_list("ls\nbad name\n").is_err());
        assert_eq!(
            super::parse_coreutils_list("ls\ncat").unwrap(),
            ["ls", "cat"]
        );
    }
}

#[cfg(test)]
mod x86_smoke_tests {
    use super::{
        validate_x86_niji_smoke_transcript, validate_x86_smoke_transcript,
        X86_USERLAND_POST_MARKERS,
    };

    const GREEN: &str = "[MUREX] KUMO x86_64 first light (Multiboot/GRUB)\n\
MULTIBOOT INITRD   Check     1 module  KUMORD01 9000b  bin/hello 8904b  phys 0x938000   OK\n\
MULTIBOOT BOOTINFO Check     ABIv5  4 regions  1086 MiB usable / 1087 MiB mapped  kernel 0x100000+8411 KiB  initrd 0x938000+9000b  phys<512G   OK\n\
M1 MEMORY PLAN     Check     276134 frames / 1078 MiB  kernel+initrd excluded  samples 0x937000 0x93b000 0x93c000   OK\n\
KERNEL CR3 / PHYSMAP Check     old 0x930000 new 0x937000  6 tables  4 GiB  6 low BootInfo frames  RAM WB  holes UC/NX  high RAM yes 0x40000000   OK\n\
GDT / TSS          Check     kernel 0x08/0x10  user 0x23/0x1b  TR 0x28  rsp0 0x132000   OK\n\
ACPI TABLES        Check     RSDP 0x000f59d0 rev 2  XSDT 0x07fe1e98   OK\n\
ACPI MADT          Check     APIC 0x07fe2100  LAPIC 0xfee00000  IOAPIC 1  ISO 0  PCAT true   OK\n\
ACPI IRQ ROUTE     Check     ISA IRQ 0 -> GSI 2  IOAPIC 0xfec00000 base 0  high edge  override candidate   OK\n\
IOAPIC HW          Check     id 0  ver 0x20  entries 24  GSI 0-23 contains 2   OK\n\
IOAPIC INPUT       Check     GSI 2 pin 2  vec 0x00 fixed physical dest 0  high edge masked idle rirr 0   OK\n\
IOAPIC PLAN        Check     GSI 2 pin 2  vec 0x31 fixed physical dest 0  high edge masked  raw 0x00000000:0x00010031   OK\n\
IOAPIC WRITE       Check     GSI 2 pin 2  wrote 0x00000000:0x00010031  readback 0x00000000:0x00010031 masked   OK\n\
IDT / TOWER        Check     int3 caught + resumed  seen 1   OK\n\
FPSIMD / SSE       Check     SSE on (CR0 0x80000013 CR4 0x620)  xmm 0xf00d5555aaaac0de survived int3 ISR   OK\n\
FPSIMD / XSAVE     Check     AVX on  XCR0 0x7  standard 832b image   OK\n\
RING3 / FRAMES     Check     8 BootInfo frames  first 0x937000  last 0x941000  monotonic  kernel+initrd excluded   OK\n\
RING3 / PAGING     Check     private CR3  RX code 0x8000000000  NX stack 0x10000000000  4K guard   OK\n\
RING3 / INT80      Check     CPL3 entered  2 calls  ping 0x4b554d4fc0decafe  exit 0   OK\n\
FPSIMD / SWITCH   Check     CPL3 2 contexts  4 int80  private CR3 0x942000/0x94a000  distinct ymm[255:128] survived   OK\n\
PIC / PIT          Check     1193182 Hz input  20 Hz tick  IRQ 0  hb 3t   OK\n\
x2APIC / TIMER    Check     50000000 Hz calibrated  20 Hz tick  vec 48  hb 3t   OK\n\
IOAPIC DISPATCH    Check     vec 0x31 software probe counted + EOI  seen 1   OK\n\
IOAPIC TIMER       Check     PIC IRQ0 masked  GSI 2 vec 0x31 unmasked  hb 3t via I/O APIC   OK\n\
TIMER SOURCE       Check     local APIC vec 0x30 canonical  I/O APIC route re-masked  hb 3t  ioapic +0   OK\n\
CONTEXT SWITCH     Check     2 kthreads  16 switches  work 6  callee-saved + stack resume   OK\n\
PREEMPT SCHED      Check     2 kthreads  4 body switches  5 ticks  timer-preempted both bodies   OK\n\
hello from a native KUMO program!\n\
USER ELF / FRAMES  Check     24 BootInfo frames  first 0x942000  last 0x959000  CR3 0x942000  monotonic  kernel+initrd excluded   OK\n\
USER ELF / ENGINE  Check     3 PT_LOAD  entry 0x8000000000  boot h1  5 int80  wrote 34b  2 switches  exit 0   OK\n\
x86_64 MUREX core online, first light reached; starting Sora.\n\
SORA INITRD        Check     bin/sora 1209504b in a 1218640b KUMORD01 initrd   OK\n\
hello from Sora via SVC\n\
[  OK  ] drv-blk: online, initrd block device\n\
blk-rt: ok\n\
blk-wr: ok\n\
fatfs-blk: HELLO.TXT = hello!\n\
lua-repl: 42\n\
persona-posix: tty read ok\n\
[  OK  ] identityd: online, 3 accounts\n\
[  OK  ] ttyd: online, console line discipline\n\
SORA EL0           Check     5759 int80  wrote 1120b  boot h1  attempts 0  serving   OK\n\
SORA HANDSHAKE     Check     root channel: \"sora ack\"   OK\n\
CONSOLE ROUTE      Check     probe 2 svc  via sora   OK\n\
BLOCK SERVE        Check     2 req  16b  via sora   OK\n\
BLOCK FAT32        Check     sector 0 BPB  via sora   OK\n\
BLOCK FILE         Check     HELLO.TXT +4b @1  via sora   OK\n\
HANDLE XFER        Check     net channel  via sora   OK\n\
PORT BIND          Check     channel signal  via eng   OK\n\
NET LOOPBACK       Check     ping +conn +pipe  via sora   OK\n\
x86_64 MUREX userland online: Sora serving; HALTING.\n";

    #[test]
    fn x86_transcript_requires_all_live_interrupt_proofs() {
        assert_eq!(validate_x86_smoke_transcript(GREEN.as_bytes()), Ok(()));
        assert!(validate_x86_smoke_transcript(
            GREEN
                .replace("KERNEL CR3 / PHYSMAP Check", "TRAMPOLINE CR3       Check")
                .as_bytes()
        )
        .is_err());
        assert!(validate_x86_smoke_transcript(
            GREEN
                .replace("RING3 / FRAMES     Check", "RING3 / STATIC     Check")
                .as_bytes()
        )
        .is_err());
        assert!(validate_x86_smoke_transcript(
            GREEN
                .replace("FPSIMD / SWITCH   Check", "FPSIMD / SHARED   Check")
                .as_bytes()
        )
        .is_err());
        assert!(validate_x86_smoke_transcript(
            GREEN
                .replace("distinct ymm[255:128] survived", "distinct xmm survived")
                .as_bytes()
        )
        .is_err());
        assert!(validate_x86_smoke_transcript(
            GREEN
                .replace("USER ELF / FRAMES  Check", "USER ELF / STATIC  Check")
                .as_bytes()
        )
        .is_err());
        assert!(validate_x86_smoke_transcript(
            GREEN
                .replace("IRQ 0  hb 3t   OK", "IRQ 0  hb 2t   OK")
                .as_bytes()
        )
        .is_err());
        assert!(validate_x86_smoke_transcript(
            GREEN
                .replace("vec 48  hb 3t   OK", "vec 48  hb 2t   OK")
                .as_bytes()
        )
        .is_err());
    }

    #[test]
    fn x86_transcript_requires_every_shared_userland_post() {
        for marker in X86_USERLAND_POST_MARKERS {
            assert!(
                validate_x86_smoke_transcript(GREEN.replace(marker, "missing POST").as_bytes())
                    .is_err(),
                "accepted a transcript missing {marker}"
            );
        }
        for failure in [
            "drv-fb: bootinfo map fail st=0xffffffff",
            "sora: console koid fail",
        ] {
            assert!(
                validate_x86_smoke_transcript(format!("{GREEN}{failure}\n").as_bytes()).is_err()
            );
        }
    }

    #[test]
    fn x86_transcript_rejects_a_failure_even_after_first_light() {
        let transcript = format!("{GREEN}TOWER-x86: fatal exception; HALT\n");
        assert!(validate_x86_smoke_transcript(transcript.as_bytes()).is_err());
    }

    #[test]
    fn x86_niji_transcript_requires_the_bootinfo_handoff_and_no_multiboot() {
        let transcript = format!(
            "BOOTX64.EFI loaded\nACPI RSDP    : 0x43b7e014 (ACPI 2.0 table, revision 2)\nhandoff      : VALID\n\
NIJIGUMO PAGE TABLES Check     firmware CR3 0x43c01000  6 frames in 2 runs reserved   OK\n\
FRAMEBUFFER CONSOLE Check     1280x800 stride 1280 Bgr @0x80000000  4000 KiB write-combining  PAT 0x7040600070406 -> 0x7040100070406  1 split tables   OK\n\
SERIAL MIRROR      Check     PCI 00:03.0 1b36:0002 PCI 16550  io 0xc000  cmd 0x0007 -> 0x0007   OK\n\
drv-fb: snapshot fb geometry 1280x800\n\
RNG SEED           Check     seeded from firmware (EFI_RNG_PROTOCOL)\n{}",
            GREEN
                .replace("first light (Multiboot/GRUB)", "first light (Nijigumo/UEFI)")
                .replace("MULTIBOOT INITRD", "NIJIGUMO INITRD")
                .replace("MULTIBOOT BOOTINFO", "NIJIGUMO BOOTINFO")
                .replace("XSDT 0x07fe1e98   OK", "XSDT 0x07fe1e98  via Nijigumo   OK")
        );
        assert_eq!(
            validate_x86_niji_smoke_transcript(transcript.as_bytes()),
            Ok(())
        );
        // The GRUB transcript is not a Nijigumo proof, and vice versa.
        assert!(validate_x86_niji_smoke_transcript(GREEN.as_bytes()).is_err());
        assert!(validate_x86_smoke_transcript(transcript.as_bytes()).is_err());
        assert!(validate_x86_niji_smoke_transcript(
            format!("multiboot: v2 magic=0x36d76289\n{transcript}").as_bytes()
        )
        .is_err());
        assert!(validate_x86_niji_smoke_transcript(
            transcript.replace("via Nijigumo", "legacy scan").as_bytes()
        )
        .is_err());
        assert!(validate_x86_niji_smoke_transcript(
            transcript
                .replace("drv-fb: snapshot fb geometry ", "missing snapshot ")
                .as_bytes()
        )
        .is_err());
        assert!(validate_x86_niji_smoke_transcript(
            transcript
                .replace("seeded from firmware", "UNSEEDED: no firmware entropy")
                .as_bytes()
        )
        .is_err());
        // j905: an uncached (or absent) glass is not green.
        assert!(validate_x86_niji_smoke_transcript(
            transcript.replace("write-combining", "uncached").as_bytes()
        )
        .is_err());
    }

    #[test]
    fn the_serial_mirror_span_runs_from_the_banner_through_halting() {
        use super::kernel_console_span;
        let line = "x86_64 MUREX core online, first light reached; HALTING.";
        let com1 = format!("BdsDxe: firmware noise\r\n\r\n[MUREX] KUMO x86_64 first light (Nijigumo/UEFI)\r\nA  OK\r\n{line}\r\n");
        let pci = format!("other firmware text\r\n[MUREX] KUMO x86_64 first light (Nijigumo/UEFI)\r\nA  OK\r\n{line}");
        assert_eq!(
            kernel_console_span(com1.as_bytes()),
            kernel_console_span(pci.as_bytes())
        );
        assert!(kernel_console_span(b"[MUREX] KUMO x86_64 first light, no end").is_none());
        assert!(kernel_console_span(line.as_bytes()).is_none());
    }

    #[test]
    fn the_glass_proof_finds_the_kernel_line_in_its_own_font_and_nothing_else() {
        use super::{console_glyph, find_console_line, parse_ppm};
        let (width, height) = (8 * 64, 16 * 6);
        let line = "first light reached; HALTING.";
        // Paint `line` at text row 4 exactly as kumo-fbcon would: FG on BG, 8x16 cells.
        let mut rgb = vec![0u8; width * height * 3];
        for (col, ch) in line.bytes().enumerate() {
            for (ry, &bits) in console_glyph(ch).iter().enumerate() {
                for rx in 0..8 {
                    if (bits >> (7 - rx)) & 1 != 0 {
                        let px = ((4 * 16 + ry) * width + col * 8 + rx) * 3;
                        rgb[px..px + 3].copy_from_slice(&[0xee, 0xee, 0xee]);
                    }
                }
            }
        }
        let mut ppm = format!("P6\n{width} {height}\n255\n").into_bytes();
        ppm.extend_from_slice(&rgb);
        let (w, h, pixels) = parse_ppm(&ppm).expect("a P6 screendump");
        assert_eq!((w, h), (width, height));
        assert_eq!(find_console_line(pixels, w, h, line), Some(4));
        // Another line, a shifted line, or one wrong pixel is not the proof.
        assert_eq!(
            find_console_line(pixels, w, h, "first light reached; HALTED."),
            None
        );
        let mut off = rgb.clone();
        off[((4 * 16 + 8) * width + 3) * 3] ^= 0x01;
        assert_eq!(find_console_line(&off, w, h, line), None);
        assert_eq!(find_console_line(&rgb, w, h, "x".repeat(65).as_str()), None);
        assert!(parse_ppm(b"P5\n1 1\n255\n\0").is_none());
        assert!(parse_ppm(b"P6\n2 2\n255\n\0\0\0").is_none());
    }
}

fn print_help() {
    println!(
        "usage: cargo xtask <build|test|boot-files|qemu-smoke|x86-smoke|x86-uefi-smoke|x86-niji-smoke|x86-initrd|sysroot|image|product|run|preflight> [--arch aarch64|x86_64] [--hardware x13s|qemu-virt-aarch64|rpi5|opi5plus|generic-uefi-x86_64] [--console-uart pl011@0x<base>]"
    );
    println!("       cargo xtask passwd <root|crux>: set a KUMO password at this terminal; only its argon2id hash is kept, in $KUMO_SHADOW or ~/.config/kumo/shadow");
    println!("default arch: aarch64; default hardware: thinkpad-x13s-gen1");
    println!("--console-uart: image-only explicit PL011 route; use firmware's reported MMIO base");
    println!("x86-uefi-smoke: the amd64 ISO product (scripts/mkiso.sh amd64) under OVMF -> Nijigumo -> BootInfo; KUMO_OVMF_CODE/KUMO_OVMF_VARS override firmware discovery");
    println!("x86-niji-smoke: OVMF -> Nijigumo (BOOTX64.EFI) -> BootInfo handoff from the generic-uefi-x86_64 ESP (PLAN/025)");
    println!("preflight: mechanical guardrail tripwires (GUIDANCE/006 §5); KUMO_PREFLIGHT_FULL=1 adds both-backend build + smoke");
}

#[cfg(test)]
mod initrd_tests {
    use super::{build_initrd, INITRD_MAX_ENTRIES};

    /// J563: a 26th entry silently overflowed the 2048-byte table copies in `ls`/`cat`/`wc`
    /// and Sora's `cd`. The builder now refuses what they cannot hold.
    #[test]
    fn an_initrd_past_the_table_limit_is_refused() {
        let names: Vec<String> = (0..=INITRD_MAX_ENTRIES)
            .map(|i| format!("bin/f{i}"))
            .collect();
        let files: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), &b"x"[..])).collect();
        assert!(build_initrd(&files[..INITRD_MAX_ENTRIES]).is_ok());
        assert!(build_initrd(&files)
            .unwrap_err()
            .contains("INITRD_MAX_ENTRIES"));
    }
}

#[cfg(test)]
mod net_restart_proof_tests {
    #[test]
    fn restart_injection_is_default_off_and_qemu_only() {
        use super::net_restart_proof_enabled as enabled;
        assert_eq!(enabled(None, "qemu-virt-aarch64"), Ok(false));
        assert_eq!(enabled(Some("0"), "orange-pi-5-plus"), Ok(false));
        assert_eq!(enabled(Some("1"), "qemu-virt-aarch64"), Ok(true));
        assert!(enabled(Some("1"), "orange-pi-5-plus").is_err());
        assert!(enabled(Some("yes"), "qemu-virt-aarch64").is_err());
    }
}

//j917
#[cfg(test)]
mod persona_rustc_tests {
    use super::{pinned_files, PERSONA_RUSTC};

    /// SH7-d3d: the opt-in rustc tree is read only byte-exact; a wrong or missing file names the
    /// fetch script instead of packing something unpinned. — TEAL
    #[test]
    fn pinned_files_accept_exact_bytes_and_refuse_anything_else() {
        let dir = std::env::temp_dir().join(format!("kumo-pinned-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hello"), b"hello").unwrap();
        // sha256("hello")
        let good = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
        let list = [("hello", "/bin/hello", good)];
        let read = pinned_files(&dir, &list, "fetch it").unwrap();
        assert_eq!(read, vec![("/bin/hello", b"hello".to_vec())]);
        let wrong = [("hello", "/bin/hello", &"0".repeat(64)[..])];
        let error = pinned_files(&dir, &wrong, "fetch it").unwrap_err();
        assert!(error.contains("is not the pinned") && error.ends_with("fetch it"));
        let missing = [("absent", "/bin/absent", good)];
        assert!(pinned_files(&dir, &missing, "fetch it")
            .unwrap_err()
            .ends_with("fetch it"));
        std::fs::remove_dir_all(&dir).unwrap();
        // The rustc pins name the tree scripts/persona-rustc.sh writes.
        assert!(PERSONA_RUSTC.iter().all(|(rel, linux, sha)| rel
            .starts_with("build/persona-rustc/tree/")
            && rel.ends_with(linux)
            && sha.len() == 64));
    }
}
