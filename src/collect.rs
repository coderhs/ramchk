//! Process scanning, per-app grouping and safety classification.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// How safe it is to kill an app, ordered from safest to most dangerous.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Safety {
    /// A regular GUI app. Quitting it can lose unsaved work, nothing worse.
    Safe,
    /// A background process or CLI tool you own (dev servers, daemons, VMs).
    Caution,
    /// Part of the terminal session ramchk itself runs in.
    Session,
    /// The OS, or a process owned by another user.
    System,
}

impl Safety {
    pub fn label(self) -> &'static str {
        match self {
            Safety::Safe => "safe",
            Safety::Caution => "caution",
            Safety::Session => "this term",
            Safety::System => "system",
        }
    }

    pub fn killable(self) -> bool {
        matches!(self, Safety::Safe | Safety::Caution)
    }
}

#[derive(Clone, Debug)]
pub struct Proc {
    pub pid: u32,
    pub name: String,
    /// argv, or the exe path when argv isn't readable.
    pub cmd: Vec<String>,
    /// Bytes: physical footprint on macOS when readable, otherwise RSS.
    pub mem: u64,
    pub cpu: f32,
    /// Owned by the current user, so we can signal it.
    pub own: bool,
}

#[derive(Clone, Debug)]
pub struct AppGroup {
    pub key: String,
    pub name: String,
    pub procs: Vec<Proc>,
    pub mem: u64,
    pub cpu: f32,
    pub safety: Safety,
    pub reason: &'static str,
}

impl AppGroup {
    /// Memory we could actually get back by killing the processes we own.
    pub fn killable_mem(&self) -> u64 {
        self.procs.iter().filter(|p| p.own).map(|p| p.mem).sum()
    }
}

pub struct Snapshot {
    pub total: u64,
    pub used: u64,
    pub available: u64,
    pub swap_total: u64,
    pub swap_used: u64,
    pub groups: Vec<AppGroup>,
}

pub struct Collector {
    sys: System,
    my_uid: u32,
    is_root: bool,
    pub grouped: bool,
}

impl Collector {
    pub fn new(grouped: bool) -> Self {
        let my_uid = unsafe { libc::getuid() };
        Collector {
            sys: System::new(),
            my_uid,
            is_root: my_uid == 0,
            grouped,
        }
    }

    pub fn refresh(&mut self) -> Snapshot {
        self.sys.refresh_memory();
        self.sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing()
                .with_memory()
                .with_cpu()
                .with_exe(UpdateKind::OnlyIfNotSet)
                .with_cmd(UpdateKind::OnlyIfNotSet)
                .with_user(UpdateKind::OnlyIfNotSet),
        );

        let protected = self.session_pids();
        let info: HashMap<u32, (String, Option<String>)> = self
            .sys
            .processes()
            .iter()
            .map(|(pid, p)| {
                (pid.as_u32(), (p.name().to_string_lossy().into_owned(), p.exe().map(|e| e.to_string_lossy().into_owned())))
            })
            .collect();

        // key -> (display name, procs, representative exe path)
        let mut buckets: HashMap<String, (String, Vec<Proc>, Option<String>)> = HashMap::new();
        let mut protected_keys: HashSet<String> = HashSet::new();

        for (pid, p) in self.sys.processes() {
            // Skip threads (Linux lists them as processes too).
            if p.thread_kind().is_some() {
                continue;
            }
            let pid = pid.as_u32();
            let name = p.name().to_string_lossy().into_owned();
            let exe = p.exe().map(|e| e.to_string_lossy().into_owned());
            let uid = p.user_id().map(|u| **u);
            let own = self.is_root || uid == Some(self.my_uid);
            let mem = footprint(pid).unwrap_or_else(|| p.memory());
            if mem == 0 {
                continue; // kernel threads, zombies
            }
            let mut cmd: Vec<String> = p.cmd().iter().map(|s| s.to_string_lossy().into_owned()).collect();
            if cmd.is_empty() {
                cmd.extend(exe.clone());
            }

            // OS helper processes (VMs, WebKit content, XPC services) are charged
            // to the app that asked for them, like Activity Monitor does.
            let owner = exe
                .as_deref()
                .filter(|e| own && e.starts_with("/System/Library/"))
                .and_then(|_| responsible_pid(pid))
                .filter(|r| *r != pid)
                .and_then(|r| info.get(&r));
            let (group_name, group_exe) = match owner {
                Some((n, e)) => (n.clone(), e.clone()),
                None => (name.clone(), exe.clone()),
            };

            let (key, display) = if self.grouped {
                match group_exe.as_deref().and_then(bundle_of) {
                    Some((bundle_path, bundle_name)) => (bundle_path, bundle_name),
                    None => (format!("name:{group_name}"), group_name.clone()),
                }
            } else {
                (format!("pid:{pid}"), name.clone())
            };

            if protected.contains(&pid) {
                protected_keys.insert(key.clone());
            }

            let entry = buckets.entry(key).or_insert_with(|| (display, Vec::new(), None));
            if entry.2.is_none() {
                entry.2 = if self.grouped { group_exe } else { exe.clone() };
            }
            entry.1.push(Proc { pid, name, cmd, mem, cpu: p.cpu_usage(), own });
        }

