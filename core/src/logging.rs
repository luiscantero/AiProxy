//! Console logging, filtered by the `Logging.LogLevel` configuration.

use std::io::IsTerminal;

use log::{Level, LevelFilter, Log, Metadata, Record};

use crate::options::LoggingOptions;

struct ConsoleLogger {
    default: LevelFilter,
    /// Levels for modules, longest name first so the most specific one wins.
    modules: Vec<(String, LevelFilter)>,
    colors: bool,
}

/// Starts logging to the console. Later calls have no effect.
pub fn init(options: &LoggingOptions) {
    let mut default = LevelFilter::Info;
    let mut modules = Vec::new();
    for (name, level) in &options.log_level {
        let level = parse_level(level);
        if name.eq_ignore_ascii_case("Default") {
            default = level;
        } else {
            modules.push((name.clone(), level));
        }
    }
    modules.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));

    let max = modules.iter().map(|(_, level)| *level).fold(default, Ord::max);
    let logger = ConsoleLogger { default, modules, colors: enable_colors() };
    if log::set_boxed_logger(Box::new(logger)).is_ok() {
        log::set_max_level(max);
    }
}

fn parse_level(name: &str) -> LevelFilter {
    match name.to_ascii_lowercase().as_str() {
        "trace" => LevelFilter::Trace,
        "debug" => LevelFilter::Debug,
        "warning" | "warn" => LevelFilter::Warn,
        "error" | "critical" => LevelFilter::Error,
        "none" => LevelFilter::Off,
        _ => LevelFilter::Info,
    }
}

impl Log for ConsoleLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        let target = metadata.target();
        let configured = self.modules.iter().find(|(name, _)| target.starts_with(name.as_str()));
        // Libraries are only interesting when something is wrong, unless asked for by name.
        let fallback = if target.starts_with("aiproxy") { self.default } else { self.default.min(LevelFilter::Warn) };
        metadata.level() <= configured.map_or(fallback, |(_, level)| *level)
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let (name, color) = match record.level() {
            Level::Error => ("fail", 31),
            Level::Warn => ("warn", 33),
            Level::Info => ("info", 32),
            Level::Debug => ("dbug", 90),
            Level::Trace => ("trce", 90),
        };
        if self.colors {
            println!("\x1b[{color}m{name}\x1b[0m: {}", record.args());
        } else {
            println!("{name}: {}", record.args());
        }
    }

    fn flush(&self) {}
}

#[cfg(windows)]
fn enable_colors() -> bool {
    use windows_sys::Win32::System::Console::{
        ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetStdHandle, STD_OUTPUT_HANDLE, SetConsoleMode,
    };
    if !std::io::stdout().is_terminal() {
        return false;
    }
    // SAFETY: plain console calls on this process's own output handle; `mode` outlives the call.
    unsafe {
        let handle = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut mode = 0;
        GetConsoleMode(handle, &mut mode) != 0 && SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
    }
}

#[cfg(not(windows))]
fn enable_colors() -> bool {
    std::io::stdout().is_terminal()
}
