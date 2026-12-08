// Process plumbing shared by the generation CLIs: a clean environment, a scratch folder, bounded
// time and output, and diagnostics kept when a run fails.
use crate::{
    extraction::{error, OutputContract},
    vault::Error,
};
use std::{
    fs,
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Output, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread::JoinHandle,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(300);
// A run whose output stops growing for this long has stalled (seen once: Claude Code's start-up
// event, then nothing). Claude Code sends its whole answer as one event, so a slow model can be
// silent for a while; this leaves a wide margin and still fails well before the overall limit.
const SILENCE: Duration = Duration::from_secs(180);
// Windows PowerShell, which the Windows probes start, can take over 15 s to start cold on a busy
// machine.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(if cfg!(windows) { 60 } else { 15 });

pub struct Limits {
    pub total: Duration,
    pub silence: Duration,
}
const MAX_EVENTS: u64 = 4_194_304;
const MAX_DIAGNOSTIC: u64 = 262_144;
pub const MAX_ANSWER: usize = 262_144;
// Each run's scratch folder name; a Claude Code transcript ever written from one is never ingested.
pub const SCRATCH_PREFIX: &str = "tezcatl-generation-";
const ENVIRONMENT: [&str; 23] = [
    "HOME",
    "USER", // Claude uses the macOS account name to locate its subscription in Keychain.
    "TMPDIR",
    "LANG",
    "PATH",
    "PATHEXT",
    "SystemRoot",
    "WINDIR",
    "COMSPEC",
    "TEMP",
    "TMP",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "SystemDrive",
    "OS",
    // On Linux desktops gh and git credential helpers reach the keyring over the session bus.
    "DBUS_SESSION_BUS_ADDRESS",
    "XDG_RUNTIME_DIR",
    "PROCESSOR_ARCHITECTURE",
];

struct Process {
    child: Child,
    writer: Option<JoinHandle<io::Result<()>>>,
    #[cfg(unix)]
    group: Option<unix_group::Group>,
    #[cfg(windows)]
    job: windows_job::Job,
}

impl Process {
    fn spawn(mut command: Command, dispatch_lock: Option<fs::File>) -> io::Result<Self> {
        #[cfg(unix)]
        let group = dispatch_lock.map(unix_group::Group::start).transpose()?;
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(group.as_ref().map_or(0, |group| group.pid));
        }
        #[cfg(not(unix))]
        let _ = dispatch_lock;
        #[cfg(windows)]
        let job = windows_job::Job::prepare(&mut command)?;
        let process = Self {
            child: command.spawn()?,
            writer: None,
            #[cfg(unix)]
            group,
            #[cfg(windows)]
            job,
        };
        #[cfg(windows)]
        process.job.start_child(&process.child)?;
        Ok(process)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // npm launchers spawn the native runner: kill the owned group, not just the wrapper.
        #[cfg(unix)]
        if let Some(group) = self.group.take() {
            drop(group);
        } else {
            // SAFETY: spawn creates this child's private process group before exec.
            unsafe { libc::kill(-(self.child.id() as i32), libc::SIGKILL) };
        }
        #[cfg(windows)]
        self.job.stop();
        let _ = self.child.kill();
        if let Some(writer) = self.writer.take() {
            #[cfg(windows)]
            windows_job::cancel_write(&writer);
            let _ = writer.join();
        }
        let _ = self.child.wait();
    }
}

#[cfg(unix)]
pub(crate) const DISPATCH_RUNNER_LOCK: &str = "dispatch-runner.lock";

#[cfg(unix)]
pub(crate) fn dispatch_group_stopped(lock: &mut fs::File) -> io::Result<bool> {
    lock.rewind()?;
    let mut recorded = [0; std::mem::size_of::<libc::pid_t>()];
    match lock.read_exact(&mut recorded) {
        // The provider cannot start before the whole group ID has been written.
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(true),
        result => result?,
    }
    let pid = libc::pid_t::from_ne_bytes(recorded);
    if pid <= 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid dispatch process group.",
        ));
    }
    if !unix_group::stopped(pid)? {
        return Ok(false);
    }
    lock.set_len(0)?;
    Ok(true)
}

#[cfg(unix)]
mod unix_group {
    use super::*;
    use std::os::fd::AsRawFd;

    pub(super) struct Group {
        pub(super) pid: libc::pid_t,
        _owner: io::PipeWriter,
        // Shares the lifetime lock with the watcher, so the recorded ID can be cleared before it is freed.
        lock: fs::File,
    }

