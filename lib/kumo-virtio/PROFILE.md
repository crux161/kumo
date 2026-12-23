# The KUMO virtual machine profile, version 1

What a virtual machine must offer so that one KUMO kernel and userland runs in it, and what KUMO
promises in return. Its hosts today are Kimbap (crosvm on Linux) and the QEMU lanes. It was ratified
on 2026-12-22 as DESIGN/027, which holds the reasons. This file is the binding copy: it sits beside
the code that enforces it, so whoever pins a KUMO commit has the rules that commit follows. Messages
between guest and host are Baton's business, not this file's.

**Versions.** A new optional device or feature is an addition to version 1. Asking more of the host,
or dropping something it relies on, makes version 2. A change to a rule and to the code behind it go
in the same commit.

**Reading it.** *Must* binds the side named. The last column says how the rule is known:

| Mark | Meaning |
|---|---|
| **NUC** | seen under Kimbap's jailed crosvm on a NUC7i5DNHE |
| **QEMU** | seen under QEMU 11.1.4 (TCG) |
| **test** | a host unit test covers it |
| **code** | read in the source; nobody has watched it happen |

**Checking it.** `scripts/profile-smoke.py` boots KUMO in two QEMU guests and checks most of these
rules from outside the guest: features, queue sizes, status, ACPI tables, PCI layout and MSI-X. It
takes the features and queue sizes from the table under Devices, so change that table and the drivers
together. It does not cover the socket device, power, timekeeping beyond the first tick, or what a
driver does with its data; Kimbap's lanes run most of that. `scripts/virtio-restart-smoke.py` kills the
drivers and checks V10; with `--arch aarch64` it does so on arm64.

## Machine and firmware

| # | Rule | Known |
|---|---|---|
| M1 | The host must provide one vCPU in x86-64 long mode with NX and x2APIC. Without x2APIC the kernel stops. AVX state is used when CPUID offers the layout KUMO knows, and not needed. | NUC, QEMU |
| M2 | The host must boot KUMO through UEFI: Nijigumo from `EFI/BOOT/BOOTX64.EFI`, then BootInfo (ABI v5). | NUC, QEMU |
| M3 | Firmware must use 4-level paging. The kernel stops if 5-level paging is on. | code |
| M4 | RAM must lie below 512 GiB. 1088 MiB is the only size tested; no minimum is claimed. | NUC, QEMU |
| M5 | Firmware must offer `EFI_RNG_PROTOCOL`; 32 bytes seed the kernel's generator. Without them random numbers are refused. | NUC, QEMU |
| M6 | Firmware should offer `GetTime` in UTC. Without it KUMO has no wall clock. | NUC, QEMU |
| M7 | A display is optional. KUMO boots without GOP (crosvm today) and uses it when present (QEMU). | NUC, QEMU |

### ACPI

| # | Rule | Known |
|---|---|---|
| A1 | The host must provide an ACPI 2.0 RSDP and a root table. | NUC, QEMU |
| A2 | MADT is required: local APIC, one I/O APIC, and an override for any legacy interrupt that is not wired one to one. The kernel stops without it. | NUC, QEMU |
| A3 | MCFG is required for any virtio device: segment 0, starting at bus 0. Without it KUMO boots with no virtio. | NUC, QEMU |
| A4 | FADT must name the PM1 control port, and the DSDT or an SSDT must hold `\_S5_` as constants, because KUMO has no AML interpreter. Without them, power-off halts the CPU and leaves the VM running. | NUC, QEMU |
| A5 | FADT should name an I/O-port reset register. KUMO otherwise tries port 0xCF9, then the keyboard controller. | NUC, QEMU |

### Clock and legacy devices

| # | Rule | Known |
|---|---|---|
| T1 | The host must provide a PC-compatible PIC pair and PIT. KUMO calibrates the local-APIC timer and the TSC against the PIT, and stops if its interrupt never comes. | NUC, QEMU |
| T2 | The TSC must run at a constant rate for the life of the VM. KUMO calibrates it once and does not check CPUID for it. | NUC (30 min) |
| T3 | COM1 must be a 16550 at the usual port. It carries the boot log and panics, and it is polled, so it needs no interrupt. | NUC, QEMU |

T1 rules out hosts without a PIT. Version 2 is meant to drop it.

## PCI

