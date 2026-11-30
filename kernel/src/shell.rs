//j493
//j565
//j822
//J966_r33_001

//! A tiny Stage-A serial command shell — KUMO's first interactive surface.
//!
//! The command *dispatch* here is pure (host-tested): it takes a whole line plus a
//! snapshot of kernel state and writes output through a `core::fmt::Write` sink. The
//! kernel's serial REPL owns the byte loop / line editing and feeds it submitted
//! lines. This is deliberately minimal — a handful of built-ins over data the kernel
//! already has — and runs in-kernel over the serial console for now. It is the
//! ancestor of Kumoza, which takes over once userspace + a `ttyd` server exist.

use core::fmt::Write;

/// A snapshot of kernel state the built-in commands report on. `uptime_ns` is
/// refreshed by the REPL just before each dispatch.
#[derive(Clone, Copy, Debug)]
pub struct ShellEnv {
    pub arch: &'static str,
    pub abi_version: u32,
    pub usable_frames: u64,
    pub usable_bytes: u64,
    pub total_bytes: u64,
    pub heap_kib: u64,
    pub uptime_ns: u64,
    pub preempt_ticks: u64,
    pub preempt_switches: u64,
    /// Children preempted for monopolising the CPU — a rising count is a misbehaving program.
    pub preempted_runaways: u64,
    /// Live allocation census, refreshed with `uptime_ns`. PLAN/014 MP0 records it between
    /// workload segments to tell retention from growth. — TEAL
    pub census: Census,
}

/// What `mem`'s second line reports: kernel heap and frame use plus the resident child set,
/// read at dispatch time. All zero before the REPL first refreshes it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Census {
    pub heap_used_kib: u64,
    pub frames_issued: u64,
    pub frames_free: u64,
    pub frames_freed: u64,
    pub frames_reused: u64,
    pub residents_live: u32,
    pub residents_stored: u32,
    pub resident_capacity: u32,
}

/// One row of the `ps` table — a kernel object from the task substrate.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TaskInfo {
    pub koid: u64,
    pub kind: &'static str,
    pub state: &'static str,
    pub label: &'static str,
}

pub const PROMPT: &str = "[MUREX>";

const HELP: &str = "commands:\r\n\
     help            this list\r\n\
     ver             kernel identity\r\n\
     mem             memory accounting\r\n\
     ps              task/thread table\r\n\
     ticks           timer scheduler ticks\r\n\
     uptime          time since boot\r\n\
     echo <text>     print text\r\n\
     clear           clear the screen\r\n\
     ipcstat         measure IPC cost per device interrupt\r\n\
     reboot          quiesce, then reset the machine (PSCI)\r\n\
     shutdown        quiesce, then power off (PSCI)\r\n\
     halt            quiesce, then stop this CPU\r\n";