    impl Group {
        pub(super) fn start(mut lock: fs::File) -> io::Result<Self> {
            let (watch, owner) = io::pipe()?;
            let (watch_fd, lock_fd) = (watch.as_raw_fd(), lock.as_raw_fd());
            // SAFETY: sysconf only queries the descriptor limit. Capture it before forking.
            let limit = unsafe { libc::sysconf(libc::_SC_OPEN_MAX) };
            let limit = i32::try_from(limit)
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| io::Error::other("Could not get the open-file limit."))?;
            // SAFETY: the child uses only async-signal-safe operations and never returns to Rust.
            let pid = unsafe { libc::fork() };
            if pid < 0 {
                return Err(io::Error::last_os_error());
            }
            if pid == 0 {
                unsafe {
                    if libc::setpgid(0, 0) != 0 {
                        libc::_exit(1);
                    }
                    // Keep the lifetime lock and read end; release inherited app and SQLite handles.
                    for fd in 0..limit {
                        if fd != watch_fd && fd != lock_fd {
                            libc::close(fd);
                        }
                    }
                    let mut byte = 0u8;
                    libc::read(watch_fd, (&mut byte as *mut u8).cast(), 1);
                    // The watcher is still in this group, so its ID cannot be recycled.
                    libc::kill(-libc::getpid(), libc::SIGKILL);
                    libc::_exit(1);
                }
            }
            let group = Self {
                pid,
                _owner: owner,
                lock: lock.try_clone()?,
            };
            // SAFETY: pid is our forked child. Set its group before the runner tries to join it.
            if unsafe { libc::setpgid(pid, pid) } != 0 {
                return Err(io::Error::last_os_error());
            }
            lock.set_len(0)?;
            lock.rewind()?;
            lock.write_all(&pid.to_ne_bytes())?;
            lock.sync_data()?;
            Ok(group)
        }
    }

    impl Drop for Group {
        fn drop(&mut self) {
            // SAFETY: the group is anchored by our forked child until we reap it.
            unsafe {
                libc::kill(-self.pid, libc::SIGKILL);
                libc::kill(self.pid, libc::SIGKILL);
                while libc::waitpid(self.pid, std::ptr::null_mut(), 0) < 0
                    && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted
                {
                }
            }
            // The group is gone. A stale ID could later name an unrelated group and block dispatch.
            let _ = self.lock.set_len(0);
        }
    }

    pub(super) fn stopped(pid: libc::pid_t) -> io::Result<bool> {
        // SAFETY: signal zero probes for the group and never delivers a signal.
        if unsafe { libc::kill(-pid, 0) } != 0 {
            let e = io::Error::last_os_error();
            return match e.raw_os_error() {
                // Provider processes run as this user, so a group owned by another user is not ours.
                Some(libc::ESRCH | libc::EPERM) => Ok(true),
                _ => Err(e),
            };
        }
        // Linux can retain killed descendants as zombies under a service manager or container.
        #[cfg(target_os = "linux")]
        {
            for entry in fs::read_dir("/proc")? {
                let entry = entry?;
                if entry
                    .file_name()
                    .to_string_lossy()
                    .parse::<libc::pid_t>()
                    .is_err()
                {
                    continue;
                }
                let stat = match fs::read(entry.path().join("stat")) {
                    Ok(stat) => stat,
                    Err(e) if matches!(e.raw_os_error(), Some(libc::ENOENT | libc::ESRCH)) => {
                        continue
                    }
                    Err(e) => return Err(e),
                };
                let stat = String::from_utf8_lossy(&stat);
                let (_, info) = stat.rsplit_once(") ").ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Could not read dispatch process group status.",
                    )
                })?;
                let mut fields = info.split_ascii_whitespace();
                let state = fields.next();
                let group = fields
                    .nth(1)
                    .and_then(|value| value.parse::<libc::pid_t>().ok());
                if group == Some(pid) && !matches!(state, Some("Z" | "X" | "x")) {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        #[cfg(not(target_os = "linux"))]
        Ok(false)
    }
}

