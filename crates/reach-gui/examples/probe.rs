//! A window that is never shipped. It writes down when the system lets it draw,
//! and what it runs when it ends, so that the design rests on what was seen:
//! `probe <file> [mode]`, where the file gets one line for each thing that happens.
//!
//! These stay until they are closed: no mode; `cover` (maximised, to put over
//! another); `away` (minimises itself after 3 s and stays so until someone brings
//! it back).
//!
//! These close after 15 s: `minimise` (minimises itself after 3 s, and after 9 s
//! asks to be restored and raised); `raise` (after 6 s asks for the same without
//! minimising itself); `attention` (after 6 s asks for attention only); `copy`
//! (after 2 s puts `probe-was-here` on the clipboard, in place of what was there).
//!
//! These end badly, in `ui`: `panic` and `hang` (after 2 s); `panic-late` (after
//! 10 s, which leaves time to begin resizing the window).

use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use eframe::egui;

/// The system calls without a safe form, and what differs between the systems.
#[allow(unsafe_code)]
mod platform {
    extern "C" fn at_exit() {
        super::log("atexit");
    }

    pub fn log_at_exit() {
        // SAFETY: `at_exit` has the signature `atexit` asks for, lives as long as
        // the program and does not unwind: `log` returns on every error.
        if unsafe { libc::atexit(at_exit) } != 0 {
            super::log("atexit could not be registered");
        }
    }

    /// What the system gave the window to draw with.
    #[cfg(not(windows))]
    pub fn renderer(cc: &eframe::CreationContext<'_>) -> Option<String> {
        use eframe::glow::{self, HasContext as _};
        let gl = cc.gl.as_ref()?;
        // SAFETY: `eframe` hands out the context while it is current on this
        // thread, and both names are ones that OpenGL 2.0 knows.
        Some(unsafe {
            format!(
                "OpenGL {} / {}",
                gl.get_parameter_string(glow::RENDERER),
                gl.get_parameter_string(glow::VERSION)
            )
        })
    }

    /// What the system gave the window to draw with.
    #[cfg(windows)]
    pub fn renderer(cc: &eframe::CreationContext<'_>) -> Option<String> {
        let info = cc.wgpu_render_state.as_ref()?.adapter.get_info();
        Some(format!(
            "{:?} {} ({:?})",
            info.backend, info.name, info.device_type
        ))
    }

    /// `eframe::App::on_exit`, which has another signature with each renderer.
    #[cfg(not(windows))]
    macro_rules! on_exit {
        ($body:expr) => {
            fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
                $body
            }
        };
    }
    #[cfg(windows)]
    macro_rules! on_exit {
        ($body:expr) => {
            fn on_exit(&mut self) {
                $body
            }
        };
    }
    pub(crate) use on_exit;
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Stay,
    Cover,
    Away,
    Minimise,
    Raise,
    Attention,
    Copy,
    Panic,
    PanicLate,
    Hang,
}

static LOG: OnceLock<(PathBuf, Instant)> = OnceLock::new();

/// Adds a line. Errors have nowhere to go: this also runs while the process ends.
fn log(line: &str) {
    if let Some((path, start)) = LOG.get()
        && let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path)
    {
        // One write for the whole line: two threads log.
        let line = format!("{:7.2} {line}\n", start.elapsed().as_secs_f32());
        let _ = file.write_all(line.as_bytes());
    }
}

struct Probe {
    mode: Mode,
    start: Instant,
    done: [bool; 2],
}

impl Probe {
    /// Whether step `step` is due after `seconds`; true once.
    fn due(&mut self, step: usize, seconds: u64) -> bool {
        match self.done.get_mut(step) {
            Some(done) if !*done && self.start.elapsed() >= Duration::from_secs(seconds) => {
                *done = true;
                true
            }
            _ => false,
        }
    }

    fn log_viewport(called: &str, ctx: &egui::Context) {
        ctx.input(|input| {
            let v = input.viewport();
            log(&format!(
                "{called} minimized={:?} focused={:?} occluded={:?} close={}",
                v.minimized,
                v.focused,
                v.occluded,
                v.close_requested()
            ));
        });
    }
}