        let mut groups: Vec<AppGroup> = buckets
            .into_iter()
            .map(|(key, (name, mut procs, exe))| {
                procs.sort_by(|a, b| b.mem.cmp(&a.mem));
                let mem = procs.iter().map(|p| p.mem).sum();
                let cpu = procs.iter().map(|p| p.cpu).sum();
                let all_foreign = procs.iter().all(|p| !p.own);
                let is_vm = procs.iter().any(|p| is_vm_process(&p.name));
                let (safety, reason) = if protected_keys.contains(&key) {
                    (Safety::Session, "runs the terminal you're using right now")
                } else if is_vm && !all_foreign {
                    (
                        Safety::Caution,
                        "hosts a Linux VM (Docker/Lima/Colima): killing it stops every container inside. Prefer stopping it cleanly, or give it less RAM",
                    )
                } else {
                    classify(&name, exe.as_deref(), all_foreign)
                };
                let name = if is_vm && !name.contains("VM") { format!("{name} (VM)") } else { name };
                AppGroup { key, name, procs, mem, cpu, safety, reason }
            })
            .collect();
        groups.sort_by(|a, b| b.mem.cmp(&a.mem));

        Snapshot {
            total: self.sys.total_memory(),
            used: self.sys.used_memory(),
            available: self.sys.available_memory(),
            swap_total: self.sys.total_swap(),
            swap_used: self.sys.used_swap(),
            groups,
        }
    }

    /// ramchk itself and every ancestor (shell, terminal emulator, ...).
    fn session_pids(&self) -> HashSet<u32> {
        let mut set = HashSet::new();
        let me = sysinfo::get_current_pid().ok();
        // Walk up from ramchk, and from the app macOS holds responsible for it
        // (the terminal emulator), since the parent chain can break at a pty helper.
        let starts = [me, me.and_then(|p| responsible_pid(p.as_u32())).map(sysinfo::Pid::from_u32)];
        for start in starts {
            let mut cur = start;
            while let Some(pid) = cur {
                if pid.as_u32() <= 1 || !set.insert(pid.as_u32()) {
                    break;
                }
                cur = self.sys.process(pid).and_then(|p| p.parent());
            }
        }
        set
    }
}

/// Send SIGTERM (or SIGKILL when `force`) to each pid. Returns (sent, failed).
pub fn kill(pids: &[u32], force: bool) -> (usize, usize) {
    let sig = if force { libc::SIGKILL } else { libc::SIGTERM };
    let mut ok = 0;
    let mut failed = 0;
    for &pid in pids {
        if pid <= 1 {
            failed += 1;
            continue;
        }
        if unsafe { libc::kill(pid as libc::pid_t, sig) } == 0 {
            ok += 1;
        } else {
            failed += 1;
        }
    }
    (ok, failed)
}

/// Find the outermost `.app` bundle in an executable path:
/// `/Applications/Google Chrome.app/Contents/.../Helper.app/...` -> "Google Chrome".
fn bundle_of(exe: &str) -> Option<(String, String)> {
    let idx = exe.find(".app/")?;
    let bundle_path = &exe[..idx + 4];
    let name = Path::new(bundle_path).file_stem()?.to_string_lossy().into_owned();
    Some((bundle_path.to_string(), name))
}

const CRITICAL_NAMES: &[&str] = &[
    // macOS
    "kernel_task", "launchd", "WindowServer", "loginwindow", "opendirectoryd", "configd",
    "coreaudiod", "mds", "mds_stores", "mdworker", "mdworker_shared", "notifyd", "logd",
    "syslogd", "securityd", "trustd", "cfprefsd", "distnoted", "UserEventAgent",
    "SystemUIServer", "Dock", "ControlCenter", "NotificationCenter", "Spotlight",
    "powerd", "hidd", "bluetoothd", "airportd", "kextd", "watchdogd", "sandboxd",
    // Linux
    "systemd", "init", "kthreadd", "Xorg", "Xwayland", "gnome-shell", "kwin_x11",
    "kwin_wayland", "plasmashell", "dbus-daemon", "pipewire", "pulseaudio", "NetworkManager",
    "sshd",
];

