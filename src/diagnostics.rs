use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};

static LOG: OnceLock<StartupLog> = OnceLock::new();
static LOGGER: DiagnosticsLogger = DiagnosticsLogger;
const MAX_LOG_BYTES: u64 = 1024 * 1024;

struct DiagnosticsLogger;

impl log::Log for DiagnosticsLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        match metadata.level() {
            log::Level::Error | log::Level::Warn => true,
            log::Level::Info => {
                let target = metadata.target();
                target.starts_with("eframe")
                    || target.starts_with("egui_wgpu")
                    || target.starts_with("egui_glow")
                    || target.starts_with("wgpu")
                    || target.starts_with("winit")
            }
            _ => false,
        }
    }

    fn log(&self, record_entry: &log::Record<'_>) {
        if self.enabled(record_entry.metadata()) {
            record(&format!(
                "[{} {}] {}",
                record_entry.level(),
                record_entry.target(),
                record_entry.args()
            ));
        }
    }

    fn flush(&self) {}
}

struct StartupLog {
    directory: PathBuf,
    path: PathBuf,
    file: Mutex<File>,
}

impl StartupLog {
    fn create(directory: &Path) -> io::Result<Self> {
        create_private_directory(directory)?;
        let path = directory.join("startup.log");
        // Several windows share the log, so it is only rotated when it grows large.
        if fs::metadata(&path).is_ok_and(|metadata| metadata.len() > MAX_LOG_BYTES) {
            let _ = fs::rename(&path, directory.join("startup.old.log"));
        }
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        Ok(Self {
            directory: directory.to_path_buf(),
            path,
            file: Mutex::new(file),
        })
    }

    fn pending_marker_path(&self) -> PathBuf {
        self.directory.join("graphics-init.pending")
    }

    fn remembered_renderer_path(&self) -> PathBuf {
        self.directory.join("graphics-renderer")
    }

    fn write(&self, message: &str) {
        if let Ok(mut file) = self.file.lock() {
            write_line(&mut file, message);
        }
    }

    // A crashing thread may already hold the lock; blocking would hang instead of exiting.
    #[cfg(target_os = "windows")]
    fn try_write(&self, message: &str) {
        if let Ok(mut file) = self.file.try_lock() {
            write_line(&mut file, message);
        }
    }
}

fn create_private_directory(directory: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(directory)
}