// Run a noninteractive command under a caller's deadline, including its descendants.
pub fn output_before<Guard>(
    mut command: Command,
    name: &str,
    deadline: Instant,
    max_output: u64,
    begin: impl FnOnce() -> Result<Guard, Error>,
) -> Result<Output, Error> {
    let timed_out = || error(format!("{name} exceeded its deadline."));
    let remaining = || {
        deadline
            .checked_duration_since(Instant::now())
            .filter(|time| !time.is_zero())
            .ok_or_else(timed_out)
    };
    remaining()?;
    let mut stdout = tempfile::tempfile()?;
    let mut stderr = tempfile::tempfile()?;
    command
        .stdin(Stdio::null())
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?);
    let mut process = {
        let _permit = begin()?;
        remaining()?;
        Process::spawn(command, None).map_err(|e| error(format!("Could not start {name}: {e}")))?
    };
    let check_size = || -> Result<(), Error> {
        if stdout.metadata()?.len() > max_output || stderr.metadata()?.len() > max_output {
            return Err(error(format!("{name} exceeded its output limit.")));
        }
        Ok(())
    };
    let status = loop {
        check_size()?;
        if let Some(status) = process.child.try_wait()? {
            break status;
        }
        std::thread::sleep(remaining()?.min(Duration::from_millis(50)));
    };
    drop(process);
    check_size()?;
    let read = |file: &mut fs::File| -> Result<Vec<u8>, Error> {
        file.rewind()?;
        let mut bytes = Vec::new();
        file.take(max_output).read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    Ok(Output {
        status,
        stdout: read(&mut stdout)?,
        stderr: read(&mut stderr)?,
    })
}

#[cfg(windows)]
mod windows_job {
    use super::*;
    use std::os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    };
    use windows_sys::Win32::{
        Foundation::{HANDLE, INVALID_HANDLE_VALUE},
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD,
                THREADENTRY32,
            },
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
                SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            },
            Threading::{
                OpenThread, ResumeThread, CREATE_NO_WINDOW, CREATE_SUSPENDED, THREAD_SUSPEND_RESUME,
            },
            IO::CancelSynchronousIo,
        },
    };

    fn own(handle: HANDLE) -> io::Result<OwnedHandle> {
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: callers pass only newly created handles, which are closed by OwnedHandle.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    pub(super) struct Job(Option<OwnedHandle>);

    impl Job {
        pub(super) fn prepare(command: &mut Command) -> io::Result<Self> {
            // SAFETY: null arguments create an unnamed, non-inheritable job.
            let job = own(unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) })?;
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: the handle is live and the buffer matches the requested information class.
            let configured = unsafe {
                SetInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    std::mem::size_of_val(&limits) as u32,
                )
            };
            if configured == 0 {
                return Err(io::Error::last_os_error());
            }
            command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
            Ok(Self(Some(job)))
        }

        pub(super) fn start_child(&self, child: &Child) -> io::Result<()> {
            let job = self.0.as_ref().expect("job is open at startup");
            // SAFETY: both handles are live, and the child cannot execute before assignment.
            if unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) } == 0
            {
                return Err(io::Error::last_os_error());
            }
            // Command does not expose the primary thread handle on stable Rust.
            // SAFETY: a system thread snapshot takes no pointer arguments.
            let snapshot = own(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) })?;
            let mut entry = THREADENTRY32 {
                dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
                ..Default::default()
            };
            // SAFETY: the initialized entry and the snapshot remain valid during enumeration.
            let mut found = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) };
            while found != 0 {
                if entry.th32OwnerProcessID == child.id() {
                    // SAFETY: the identified thread belongs to the suspended child.
                    let thread =
                        own(unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) })?;
                    // SAFETY: the handle is live and grants permission to resume the thread.
                    return if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
                        Err(io::Error::last_os_error())
                    } else {
                        Ok(())
                    };
                }
                entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
                // SAFETY: the initialized entry and snapshot are still live.
                found = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) };
            }
            Err(io::Error::last_os_error())
        }

        pub(super) fn stop(&mut self) {
            // Closing the sole handle terminates the job, including any inherited pipe readers.
            drop(self.0.take());
        }
    }

    pub(super) fn cancel_write(writer: &JoinHandle<io::Result<()>>) {
        // SAFETY: the writer handle stays valid until the caller joins it.
        unsafe {
            CancelSynchronousIo(writer.as_raw_handle());
        }
    }
}