fn classify(name: &str, exe: Option<&str>, all_foreign: bool) -> (Safety, &'static str) {
    if name == "Finder" {
        return (Safety::Caution, "Finder relaunches itself immediately, little to gain");
    }
    if CRITICAL_NAMES.contains(&name) {
        return (Safety::System, "core OS process: killing it can log you out or crash the system");
    }
    if all_foreign {
        return (Safety::System, "owned by root/another user: needs sudo, usually a system service");
    }
    if let Some(exe) = exe {
        let user_app_dirs = ["/System/Applications/", "/System/Volumes/Preboot/Cryptexes/App/"];
        if user_app_dirs.iter().any(|d| exe.starts_with(d)) {
            return (Safety::Safe, "built-in app: quitting is safe, save your work first");
        }
        let system_dirs = [
            "/System/", "/usr/libexec/", "/usr/sbin/", "/sbin/", "/Library/Apple/",
            "/usr/lib/systemd/", "/lib/systemd/",
        ];
        if system_dirs.iter().any(|d| exe.starts_with(d)) {
            return (Safety::System, "OS component: it will usually just respawn, not worth it");
        }
        if exe.contains(".app/") {
            return (Safety::Safe, "regular app: quitting is safe, save your work first");
        }
    }
    (
        Safety::Caution,
        "background process / CLI tool: check it's not a server or job you need",
    )
}

fn is_vm_process(name: &str) -> bool {
    name == "com.apple.Virtualization.VirtualMachine"
        || name.starts_with("qemu-system")
        || name == "com.docker.virtualization"
        || name == "com.docker.hyperkit"
}

/// The process macOS holds responsible for `pid` (e.g. the app that launched an
/// XPC service). Private but stable libsystem API, looked up at runtime.
#[cfg(target_os = "macos")]
fn responsible_pid(pid: u32) -> Option<u32> {
    use std::sync::OnceLock;
    type F = unsafe extern "C" fn(libc::pid_t) -> libc::pid_t;
    static FUNC: OnceLock<Option<F>> = OnceLock::new();
    let f = FUNC.get_or_init(|| {
        let sym = unsafe {
            libc::dlsym(libc::RTLD_DEFAULT, c"responsibility_get_pid_responsible_for_pid".as_ptr())
        };
        (!sym.is_null()).then(|| unsafe { std::mem::transmute::<*mut libc::c_void, F>(sym) })
    });
    let r = unsafe { (*f)?(pid as libc::pid_t) };
    (r > 0).then_some(r as u32)
}

#[cfg(not(target_os = "macos"))]
fn responsible_pid(_pid: u32) -> Option<u32> {
    None
}

/// Physical footprint, the number Activity Monitor shows as "Memory".
/// RSS double counts shared pages across an app's helper processes, footprint doesn't.
#[cfg(target_os = "macos")]
fn footprint(pid: u32) -> Option<u64> {
    #[repr(C)]
    #[derive(Default)]
    struct RusageInfoV2 {
        ri_uuid: [u8; 16],
        ri_user_time: u64,
        ri_system_time: u64,
        ri_pkg_idle_wkups: u64,
        ri_interrupt_wkups: u64,
        ri_pageins: u64,
        ri_wired_size: u64,
        ri_resident_size: u64,
        ri_phys_footprint: u64,
        ri_proc_start_abstime: u64,
        ri_proc_exit_abstime: u64,
        ri_child_user_time: u64,
        ri_child_system_time: u64,
        ri_child_pkg_idle_wkups: u64,
        ri_child_interrupt_wkups: u64,
        ri_child_pageins: u64,
        ri_child_elapsed_abstime: u64,
        ri_diskio_bytesread: u64,
        ri_diskio_byteswritten: u64,
    }
    unsafe extern "C" {
        fn proc_pid_rusage(pid: libc::c_int, flavor: libc::c_int, buffer: *mut RusageInfoV2) -> libc::c_int;
    }
    const RUSAGE_INFO_V2: libc::c_int = 2;
    let mut info = RusageInfoV2::default();
    let rc = unsafe { proc_pid_rusage(pid as libc::c_int, RUSAGE_INFO_V2, &mut info) };
    (rc == 0 && info.ri_phys_footprint > 0).then_some(info.ri_phys_footprint)
}

#[cfg(not(target_os = "macos"))]
fn footprint(_pid: u32) -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_uses_outermost_app() {
        let exe = "/Applications/Google Chrome.app/Contents/Frameworks/Google Chrome Framework.framework/Helpers/Google Chrome Helper (Renderer).app/Contents/MacOS/Google Chrome Helper (Renderer)";
        let (path, name) = bundle_of(exe).unwrap();
        assert_eq!(path, "/Applications/Google Chrome.app");
        assert_eq!(name, "Google Chrome");
        assert!(bundle_of("/usr/bin/python3").is_none());
    }

    #[test]
    fn classification() {
        assert_eq!(classify("WindowServer", None, false).0, Safety::System);
        assert_eq!(classify("Slack", Some("/Applications/Slack.app/Contents/MacOS/Slack"), false).0, Safety::Safe);
        assert_eq!(classify("Notes", Some("/System/Applications/Notes.app/Contents/MacOS/Notes"), false).0, Safety::Safe);
        assert_eq!(classify("node", Some("/opt/homebrew/bin/node"), false).0, Safety::Caution);
        assert_eq!(classify("foo", Some("/usr/libexec/foo"), false).0, Safety::System);
        assert_eq!(classify("postgres", None, true).0, Safety::System);
    }
}