/// Candidate log directories, most preferred first.
fn log_directories(var: impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let absolute = |name: &str| {
        var(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    let bases = if cfg!(target_os = "windows") {
        // Preserve the Windows data directory, with its per-user temp directory as fallback.
        vec![absolute("LOCALAPPDATA"), Some(std::env::temp_dir())]
    } else if cfg!(target_os = "macos") {
        vec![Some(std::env::temp_dir())]
    } else {
        // /tmp is shared by every user, so another account could plant symlinks there.
        vec![
            absolute("XDG_STATE_HOME"),
            absolute("HOME").map(|home| home.join(".local").join("state")),
            absolute("XDG_RUNTIME_DIR"),
        ]
    };
    bases
        .into_iter()
        .flatten()
        .map(|base| base.join("xmljson-viewer").join("logs"))
        .collect()
}

fn write_line(file: &mut File, message: &str) {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    // Append the complete line in one write so other windows cannot split its PID.
    let line = format!(
        "[{}] [pid {}] {message}\n",
        timestamp.as_secs_f64(),
        std::process::id()
    );
    let _ = file.write_all(line.as_bytes());
    let _ = file.flush();
}

#[cfg(target_os = "windows")]
unsafe extern "system" fn unhandled_exception_filter(
    info: *const windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS,
) -> i32 {
    use windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_CONTINUE_SEARCH;

    if !info.is_null() {
        let record_ptr = unsafe { (*info).ExceptionRecord };
        if !record_ptr.is_null() {
            let code = unsafe { (*record_ptr).ExceptionCode as u32 };
            let address = unsafe { (*record_ptr).ExceptionAddress as usize };
            let label = match code {
                0xC000_0005 => "STATUS_ACCESS_VIOLATION",
                0xC000_001D => "STATUS_ILLEGAL_INSTRUCTION",
                0xC000_00FD => "STATUS_STACK_OVERFLOW",
                0xC000_0409 => "STATUS_STACK_BUFFER_OVERRUN",
                0x8000_0003 => "STATUS_BREAKPOINT",
                _ => "UNKNOWN_EXCEPTION",
            };
            record_without_blocking(&format!(
                "FATAL: Unhandled Windows exception 0x{code:08X} ({label}) at 0x{address:016X}"
            ));
        } else {
            record_without_blocking("FATAL: Unhandled Windows exception (no exception record)");
        }
    } else {
        record_without_blocking("FATAL: Unhandled Windows exception (null pointers)");
    }
    EXCEPTION_CONTINUE_SEARCH
}

#[cfg(target_os = "windows")]
fn record_without_blocking(message: &str) {
    if let Some(log) = LOG.get() {
        log.try_write(message);
    }
}

#[cfg(target_os = "windows")]
fn install_native_crash_handler() {
    use windows_sys::Win32::System::Diagnostics::Debug::SetUnhandledExceptionFilter;
    unsafe {
        SetUnhandledExceptionFilter(Some(unhandled_exception_filter));
    }
}

pub fn initialize() {
    let mut created = Err(io::Error::new(
        io::ErrorKind::NotFound,
        "no private log directory is available",
    ));
    for directory in log_directories(|name| std::env::var_os(name)) {
        created = StartupLog::create(&directory);
        if created.is_ok() {
            break;
        }
    }
    match created {
        Ok(log) => {
            let _ = LOG.set(log);
        }
        Err(error) => eprintln!("Could not create startup log: {error}"),
    }
    if log::set_logger(&LOGGER).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
    #[cfg(target_os = "windows")]
    install_native_crash_handler();
    std::panic::set_hook(Box::new(|info| {
        let message = format!("Unexpected panic: {info}");
        record(&format!(
            "{message}\nBacktrace:\n{}",
            std::backtrace::Backtrace::force_capture()
        ));
        show_error(&message);
    }));
    record(&format!(
        "Starting XML/JSON Viewer {} on {}/{}; pid={}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::process::id()
    ));
}

// Only the owner may interpret or change the crash marker. The OS releases the
// lock even on a native driver crash, leaving the interrupted attempt on disk.
pub struct GraphicsStartup<'a> {
    log: &'a StartupLog,
    _lock: File,
    failed: Vec<String>,
}

pub fn graphics_startup() -> Option<GraphicsStartup<'static>> {
    GraphicsStartup::acquire(LOG.get()?)
        .inspect_err(|e| record(&format!("Cannot track graphics startup: {e}")))
        .ok()
}

impl<'a> GraphicsStartup<'a> {
    fn acquire(log: &'a StartupLog) -> io::Result<Self> {
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(log.directory.join("graphics-init.lock"))?;
        lock.lock()?;
        let mut startup = Self {
            log,
            _lock: lock,
            failed: Vec::new(),
        };
        // A legacy backend name (especially wgpu-software) is not evidence of a crash.
        if let Some(saved) = startup.read(log.remembered_renderer_path()) {
            startup.failed = saved
                .lines()
                .filter_map(|line| line.strip_prefix("skip:").map(str::to_owned))
                .collect();
        }
        if let Some(previous) = startup.read(log.pending_marker_path()) {
            log.write(&format!(
                "Previous launch did not finish graphics initialization ({previous})"
            ));
            if !startup.failed.contains(&previous) {
                startup.failed.push(previous);
                // Save before trying the next driver: that one could also crash natively.
                startup.save("auto");
            }
        }
        Ok(startup)
    }

    fn read(&self, path: PathBuf) -> Option<String> {
        match fs::read_to_string(&path) {
            Ok(value) => Some(value.trim().to_owned()).filter(|s| !s.is_empty()),
            Err(e) => {
                if e.kind() != io::ErrorKind::NotFound {
                    self.log
                        .write(&format!("Cannot read {}: {e}", path.display()));
                }
                None
            }
        }
    }

    pub fn failed_renderers(&self) -> &[String] {
        &self.failed
    }

    pub fn start(&self, attempt: &str) {
        if let Err(e) = fs::write(self.log.pending_marker_path(), attempt) {
            self.log
                .write(&format!("Cannot mark graphics startup: {e}"));
        }
    }