impl eframe::App for Probe {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        Self::log_viewport("logic", ctx);
        let command = |command| ctx.send_viewport_cmd(command);
        let mode = self.mode;
        match mode {
            Mode::Away | Mode::Minimise if self.due(0, 3) => {
                log("asks: Minimized(true)");
                command(egui::ViewportCommand::Minimized(true));
            }
            Mode::Minimise if self.start.elapsed() < Duration::from_secs(9) => {}
            Mode::Minimise | Mode::Raise if self.due(1, 6) => {
                log("asks: Visible(true), Minimized(false), Focus");
                command(egui::ViewportCommand::Visible(true));
                command(egui::ViewportCommand::Minimized(false));
                command(egui::ViewportCommand::Focus);
            }
            Mode::Attention if self.due(0, 6) => {
                log("asks: RequestUserAttention(Critical)");
                command(egui::ViewportCommand::RequestUserAttention(
                    egui::UserAttentionType::Critical,
                ));
            }
            Mode::Copy if self.due(0, 2) => {
                log("copies");
                ctx.copy_text("probe-was-here".to_owned());
            }
            _ => {}
        }
        let stays = matches!(
            self.mode,
            Mode::Stay | Mode::Cover | Mode::Away | Mode::Hang
        );
        if !stays && self.start.elapsed() >= Duration::from_secs(15) {
            command(egui::ViewportCommand::Close);
        }
    }

    #[allow(clippy::panic)] // What the panic does to the process is the question.
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        Self::log_viewport("ui", ui.ctx());
        ui.heading("reachshell probe");
        ui.label("This window records when it is drawn. It is not part of the app.");
        if self.start.elapsed() < Duration::from_secs(2) {
            return;
        }
        match self.mode {
            Mode::Panic => panic!("probe panics as asked"),
            Mode::PanicLate if self.start.elapsed() >= Duration::from_secs(10) => {
                panic!("probe panics as asked")
            }
            Mode::Hang => {
                log("hangs");
                loop {
                    std::thread::park();
                }
            }
            _ => {}
        }
    }

    platform::on_exit!(log("on_exit"));
}

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let mode = args.next().map(PathBuf::from).and_then(|path| {
        let mode = match args.next().as_deref().map(|mode| mode.to_str()) {
            None => Mode::Stay,
            Some(Some("cover")) => Mode::Cover,
            Some(Some("away")) => Mode::Away,
            Some(Some("minimise")) => Mode::Minimise,
            Some(Some("raise")) => Mode::Raise,
            Some(Some("attention")) => Mode::Attention,
            Some(Some("copy")) => Mode::Copy,
            Some(Some("panic")) => Mode::Panic,
            Some(Some("panic-late")) => Mode::PanicLate,
            Some(Some("hang")) => Mode::Hang,
            Some(_) => return None,
        };
        LOG.set((path, Instant::now())).ok().map(|()| mode)
    });
    let Some(mode) = mode else {
        eprintln!(
            "usage: probe <file> [cover|away|minimise|raise|attention|copy|panic|panic-late|hang]"
        );
        return ExitCode::from(2);
    };
    log("start");
    platform::log_at_exit();
    let earlier = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log(&format!("panic hook: {info}").replace('\n', " "));
        earlier(info);
    }));

    let size = if mode == Mode::Cover {
        [1000.0, 800.0]
    } else {
        [420.0, 160.0]
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("reachshell probe")
            .with_inner_size(size)
            .with_maximized(mode == Mode::Cover),
        ..Default::default()
    };
    let result = eframe::run_native(
        "reachshell-probe",
        options,
        Box::new(move |cc| {
            log(&format!("renderer: {:?}", platform::renderer(cc)));
            // As the driver of the app will: a thread of its own that asks for a
            // frame once a second, whatever the window thread is doing.
            let ctx = cc.egui_ctx.clone();
            std::thread::spawn(move || {
                loop {
                    std::thread::sleep(Duration::from_secs(1));
                    log("tick");
                    ctx.request_repaint();
                }
            });
            Ok(Box::new(Probe {
                mode,
                start: Instant::now(),
                done: [false; 2],
            }))
        }),
    );
    match result {
        Ok(()) => {
            log("run_native returned");
            ExitCode::SUCCESS
        }
        Err(error) => {
            log(&format!("run_native failed: {error}"));
            ExitCode::from(2)
        }
    }
}