| # | Rule | Known |
|---|---|---|
| P1 | Every device KUMO should use must sit on bus 0. KUMO reads all 32 devices and their functions, and walks no bridge. | NUC, QEMU |
| P2 | Devices must be modern virtio: vendor `1AF4`, `VIRTIO_F_VERSION_1` offered. Transitional IDs are accepted if the modern interface is there; a legacy-only device is skipped. | NUC, QEMU |
| P3 | The common, notify, ISR and device structures must share one memory BAR, within 1 MiB. That BAR may be 64-bit and high: QEMU puts it at 768 GiB. | NUC, QEMU |
| P4 | The MSI-X table must not share a 4 KiB page with those structures, because drivers get the pages and must not reach the table. It may share the BAR. | NUC, QEMU; refusal: test |
| P5 | Firmware must assign every BAR. KUMO moves none. | NUC, QEMU |
| P6 | The host must attach **at most one** usable device of each kind under Devices. KUMO takes the first and ignores the rest; which one is first is not promised. | QEMU |
| P7 | Devices outside that list are ignored. crosvm's default `virtio-rng` is one: only the firmware uses it. | NUC, QEMU |

How the two hosts lay it out, both allowed by P3 and P4:

| | crosvm | QEMU |
|---|---|---|
| Virtio structures | BAR 0: `0x0000`, ISR `0x1000`, device `0x2000`, notify `0x3000` | BAR 4 (16 KiB, 64-bit) |
| MSI-X table | BAR 0 at `0x6000` | BAR 1 |

## Transport and interrupts

| # | Rule | Known |
|---|---|---|
| V1 | Split virtqueues. The host may offer packed queues, `EVENT_IDX`, `INDIRECT_DESC`, `RING_RESET` or `SUSPEND`; KUMO accepts none of them. | QEMU (queried), NUC |
| V2 | The host must not require `VIRTIO_F_ACCESS_PLATFORM`. KUMO gives devices guest-physical addresses, and there is no IOMMU, so protected VMs are out. A device that insists gets no driver. | QEMU |
| V3 | KUMO picks the largest power of two up to its own size (see Devices) that the device allows. | QEMU |
| V4 | Reset must finish within 1024 reads of the status register, and a device that reports it must no longer touch guest memory. A reset that failed must leave `queue_enable` set, or the status not 0: KUMO reads both, for queue 0, and writes nothing in between. | QEMU; a failed one: test, and played by the proof image on QEMU |
| V5 | KUMO resets a device it is only looking at, and leaves a refused one reset with its PCI command register restored. | QEMU |
| V6 | MSI-X is required; there is no INTx fallback. Every queue uses table entry 0, and all other entries stay masked. | NUC, QEMU |
| V7 | KUMO writes the message control register 16 bits wide, and unmasks entry 0 last, with the function already enabled. crosvm needs exactly this; QEMU takes anything. | NUC; test |
| V8 | Messages go to `0xFEE00000` (local APIC 0) with vector `0x32` disk, `0x33` console, `0x34` network, `0x35` socket. `0x36`–`0x3E` are reserved for later devices. The numbers are KUMO's own; the host must only deliver them. | NUC, QEMU |
| V9 | KUMO asks for no configuration-change interrupt. The host must not resize a disk or change a MAC or MTU while the VM runs. | code |
| V10 | When a driver dies, KUMO resets its device before the memory they shared is used for anything else, then starts another: at most three in ten seconds, after which the device stays reset. A device that does not confirm the reset keeps that memory and gets no other driver. | NUC, QEMU without the socket |