    pub fn succeeded(&mut self, attempt: &str, automatic: bool) {
        let count = self.failed.len();
        self.failed.retain(|id| id != attempt);
        if automatic || count != self.failed.len() {
            self.save(if automatic && attempt != "wgpu-software" {
                attempt
            } else {
                "auto"
            });
        }
    }

    fn save(&self, renderer: &str) {
        let mut value = renderer.to_owned();
        for failed in &self.failed {
            value.push_str("\nskip:");
            value.push_str(failed);
        }
        if let Err(e) = fs::write(self.log.remembered_renderer_path(), value) {
            self.log
                .write(&format!("Cannot save graphics preference: {e}"));
        }
    }
}

impl Drop for GraphicsStartup<'_> {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_file(self.log.pending_marker_path())
            && e.kind() != io::ErrorKind::NotFound
        {
            self.log
                .write(&format!("Cannot clear graphics marker: {e}"));
        }
    }
}

pub fn record(message: &str) {
    if let Some(log) = LOG.get() {
        log.write(message);
    }
}

pub fn report_error(message: &str) {
    record(&format!("ERROR: {message}"));
    show_error(message);
}

fn show_error(message: &str) {
    eprintln!("{message}");
    let location = match LOG.get() {
        Some(log) => {
            let status = match log_viewer_command(&log.path).spawn() {
                Ok(_) => "The diagnostic log has been opened.".into(),
                Err(error) => {
                    record(&format!("Could not open diagnostic log: {error}"));
                    format!("Could not open the diagnostic log automatically: {error}")
                }
            };
            format!("{status}\n\nDiagnostic log:\n{}", log.path.display())
        }
        None => "The diagnostic log could not be created.".into(),
    };
    rfd::MessageDialog::new()
        .set_title("XML/JSON Viewer - Error")
        .set_description(format!("{message}\n\n{location}"))
        .set_level(rfd::MessageLevel::Error)
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}