// Starts from an empty environment so no API key, provider or parent-session variable leaks in.
pub fn command(executable: &Path, prefix: &[String]) -> Command {
    let mut command = Command::new(executable);
    command.args(prefix).env_clear();
    for name in ENVIRONMENT {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    // Finder and desktop-menu launches have a minimal PATH; npm runners still need their Node interpreter.
    #[cfg(unix)]
    if let Ok(path) = std::env::join_paths(search_paths()) {
        command.env("PATH", path);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    command
}

pub(crate) fn dispatch_command(
    executable: &Path,
    prefix: &[String],
    private_home: &Path,
) -> Command {
    let mut command = Command::new(executable);
    command.args(prefix).env_clear();
    for name in ["PATH", "PATHEXT", "SystemRoot", "WINDIR", "COMSPEC", "LANG"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    for name in [
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "TMPDIR",
        "TEMP",
        "TMP",
    ] {
        command.env(name, private_home);
    }
    command
}

pub fn home() -> Result<PathBuf, Error> {
    let variable = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(variable)
        .map(PathBuf::from)
        .ok_or_else(|| error("User home directory is unavailable."))
}

pub(crate) fn search_paths() -> Vec<PathBuf> {
    #[allow(unused_mut)]
    let mut paths = std::env::var_os("PATH")
        .into_iter()
        .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .collect::<Vec<_>>();
    // Where the native and npm installers put runners when the login shell's PATH is not inherited.
    #[cfg(unix)]
    {
        if let Ok(home) = home() {
            paths.extend([".local/bin", ".npm-global/bin"].map(|folder| home.join(folder)));
        }
        #[cfg(target_os = "macos")]
        paths.push(PathBuf::from("/opt/homebrew/bin"));
        paths.extend(["/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from));
    }
    paths
}

pub fn on_path(file: &str) -> Option<PathBuf> {
    search_paths()
        .into_iter()
        .map(|folder| folder.join(file))
        .find(|path| path.is_file())
}

pub fn valid_model(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 128
        && model
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '[' | ']'))
}

pub fn schema(contract: &OutputContract) -> &'static [u8] {
    match contract {
        OutputContract::Insights => include_bytes!("extraction-schema.json"),
        OutputContract::Handoff => include_bytes!("handoff-schema.json"),
        OutputContract::Development => include_bytes!("development-schema.json"),
        OutputContract::Lessons => include_bytes!("lessons-schema.json"),
        OutputContract::Summary => include_bytes!("summary-schema.json"),
    }
}

pub fn scratch(data: &Path) -> Result<tempfile::TempDir, Error> {
    fs::create_dir_all(data)?;
    Ok(tempfile::Builder::new()
        .prefix(SCRATCH_PREFIX)
        .tempdir_in(data)?)
}

pub struct Run {
    pub status: ExitStatus,
    pub events: PathBuf,
    pub diagnostic: PathBuf,
}

// Compatibility and login checks share one deadline and never run in a project checkout.
pub(crate) struct Startup<'a> {
    folder: tempfile::TempDir,
    cancel: &'a AtomicBool,
    deadline: Instant,
}

impl<'a> Startup<'a> {
    pub(crate) fn new(data: &Path, cancel: &'a AtomicBool) -> Result<Self, Error> {
        Ok(Self {
            folder: scratch(data)?,
            cancel,
            deadline: Instant::now() + STARTUP_TIMEOUT,
        })
    }

    pub(crate) fn output(
        &self,
        mut command: Command,
        name: &str,
        args: &[&str],
    ) -> Result<Output, Error> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(error(format!("{name} startup timed out; nothing saved.")));
        }
        command.current_dir(self.folder.path()).args(args);
        let run = bounded_with(
            command,
            name,
            self.folder.path(),
            "",
            self.cancel,
            Limits {
                total: remaining,
                silence: remaining,
            },
        )?;
        Ok(Output {
            status: run.status,
            stdout: fs::read(run.events)?,
            stderr: fs::read(run.diagnostic)?,
        })
    }
}

// Runs a fully configured command with stdout and stderr captured in `folder`, sends the prompt on
// stdin, and stops it on cancellation, timeout or oversized output.
pub fn bounded(
    command: Command,
    name: &str,
    folder: &Path,
    prompt: &str,
    cancel: &AtomicBool,
) -> Result<Run, Error> {
    let limits = Limits {
        total: TIMEOUT,
        silence: SILENCE,
    };
    bounded_with(command, name, folder, prompt, cancel, limits)
}

pub fn bounded_with(
    command: Command,
    name: &str,
    folder: &Path,
    prompt: &str,
    cancel: &AtomicBool,
    limits: Limits,
) -> Result<Run, Error> {
    bounded_with_start(command, name, folder, Some(prompt), cancel, limits, || {
        Ok(((), None))
    })
}