V4's second half is there for crosvm. At Kimbap's pin (`c3078afcdee8`) a guest that writes 0 to the
status reads 0 back even when the VMM could not stop the device; only crosvm's own log says `failed to
reset`. `queue_enable` then still reads 1, because crosvm clears it only after a reset that worked. The
next write to any register makes crosvm try again, and that try reports success without stopping
anything. So KUMO selects queue 0 before the reset, reads `queue_enable` before it writes again, and never
asks a device a second time. All of this is **code**: no host has been seen to fail a reset.

## Devices

All four are optional: KUMO boots without any and says which it did not find.

| | Disk | Console | Network | Socket |
|---|---|---|---|---|
| Virtio ID | 2 | 3 | 1 | 19 |
| Accepted features (with `VERSION_1`) | `FLUSH` | none | `MAC` | `STREAM`, if offered |
| Refused when | `RO` offered | — | no `MAC` | — |
| Queues: buffers × size | 1: 8 descriptors, one request of up to 64 KiB | in 16 × 256, out 16 × 256 | in 32 × 2048, out 16 × 2048 | in 8 × 2092, out 4 × 2092, events 4 × 4 |
| Contiguous guest RAM | 76 KiB | 24 KiB | 112 KiB | 60 KiB |
| Seen on | NUC, QEMU | NUC, QEMU | NUC, QEMU | NUC; Kimbap's `baton-lab.py` |

**Disk**
- D-1. The boot ESP must be a read-only virtio disk. KUMO leaves read-only disks alone.
- D-2. A data disk must offer `FLUSH`. Without it KUMO serves the disk read-only.
- D-3. A completed flush must mean the data survives the guest and the VMM. Whether it survives a host
  power cut is the host's to state. Kimbap's images live in RAM today, so there it does not.
- D-4. Requests are multiples of 512 bytes. KUMO does not read `blk_size`, so the host must accept them.
- D-5. KUMO never gives up on a request. After 3 s it logs a notice and keeps waiting.

**Console**
- C-1. One port, no `MULTIPORT`, no size. It carries the terminal; the log and panics stay on COM1.
- C-2. The host should keep reading. After 1 s without room KUMO drops output until there is room again.

**Network**
- N-1. The MAC must be a unicast address and not zero.
- N-2. Frames are 14 to 1514 bytes, untagged, MTU 1500. The host must finish checksums and not merge or
  segment. `DATA_VALID` in the header is allowed, because Linux sets it for frames from a real card.
- N-3. The host must run DHCP. KUMO turns its DHCP client on when it finds this device. It treats the
  link as always up, and takes its DNS server from its own policy and not from the lease.

**Socket**
- S-1. The host is CID 2. The guest's CID must be from 3 to `0xFFFFFFFE`, and KUMO reads it from the device.
- S-2. KUMO opens one stream at a time, only to port 4050 (Baton), and refuses incoming connections.
- S-3. After a transport reset event KUMO reads its CID again and drops the stream.

## Power

| # | Rule | Known |
|---|---|---|
| W1 | Writing S5 to the PM1 port must end the VM; writing the reset register must reset or end it. What happens next is the host's choice. | NUC, QEMU |
| W2 | Before either write KUMO stops the server of every mounted volume. A server flushes what it acknowledges, so nothing is left to write. | NUC |
| W3 | When Baton offers it, KUMO agrees the transition with the host first, and stays up if the host refuses. | NUC |
| W4 | The host should tell the two apart by Baton, not by the VMM's exit status: crosvm returns 0 for both. | NUC |

## arm64 over virtio-mmio

KUMO's arm64 image for QEMU's `virt` machine runs the same drivers over virtio-mmio. The Devices rules
and V1 to V5, V9 and V10 hold there too (V4's `queue_enable` is `QueueReady`). Machine, Clock, PCI and
V6 to V8 are amd64's alone, and so is W1. In their place:

| # | Rule | Known |
|---|---|---|
| X1 | Transports lie `0x200` apart from `0x0A000000`, 32 of them, and slot *n* interrupts on GIC INTID 48 + *n*. This is QEMU's fixed layout; KUMO does not look for another. | QEMU |
| X2 | Transports must be modern (version 2), which QEMU gives only with `-global virtio-mmio.force-legacy=false`. Legacy ones are skipped. | QEMU |
| X3 | KUMO takes the first usable device of each kind, from slot 0 up. QEMU fills slots from the top unless `bus=virtio-mmio-bus.N` says otherwise. | QEMU |
| X4 | Eight transports share a 4 KiB page, and a page is the least a driver can be given. Drivers of devices in one page can therefore reach each other's registers. PCI keeps them apart. | code |
| X5 | Power-off and reset go through PSCI. The firmware must say which instruction calls it: `method` in the device tree's `/psci`, else the FADT's Arm boot flags. QEMU's `virt` says `hvc`. If neither says, KUMO uses `smc`. `scripts/psci-smoke.py` checks both sources. | QEMU |

All four drivers run and are replaced there. The **socket** driver needs Linux's vhost, so no smoke here
runs it: it passed once on 2026-12-22 under Debian's QEMU 10.0.13 with Kimbap's Baton service, and
again after each of two replacements. Nobody tried a connection from the host.