fn log_viewer_command(path: &Path) -> std::process::Command {
    #[cfg(target_os = "windows")]
    let program = "notepad.exe";
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let program = "xdg-open";
    let mut command = std::process::Command::new(program);
    command.arg(path);
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graphics_marker_is_exclusive_until_initialization_finishes() {
        let directory =
            std::env::temp_dir().join(format!("viewer-graphics-{}", std::process::id()));
        let log = StartupLog::create(&directory).unwrap();
        fs::write(log.pending_marker_path(), "glow").unwrap();
        let mut startup = GraphicsStartup::acquire(&log).unwrap();
        assert_eq!(startup.failed_renderers(), ["glow"]);
        startup.start("wgpu-dx12");
        let other = File::open(directory.join("graphics-init.lock")).unwrap();
        assert!(matches!(
            other.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        drop(other);
        startup.succeeded("wgpu-dx12", true);
        drop(startup);
        assert!(!log.pending_marker_path().exists());
        let second = GraphicsStartup::acquire(&log).unwrap();
        assert_eq!(second.failed_renderers(), ["glow"]);
        drop(second);
        drop(log);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn software_fallback_does_not_require_log_history_to_retry_the_gpu() {
        let directory = std::env::temp_dir().join(format!("viewer-legacy-{}", std::process::id()));
        let log = StartupLog::create(&directory).unwrap();
        fs::write(log.remembered_renderer_path(), "wgpu-software").unwrap();
        let mut startup = GraphicsStartup::acquire(&log).unwrap();
        assert!(startup.failed_renderers().is_empty());
        startup.succeeded("wgpu-software", true);
        drop(startup);
        let second = GraphicsStartup::acquire(&log).unwrap();
        assert!(second.failed_renderers().is_empty());
        assert_ne!(
            fs::read_to_string(log.remembered_renderer_path()).unwrap(),
            "wgpu-software"
        );
        drop(second);
        drop(log);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn successive_driver_crashes_are_remembered_until_a_successful_retry() {
        let directory = std::env::temp_dir().join(format!("viewer-crashes-{}", std::process::id()));
        let log = StartupLog::create(&directory).unwrap();
        fs::write(log.pending_marker_path(), "wgpu-dx12").unwrap();
        drop(GraphicsStartup::acquire(&log).unwrap());
        fs::write(log.pending_marker_path(), "glow").unwrap();
        let mut fallback = GraphicsStartup::acquire(&log).unwrap();
        fallback.succeeded("wgpu-software", true);
        drop(fallback);
        let mut retry = GraphicsStartup::acquire(&log).unwrap();
        assert_eq!(retry.failed_renderers(), ["wgpu-dx12", "glow"]);
        retry.succeeded("wgpu-dx12", false);
        drop(retry);
        let recovered = GraphicsStartup::acquire(&log).unwrap();
        assert_eq!(recovered.failed_renderers(), ["glow"]);
        drop(recovered);
        drop(log);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn startup_log_keeps_entries_from_every_process_and_rotates_when_large() {
        let directory = std::env::temp_dir().join(format!(
            "xmljson-viewer-diagnostics-test-{}",
            std::process::id()
        ));
        let first = StartupLog::create(&directory).unwrap();
        first.write("Starting viewer");
        first.write("ERROR: Could not start listener");
        let text = fs::read_to_string(&first.path).unwrap();
        assert!(text.contains("Starting viewer"));
        assert!(text.contains(&format!("[pid {}]", std::process::id())));
        let second = StartupLog::create(&directory).unwrap();
        assert_eq!(first.path, second.path);
        assert_eq!(second.path.file_name().unwrap(), "startup.log");
        second.write("New launch");
        first.write("Existing instance still running");
        let text = fs::read_to_string(&second.path).unwrap();
        assert!(text.contains("Could not start listener"));
        assert!(text.contains("New launch"));
        assert!(text.contains("Existing instance still running"));
        assert!(!text.contains('\0'));
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);
        drop(first);
        drop(second);
        fs::write(
            directory.join("startup.log"),
            vec![b'x'; MAX_LOG_BYTES as usize + 1],
        )
        .unwrap();
        let rotated = StartupLog::create(&directory).unwrap();
        rotated.write("After rotation");
        let text = fs::read_to_string(&rotated.path).unwrap();
        assert!(text.contains("After rotation"));
        assert!(!text.contains("xxx"));
        assert!(directory.join("startup.old.log").exists());
        drop(rotated);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn startup_log_returns_error_for_unwritable_location() {
        let directory = std::env::temp_dir().join(format!(
            "xmljson-viewer-diagnostics-invalid-test-{}",
            std::process::id()
        ));
        let log = StartupLog::create(&directory).unwrap();
        assert!(StartupLog::create(&log.path.join("logs")).is_err());
        drop(log);
        fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    #[test]
    fn linux_logs_never_fall_back_to_the_shared_temporary_directory() {
        fn lookup(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
            let vars: Vec<(String, OsString)> = vars
                .iter()
                .map(|(name, value)| (name.to_string(), OsString::from(value)))
                .collect();
            move |name| {
                vars.iter()
                    .find(|(key, _)| key == name)
                    .map(|(_, value)| value.clone())
            }
        }
        assert_eq!(
            log_directories(lookup(&[
                ("HOME", "/home/ana"),
                ("XDG_RUNTIME_DIR", "/run/user/1000"),
            ])),
            [
                PathBuf::from("/home/ana/.local/state/xmljson-viewer/logs"),
                PathBuf::from("/run/user/1000/xmljson-viewer/logs"),
            ]
        );
        assert_eq!(
            log_directories(lookup(&[
                ("XDG_STATE_HOME", "/state"),
                ("HOME", "/home/ana")
            ]))[0],
            PathBuf::from("/state/xmljson-viewer/logs")
        );
        assert!(log_directories(lookup(&[("XDG_STATE_HOME", "relative")])).is_empty());
        assert!(log_directories(lookup(&[])).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn log_directory_is_private_to_the_user() {
        use std::os::unix::fs::PermissionsExt;
        let directory = std::env::temp_dir().join(format!(
            "xmljson-viewer-diagnostics-private-test-{}",
            std::process::id()
        ));
        let log = StartupLog::create(&directory.join("logs")).unwrap();
        let mode = fs::metadata(&log.directory).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        drop(log);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn log_viewer_receives_path_as_one_literal_argument() {
        let path = Path::new("diagnostic logs/startup.log");
        let command = log_viewer_command(path);
        assert_eq!(command.get_args().collect::<Vec<_>>(), [path.as_os_str()]);
        #[cfg(target_os = "windows")]
        assert_eq!(command.get_program(), "notepad.exe");
    }
}