// A caller supplying stdin directly must finish preparing it before the launch check.
pub(crate) fn bounded_with_start<Guard>(
    mut command: Command,
    name: &str,
    folder: &Path,
    prompt: Option<&str>,
    cancel: &AtomicBool,
    limits: Limits,
    begin: impl FnOnce() -> Result<(Guard, Option<fs::File>), Error>,
) -> Result<Run, Error> {
    if cancel.load(Ordering::SeqCst) {
        return Err(error("Generation cancelled; nothing saved."));
    }
    let events = folder.join("events.jsonl");
    let diagnostic = folder.join("diagnostic.txt");
    if let Some(prompt) = prompt {
        command.stdin(if prompt.is_empty() {
            Stdio::null()
        } else {
            Stdio::piped()
        });
    }
    command
        .stdout(fs::File::create(&events)?)
        .stderr(fs::File::create(&diagnostic)?);
    let (mut process, started) = {
        let (_permit, dispatch_lock) = begin()?;
        let started = Instant::now();
        let mut process = Process::spawn(command, dispatch_lock)
            .map_err(|e| error(format!("Could not start restricted {name}: {e}")))?;
        if let (Some(mut stdin), Some(prompt)) = (process.child.stdin.take(), prompt) {
            let input = prompt.as_bytes().to_vec();
            // Keep supervision independent of a child (or an inherited pipe reader) that never reads.
            process.writer = Some(
                std::thread::Builder::new()
                    .spawn(move || stdin.write_all(&input))
                    .map_err(error)?,
            );
        }
        (process, started)
    };
    let (mut written, mut progressed) = (0, started);
    let status = loop {
        let exited = if process.writer.is_none() {
            process.child.try_wait().map_err(error)?
        } else {
            None
        };
        let output = fs::metadata(&events)?.len();
        let stderr = fs::metadata(&diagnostic)?.len();
        let size = output + stderr;
        if size != written {
            (written, progressed) = (size, Instant::now());
        }
        if cancel.load(Ordering::SeqCst) {
            return Err(error("Generation cancelled; nothing saved."));
        }
        if started.elapsed() > limits.total || output > MAX_EVENTS || stderr > MAX_DIAGNOSTIC {
            return Err(error(
                "Generation timed out or exceeded output bounds; nothing saved. Retry with less input."
            ));
        }
        if progressed.elapsed() > limits.silence {
            return Err(error(format!(
                "{name} stalled: no output for {} s; nothing saved. This is usually a stuck request; try again.",
                limits.silence.as_secs()
            )));
        }
        if process
            .writer
            .as_ref()
            .is_some_and(|writer| writer.is_finished())
        {
            process
                .writer
                .take()
                .unwrap()
                .join()
                .map_err(|_| error(format!("Could not write {name} input.")))?
                .map_err(error)?;
        }
        if let Some(status) = exited {
            break status;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    drop(process);
    if fs::metadata(&events)?.len() > MAX_EVENTS
        || fs::metadata(&diagnostic)?.len() > MAX_DIAGNOSTIC
    {
        return Err(error("Generation exceeded output bounds; nothing saved."));
    }
    Ok(Run {
        status,
        events,
        diagnostic,
    })
}

// A failed run keeps its scratch folder for diagnosis and says where.
pub fn keep_on_failure<T>(
    scratch: tempfile::TempDir,
    result: Result<T, Error>,
) -> Result<T, Error> {
    result.map_err(|failure| {
        let retained = scratch.keep();
        error(format!(
            "{} Diagnostic files retained at {}",
            failure.message,
            retained.display()
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn dispatch_recovery_waits_until_an_orphaned_provider_group_has_stopped() {
        use std::fs::TryLockError;

        const MODE: &str = "TEZCATL_TEST_DISPATCH_LIFETIME";
        const FIXTURE: &str = "TEZCATL_TEST_DISPATCH_LIFETIME_DIR";
        let executable = std::env::current_exe().unwrap();
        let fixture = |mode: &str, data: &Path| {
            let mut command = Command::new(&executable);
            command.args([
                "--exact",
                "runner_process::tests::dispatch_recovery_waits_until_an_orphaned_provider_group_has_stopped",
            ]).env(MODE, mode).env(FIXTURE, data);
            command
        };
        let open = |data: &Path, file: &str| {
            fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(data.join(file))
                .unwrap()
        };
        let limits = || Limits {
            total: Duration::from_secs(20),
            silence: Duration::from_secs(20),
        };
        if let Some(mode) = std::env::var_os(MODE) {
            let data = PathBuf::from(std::env::var_os(FIXTURE).unwrap());
            match mode.to_str().unwrap() {
                "supervisor" => {
                    bounded_with_start(
                        fixture("wrapper", &data),
                        "Fixture",
                        &data,
                        Some(""),
                        &AtomicBool::new(false),
                        limits(),
                        || {
                            let lock = open(&data, DISPATCH_RUNNER_LOCK);
                            lock.lock()?;
                            Ok(((), Some(lock)))
                        },
                    )
                    .unwrap();
                }
                "wrapper" => {
                    assert!(fixture("provider", &data).status().unwrap().success());
                }
                "provider" => {
                    let lock = open(&data, "active-provider.lock");
                    lock.lock().unwrap();
                    fs::write(data.join("ready"), "").unwrap();
                    std::thread::sleep(Duration::from_secs(15));
                }
                _ => panic!("Unknown fixture stage"),
            }
            return;
        }

        let data = tempfile::tempdir().unwrap();
        let projects = crate::projects::Projects::new(data.path().into()).unwrap();
        projects.work_orders(&[]).unwrap();
        assert!(projects.dispatch_runs(1, 1).unwrap().is_empty());
        projects
            .db()
            .unwrap()
            .execute(
                "INSERT INTO dispatch_runs(order_id,repo,harness,started,outcome)
             VALUES (1,'fixture/app','Codex',1,'running')",
                [],
            )
            .unwrap();
        let mut supervisor = fixture("supervisor", data.path()).spawn().unwrap();
        let ready = data.path().join("ready");
        let startup = Instant::now() + Duration::from_secs(5);
        while !ready.exists() && Instant::now() < startup {
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut lifetime = open(data.path(), DISPATCH_RUNNER_LOCK);
        let blocked = lifetime.try_lock();
        let claim = projects.dispatch_runs(1, 2);
        supervisor.kill().unwrap();
        assert!(!supervisor.wait().unwrap().success());
        assert!(
            ready.exists(),
            "The provider must have started before the supervisor is killed"
        );
        assert!(matches!(blocked, Err(TryLockError::WouldBlock)));
        assert_eq!(claim.unwrap()[0].outcome, "running");

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match lifetime.try_lock() {
                Ok(()) => {
                    if dispatch_group_stopped(&mut lifetime).unwrap() {
                        break;
                    }
                    lifetime.unlock().unwrap();
                }
                Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Error(e)) => panic!("{e}"),
            }
            assert!(Instant::now() < deadline, "The provider group did not stop");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(open(data.path(), "active-provider.lock").try_lock().is_ok());
        lifetime.unlock().unwrap();
        assert_eq!(projects.dispatch_runs(1, 3).unwrap()[0].outcome, "failed");
    }

    #[test]
    fn the_start_check_controls_handoff_of_prepared_stdin() {
        use std::io::Seek;

        let data = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let received = data.path().join("received");
        let run = |allowed| {
            let mut input = tempfile::tempfile_in(data.path()).unwrap();
            input.write_all(b"Approved fixture prompt").unwrap();
            input.rewind().unwrap();
            let mut fixture = Command::new(if cfg!(windows) {
                "python.exe"
            } else {
                "python3"
            });
            fixture.args(["-I", "-S", "-c", "import pathlib, sys; pathlib.Path(sys.argv[1]).write_text(sys.stdin.read(), encoding='utf-8')"])
                .arg(&received).stdin(input);
            bounded_with_start(
                fixture,
                "Fixture",
                data.path(),
                None,
                &cancel,
                Limits {
                    total: STARTUP_TIMEOUT,
                    silence: STARTUP_TIMEOUT,
                },
                || {
                    if allowed {
                        Ok(((), None))
                    } else {
                        Err(error("Start denied"))
                    }
                },
            )
        };
        assert_eq!(run(false).err().unwrap().message, "Start denied");
        assert!(!received.exists());
        assert!(run(true).unwrap().status.success());
        assert_eq!(
            fs::read_to_string(received).unwrap(),
            "Approved fixture prompt"
        );
    }

    #[test]
    fn a_startup_probe_stops_at_the_remaining_deadline() {
        let data = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let mut startup = Startup::new(data.path(), &cancel).unwrap();
        startup.deadline = Instant::now() + Duration::from_millis(250);
        let mut fixture = Command::new(if cfg!(windows) {
            "python.exe"
        } else {
            "python3"
        });
        fixture.args(["-I", "-S", "-c", "import time; time.sleep(5)"]);
        let started = Instant::now();
        let failure = startup.output(fixture, "Fixture", &[]).unwrap_err();
        assert!(failure.message.contains("timed out"), "{}", failure.message);
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