/// Run one command line, writing any output through `out`. An empty/whitespace line
/// produces nothing.
pub fn run_command(line: &str, env: &ShellEnv, tasks: &[TaskInfo], out: &mut dyn Write) {
    let line = line.trim();
    let mut parts = line.split_whitespace();
    let Some(cmd) = parts.next() else {
        return;
    };

    // `shutdown` / `poweroff` / `halt` / `reboot` / `reset` all run the same ordered
    // bring-down: detach the console, mask every driver-held device line, then call
    // firmware. A reset can tolerate being rude about it and a power-off cannot, so there is
    // no reason for them to take different paths. See `crate::power`.
    if let Some(action) = crate::power::PowerAction::from_command(cmd) {
        crate::power::execute(action, out);
        return;
    }

    match cmd {
        "help" => {
            let _ = out.write_str(HELP);
        }
        "ver" | "banner" => {
            let _ = write!(
                out,
                "KUMO Ziwei - capability microkernel\r\narch={} abi=v{}\r\n",
                env.arch, env.abi_version
            );
        }
        "mem" => {
            let _ = write!(
                out,
                "usable {} MiB ({} frames) / {} MiB total; heap {} KiB\r\n",
                env.usable_bytes >> 20,
                env.usable_frames,
                env.total_bytes >> 20,
                env.heap_kib
            );
            let c = env.census;
            // Frames in use = issued from the watermark minus those waiting for reuse.
            let _ = write!(
                out,
                "census heap-used {} KiB; frames issued {} free-list {} in-use {} freed {} reused {}; residents {} live {} stored / {}\r\n",
                c.heap_used_kib,
                c.frames_issued,
                c.frames_free,
                c.frames_issued.saturating_sub(c.frames_free),
                c.frames_freed,
                c.frames_reused,
                c.residents_live,
                c.residents_stored,
                c.resident_capacity
            );
        }
        "ps" => {
            let _ = out.write_str(" koid  kind     state       label\r\n");
            for t in tasks {
                let _ = write!(
                    out,
                    " {:>4}  {:<8} {:<11} {}\r\n",
                    t.koid, t.kind, t.state, t.label
                );
            }
        }
        "ticks" => {
            let _ = write!(
                out,
                "timer scheduler ticks={} switches={} runaways-preempted={}\r\n",
                env.preempt_ticks, env.preempt_switches, env.preempted_runaways
            );
        }
        "uptime" => {
            let secs = env.uptime_ns / 1_000_000_000;
            let millis = (env.uptime_ns % 1_000_000_000) / 1_000_000;
            let _ = write!(out, "uptime {}.{:03} s\r\n", secs, millis);
        }
        "echo" => {
            let rest = line.strip_prefix("echo").unwrap_or("").trim_start();
            let _ = write!(out, "{}\r\n", rest);
        }
        "clear" => {
            // ANSI clear + home (this REPL runs on a serial terminal).
            let _ = out.write_str("\x1b[2J\x1b[H");
        }
        "ipcstat" => {
            let part = parts.next();
            if part == Some("actors") {
                crate::actorstat::report(out);
            } else if part == Some("reset") {
                crate::ipcstat::reset();
                let _ = out.write_str("ipcstat: session cleared\r\n");
            } else {
                crate::ipcstat::report(out);
            }
        }
        other => {
            let _ = write!(out, "unknown command: {} (try 'help')\r\n", other);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::String;

    fn env() -> ShellEnv {
        ShellEnv {
            arch: "aarch64",
            abi_version: 1,
            usable_frames: 100,
            usable_bytes: 100 << 20,
            total_bytes: 128 << 20,
            heap_kib: 1024,
            uptime_ns: 1_234_000_000,
            preempt_ticks: 7,
            preempt_switches: 3,
            preempted_runaways: 5,
            census: Census {
                heap_used_kib: 300,
                frames_issued: 900,
                frames_free: 40,
                frames_freed: 70,
                frames_reused: 30,
                residents_live: 2,
                residents_stored: 3,
                resident_capacity: 24,
            },
        }
    }

    const TASKS: &[TaskInfo] = &[
        TaskInfo {
            koid: 2,
            kind: "process",
            state: "-",
            label: "kernel",
        },
        TaskInfo {
            koid: 3,
            kind: "thread",
            state: "terminated",
            label: "kdemo-a",
        },
    ];

    fn run(line: &str) -> String {
        let mut out = String::new();
        run_command(line, &env(), TASKS, &mut out);
        out
    }

    #[test]
    fn help_lists_builtins() {
        let out = run("help");
        for cmd in [
            "help", "ver", "mem", "ps", "ticks", "uptime", "echo", "clear", "ipcstat", "reboot",
            "shutdown", "halt",
        ] {
            assert!(out.contains(cmd), "help missing '{cmd}'");
        }
    }

    /// Sora calls any name outside `KERNEL_SHELL_COMMANDS` "not found" (J565), so every name in
    /// it must be one this shell answers, and every command `help` advertises must be in it.
    #[test]
    fn the_shared_command_list_matches_this_shell() {
        for &name in kumo_abi::KERNEL_SHELL_COMMANDS {
            let known = crate::power::PowerAction::from_command(name).is_some()
                || !run(name).contains("unknown command");
            assert!(known, "'{name}' is listed but unknown");
        }
        let help = run("help");
        for word in help
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|word| !word.is_empty())
        {
            let command = crate::power::PowerAction::from_command(word).is_some()
                || !run(word).contains("unknown command");
            if command {
                assert!(
                    kumo_abi::KERNEL_SHELL_COMMANDS.contains(&word),
                    "'{word}' is a command but not in KERNEL_SHELL_COMMANDS"
                );
            }
        }
    }

    #[test]
    fn ps_lists_tasks() {
        let out = run("ps");
        assert!(out.contains("koid"));
        assert!(out.contains("kernel"));
        assert!(out.contains("kdemo-a"));
        assert!(out.contains("terminated"));
        assert!(out.contains(" 3  ")); // the thread koid in the table
    }

    #[test]
    fn ver_reports_identity() {
        let out = run("ver");
        assert!(out.contains("arch=aarch64"));
        assert!(out.contains("abi=v1"));
    }

    #[test]
    fn mem_reports_accounting() {
        let out = run("mem");
        assert!(out.contains("100 MiB"));
        assert!(out.contains("100 frames"));
        assert!(out.contains("128 MiB total"));
        assert!(out.contains("1024 KiB"));
        assert!(out.contains(
            "census heap-used 300 KiB; frames issued 900 free-list 40 in-use 860 freed 70 reused 30; residents 2 live 3 stored / 24"
        ));
    }

    #[test]
    fn uptime_formats_seconds_and_millis() {
        assert!(run("uptime").contains("1.234 s"));
    }

    #[test]
    fn ticks_reports_scheduler_tick_counters() {
        let out = run("ticks");
        assert!(out.contains("ticks=7"));
        assert!(out.contains("switches=3"));
        assert!(out.contains("runaways-preempted=5"));
    }

    #[test]
    fn echo_repeats_the_rest() {
        assert_eq!(run("echo hi there").trim_end(), "hi there");
        assert_eq!(run("echo").trim_end(), "");
    }

    #[test]
    fn power_commands_announce_and_quiesce_before_firmware() {
        // The HAL's power calls are no-ops off-target, so each of these runs the whole
        // bring-down and comes back — which is exactly the sequence worth asserting on.
        let out = run("shutdown");
        assert!(out.contains("SYSTEM_OFF"), "{out}");
        // Off-target there is no Sora, so the quiesce reports Unavailable — either wording
        // proves the step ran, and the ordering is what matters.
        let quiesce = out.find("quiesce").expect("quiesce step");
        let firmware = out.find("declined SYSTEM_OFF").expect("firmware step");
        assert!(quiesce < firmware, "quiesce must precede firmware: {out}");
        assert!(out.contains("system halted"), "{out}");

        assert!(run("poweroff").contains("SYSTEM_OFF"));
        assert!(run("halt").contains("halting"));
        assert!(run("reboot").contains("SYSTEM_RESET"));
        assert!(run("reset").contains("SYSTEM_RESET"));
    }

    #[test]
    fn a_refused_reset_returns_to_the_prompt_and_puts_quiesce_back() {
        // Off-target `system_reset` returns, standing in for a firmware that declines.
        let out = run("reboot");
        assert!(out.contains("declined SYSTEM_RESET"), "{out}");
        // Off-target there is no Sora, so both the quiesce and the resume report Unavailable.
        // What the test is for is that the reset path *attempts* the restore rather than
        // stranding the shell, and either wording proves the step ran.
        assert!(
            out.contains("resumed:") || out.contains("resume SKIPPED"),
            "{out}"
        );
        assert!(
            !out.contains("system halted"),
            "reset must not strand the shell: {out}"
        );
    }

    #[test]
    fn unknown_command_is_reported() {
        assert!(run("frobnicate x").contains("unknown command: frobnicate"));
    }

    #[test]
    fn blank_line_is_silent() {
        assert_eq!(run("   "), "");
        assert_eq!(run(""), "");
    }

    #[test]
    fn leading_whitespace_is_tolerated() {
        assert!(run("   help").contains("commands"));
    }
}
