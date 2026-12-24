//! The unprivileged user interface. It never touches a drive itself.

mod raster;
mod theme;
mod window;

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, OnceLock};

use egui::{
    self, Align, Color32, ColorImage, ComboBox, Frame, IconData, Key, Layout, Margin, Modal,
    RichText, ScrollArea, TextEdit, TextureHandle, TextureOptions, Ui, ViewportCommand, vec2,
};

use crate::device::{Device, preselect};
use crate::elevate::{self, Access, Failure};
use crate::net::Client;
use crate::release::{Asset, MODELS, resolve};
use crate::worker::{self, Job, Report, Update, duration};
use crate::{APP_NAME, Result, VERSION, human_size, platform};
use theme::{BG, CYAN, DANGER, FAINT, INK, Kind, LABEL, LOG_BG, LOG_TEXT, MUTED};

const SPRITE: &[u8] = include_bytes!("../../../docs/banana-sprite.png");
const ICON: &[u8] = include_bytes!("../../../docs/banana.png");

pub fn run() -> ExitCode {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(APP_NAME)
        .with_app_id("bananalinux-flasher")
        .with_inner_size(theme::WINDOW)
        .with_min_inner_size(theme::MIN_WINDOW)
        .with_clamp_size_to_monitor_size(true);
    let icon = decode(ICON);
    viewport = viewport.with_icon(IconData {
        width: icon.width() as u32,
        height: icon.height() as u32,
        rgba: icon.pixels().iter().flat_map(|p| p.to_srgba_unmultiplied()).collect(),
    });
    let result = window::run(viewport, |ctx| {
        let mut app = App::new(ctx);
        app.begin();
        app
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            fatal(&format!("The window could not be opened: {err}"));
            ExitCode::FAILURE
        }
    }
}

/// Decodes one of the embedded images, which are all 8-bit RGBA.
fn decode(png: &[u8]) -> ColorImage {
    let mut reader = png::Decoder::new(std::io::Cursor::new(png)).read_info().unwrap();
    let mut rgba = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut rgba).unwrap();
    ColorImage::from_rgba_unmultiplied([info.width as usize, info.height as usize], &rgba)
}

#[cfg(not(windows))]
fn fatal(text: &str) {
    eprintln!("{APP_NAME}: {text}");
}

/// Windows shows no console for this program.
#[cfg(windows)]
fn fatal(text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    let (text, title) = (platform::wide(text), platform::wide(APP_NAME));
    // SAFETY: both strings are NUL-terminated and outlive the call.
    unsafe {
        MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR)
    };
}

/// Results of background threads.
enum Message {
    Devices(Result<Vec<Device>>),
    Release(usize, Result<Asset>),
    Access(Result<Access>),
    Worker(Update),
}

#[derive(Clone, PartialEq)]
enum Release {
    Unknown,
    Checking,
    Ready(Asset),
    Failed(String),
}

/// What the user confirmed; the worker flashes exactly this.
#[derive(Clone)]
struct Plan {
    model: usize,
    asset: Asset,
    device: Device,
    keep_image: bool,
}

enum Dialog {
    Notice { title: &'static str, text: String, error: bool },
    Confirm(Plan),
    Password { plan: Plan, rejected: bool, text: String },
    Quit,
}

enum State {
    Idle,
    /// Waiting for `sudo` to accept or reject.
    Elevating(Plan),
    Flashing {
        plan: Plan,
        cancel: Arc<AtomicBool>,
    },
}

struct App {
    ctx: egui::Context,
    inbox: Receiver<Message>,
    send: Arc<dyn Fn(Message) + Send + Sync>,
    client: Arc<OnceLock<Arc<Client>>>,
    sprite: TextureHandle,
    window_sized: bool,

    model: usize,
    releases: [Release; MODELS.len()],
    devices: Vec<Device>,
    selected: Option<Device>,
    scanning: bool,
    keep_image: bool,

    state: State,
    dialog: Option<Dialog>,
    status: String,
    fraction: f32,
    detail: String,
    done: bool,
    /// Close as soon as the cancelled job has cleaned up.
    closing: bool,
    log: String,
}

fn label(device: &Device) -> String {
    let model = if device.model.is_empty() { "Unknown drive" } else { &device.model };
    let mark = if device.protected.is_some() { "  [SYSTEM / MOUNTED]" } else { "" };
    format!("{}  —  {}  ({model}){mark}", device.path, human_size(device.size))
}

impl App {
    fn new(ctx: &egui::Context) -> Self {
        theme::install(ctx);
        let (sender, inbox) = channel();
        let repaint = ctx.clone();
        let sprite = ctx.load_texture("sprite", decode(SPRITE), TextureOptions::NEAREST);
        Self {
            ctx: ctx.clone(),
            inbox,
            send: Arc::new(move |message| {
                // Fails only while the window is being torn down.
                let _ = sender.send(message);
                repaint.request_repaint();
            }),
            client: Arc::default(),
            sprite,
            window_sized: false,
            model: 0,
            releases: [const { Release::Unknown }; MODELS.len()],
            devices: Vec::new(),
            selected: None,
            scanning: false,
            keep_image: false,
            state: State::Idle,
            dialog: None,
            status: "Ready.".into(),
            fraction: 0.0,
            detail: String::new(),
            done: false,
            closing: false,
            log: String::new(),
        }
    }

    fn begin(&mut self) {
        self.refresh_devices();
        self.log(if platform::is_elevated() {
            "Elevated privileges detected."
        } else if cfg!(windows) {
            "Running as a standard user. Administrator rights (UAC) are requested only when the \
             card is written."
        } else {
            "Not running as root; you will be asked for your sudo password when you start a flash."
        });
        self.query_release();
    }

    fn log(&mut self, line: impl AsRef<str>) {
        if !self.log.is_empty() {
            self.log.push('\n');
        }
        self.log.push_str(line.as_ref());
    }

    fn notice(&mut self, title: &'static str, text: impl Into<String>, error: bool) {
        self.dialog = Some(Dialog::Notice { title, text: text.into(), error });
    }

    fn idle(&self) -> bool {
        matches!(self.state, State::Idle)
    }

    fn refresh_devices(&mut self) {
        self.scanning = true;
        self.status = "Scanning drives ...".into();
        let send = self.send.clone();
        std::thread::spawn(move || send(Message::Devices(platform::list_devices())));
    }

    fn query_release(&mut self) {
        let index = self.model;
        if !matches!(self.releases[index], Release::Unknown | Release::Failed(_)) {
            return;
        }
        self.releases[index] = Release::Checking;
        let (send, client) = (self.send.clone(), self.client.clone());
        std::thread::spawn(move || {
            let client = client.get_or_init(|| Arc::new(Client::new()));
            send(Message::Release(index, resolve(&MODELS[index], &|url| client.text(url))));
        });
    }

    fn handle(&mut self, message: Message) {
        match message {
            Message::Devices(result) => self.on_devices(result),
            Message::Release(index, result) => {
                let model = &MODELS[index];
                self.releases[index] = match result {
                    Ok(asset) => {
                        self.log(format!(
                            "Latest release {} ({}): {} ({})",
                            asset.tag,
                            model.repo,
                            model.asset,
                            human_size(asset.size)
                        ));
                        Release::Ready(asset)
                    }
                    Err(err) => {
                        self.log(format!("Could not use the release of {}: {err}", model.asset));
                        Release::Failed(err.to_string())
                    }
                };
            }
            Message::Access(result) => self.on_access(result),
            Message::Worker(Update::Log(line)) => self.log(line),
            Message::Worker(Update::Status(status)) => {
                if !self.cancelling() {
                    self.status = status.into();
                }
            }
            Message::Worker(Update::Progress { fraction, detail }) => {
                self.fraction = fraction;
                self.detail = detail;
            }
            Message::Worker(Update::Finished(result)) => self.on_finished(result),
        }
    }

    fn on_devices(&mut self, result: Result<Vec<Device>>) {
        self.scanning = false;
        self.devices = result.unwrap_or_else(|err| {
            self.log(format!("Failed to list the drives: {err}"));
            Vec::new()
        });
        // The selected drive is the one that gets erased: keep it only if it
        // is unchanged, and never guess between several.
        if !self.selected.as_ref().is_some_and(|d| self.devices.contains(d)) {
            self.selected = preselect(&self.devices).map(|i| self.devices[i].clone());
            let cards =
                self.devices.iter().filter(|d| d.removable && d.protected.is_none()).count();
            match cards {
                0 => self.log(
                    "No removable drive detected. Insert your microSD card and press Refresh.",
                ),
                1 => {}
                _ => self.log(
                    "Several removable drives detected. Select your microSD card from the list.",
                ),
            }
        }
        self.log(format!("Detected {} physical drive(s).", self.devices.len()));
        if self.idle() {
            self.status = "Ready.".into();
        }
    }

    /// Checks the selection and asks for confirmation.
    fn request_flash(&mut self) {
        if !self.idle() || self.scanning {
            return;
        }
        let Some(device) = self.selected.clone() else {
            return self.notice(
                "No drive selected",
                "Please insert a microSD card, press Refresh, and select it from the list.",
                true,
            );
        };
        if let Some(reason) = &device.protected {
            let text = format!(
                "{} cannot be flashed: {reason}.\n\nIt may hold your operating system or files \
                 that are in use. Please pick a different drive.",
                device.path
            );
            return self.notice("Refusing to flash this drive", text, true);
        }
        let asset = match &self.releases[self.model] {
            Release::Ready(asset) => asset.clone(),
            other => {
                let reason = match other {
                    Release::Failed(reason) => reason.as_str(),
                    _ => "GitHub has not answered yet.",
                };
                let text = format!(
                    "The latest release of '{}' is not available. Trying again now; please wait \
                     a moment and then retry.\n\n{reason}",
                    MODELS[self.model].asset
                );
                self.query_release();
                return self.notice("Release not available yet", text, true);
            }
        };
        self.dialog = Some(Dialog::Confirm(Plan {
            model: self.model,
            asset,
            device,
            keep_image: self.keep_image,
        }));
    }

    fn confirmed(&mut self, plan: Plan) {
        self.done = false;
        self.fraction = 0.0;
        self.detail.clear();
        if elevate::START_FIRST {
            self.elevate(plan, None);
        } else {
            self.flash(plan, None);
        }
    }

    fn elevate(&mut self, plan: Plan, password: Option<String>) {
        self.state = State::Elevating(plan);
        self.status = "Validating privileges ...".into();
        let send = self.send.clone();
        std::thread::spawn(move || send(Message::Access(elevate::start(password.as_deref()))));
    }

    fn on_access(&mut self, result: Result<Access>) {
        let State::Elevating(plan) = std::mem::replace(&mut self.state, State::Idle) else {
            return;
        };
        self.status = "Ready.".into();
        let rejected = match result {
            Ok(Access::Granted(helper)) => return self.flash(plan, Some(helper)),
            Ok(Access::PasswordNeeded) => false,
            Ok(Access::PasswordRejected) => true,
            Err(err) => return self.notice("Authentication failed", err.to_string(), true),
        };
        self.dialog = Some(Dialog::Password { plan, rejected, text: String::new() });
    }

    fn flash(&mut self, plan: Plan, helper: Option<elevate::Helper>) {
        let model = &MODELS[plan.model];
        self.log("—".repeat(60));
        self.log(format!("Selected handheld : {} ({})", model.name, model.repo));
        self.log(format!("Selected drive    : {}", label(&plan.device)));
        self.log(format!("Release           : {}", plan.asset.tag));
        let cancel = Arc::new(AtomicBool::new(false));
        let job = Job {
            model,
            asset: plan.asset.clone(),
            device: plan.device.clone(),
            // The confirmation dialog warned about it.
            allow_fixed: !plan.device.removable,
            keep_image: plan.keep_image,
            helper,
        };
        let client = self.client.get_or_init(|| Arc::new(Client::new())).clone();
        let send = self.send.clone();
        worker::spawn(job, client, cancel.clone(), move |update| send(Message::Worker(update)));
        self.state = State::Flashing { plan, cancel };
    }

    fn cancelling(&self) -> bool {
        matches!(&self.state, State::Flashing { cancel, .. } if cancel.load(Ordering::Relaxed))
    }

    fn cancel(&mut self) {
        if let State::Flashing { cancel, .. } = &self.state
            && !cancel.swap(true, Ordering::Relaxed)
        {
            self.status = "Cancelling ...".into();
            self.log("Cancel requested; stopping after the current block ...");
        }
    }

    fn on_finished(&mut self, result: Result<Report, Failure>) {
        let State::Flashing { plan, .. } = std::mem::replace(&mut self.state, State::Idle) else {
            return;
        };
        // A "quit while flashing" question has become pointless.
        self.dialog = None;
        self.fraction = 0.0;
        self.detail.clear();
        match result {
            Ok(report) => {
                let size = human_size(report.written);
                let time = duration(report.elapsed);
                self.done = true;
                self.fraction = 1.0;
                self.detail = format!("Wrote and verified {size} in {time}");
                self.status = "Finished — you can remove the card.".into();
                self.log(self.detail.clone());
                let text = format!(
                    "The image was written to the microSD card and verified.\n\n\
                     Handheld: {}\nDrive: {}\nRelease: {}\nWritten: {size}\nTime: {time}\n\n\
                     It is now safe to remove the card and insert it into your device.",
                    MODELS[plan.model].name, plan.device.path, plan.asset.tag,
                );
                self.notice("Flashing complete", text, false);
            }
            Err(failure) if failure.cancelled => {
                self.status = if failure.touched {
                    "Cancelled — the card is incomplete and must be flashed again."
                } else {
                    "Cancelled — the card was not modified."
                }
                .into();
                self.log(self.status.clone());
            }
            Err(failure) => {
                self.status = "Failed.".into();
                self.log(format!("ERROR: {}", failure.message));
                let mut text = failure.message;
                if failure.touched {
                    text += "\n\nThe card is incomplete and must be flashed again before use.";
                }
                self.notice("Flashing failed", text, true);
            }
        }
    }

    // ------------------------------------------------------------ drawing

    /// Sizes the window once the monitor is known.
    fn fit_window(&mut self) {
        if self.window_sized {
            return;
        }
        let (native, monitor) =
            self.ctx.input(|i| (i.viewport().native_pixels_per_point, i.viewport().monitor_size));
        let (Some(native), Some(monitor)) = (native, monitor) else { return };
        self.window_sized = true;
        let current = self.ctx.pixels_per_point();
        let screen = monitor * current;
        let fixed = theme::scale_override(std::env::var("BANANA_UI_SCALE").ok().as_deref());
        let scale = theme::fit_scale(native, screen, fixed);
        let (size, min) = theme::window_size(scale, native, screen);
        self.ctx.set_zoom_factor(scale / native);
        // The new zoom starts with the next frame, these commands run before.
        let zoom = scale / current;
        self.ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(min * zoom));
        self.ctx.send_viewport_cmd(ViewportCommand::InnerSize(size * zoom));
    }

    fn header(&self, ui: &mut Ui) {
        Frame::new().inner_margin(Margin::symmetric(24, 12)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.image((self.sprite.id(), self.sprite.resolution_vec2() * 3.0));
                ui.add_space(16.0);
                ui.vertical(|ui| {
                    ui.add_space(4.0);
                    let title = RichText::new(APP_NAME.to_uppercase()).font(theme::pixel(18.67));
                    ui.label(title.color(INK));
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("Flash Banana DS or Banana Pocket to a microSD card.")
                            .color(MUTED),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                    let version = format!("V{}", VERSION.to_uppercase());
                    ui.label(RichText::new(version).font(theme::pixel(10.67)).color(LABEL));
                });
            });
        });
        theme::chrome_rule(ui);
    }

    fn model_card(&mut self, ui: &mut Ui) {
        let idle = self.idle();
        let mut chosen = self.model;
        theme::card(ui, 1, "Choose your handheld", |ui| {
            for (index, model) in MODELS.iter().enumerate() {
                if theme::choice(ui, index == chosen, model.name, idle) {
                    chosen = index;
                }
            }
            let asset = MODELS[chosen].asset;
            let text = match &self.releases[chosen] {
                Release::Ready(found) => {
                    let size = human_size(found.size);
                    format!("Asset: {asset}   ·   release {}   ·   {size}", found.tag)
                }
                Release::Failed(_) => format!("Asset: {asset}   ·   not available, see the log"),
                Release::Unknown | Release::Checking => {
                    format!("Asset: {asset}   ·   checking GitHub ...")
                }
            };
            ui.add_space(8.0);
            ui.label(theme::small(text, MUTED));
        });
        if chosen != self.model {
            self.model = chosen;
            self.query_release();
        }
    }

    fn drive_card(&mut self, ui: &mut Ui) {
        let enabled = self.idle() && !self.scanning;
        theme::card(ui, 2, "Select the target drive", |ui| {
            ui.horizontal(|ui| {
                ui.add_enabled_ui(enabled, |ui| {
                    let current = match &self.selected {
                        Some(device) => RichText::new(label(device)),
                        None => RichText::new("Select a drive ...").color(MUTED),
                    };
                    ComboBox::from_id_salt("drive")
                        .icon(|ui, rect, _, _| theme::arrow(ui, rect))
                        .width((ui.available_width() - 140.0).max(100.0))
                        .selected_text(current)
                        .truncate()
                        .show_ui(ui, |ui| {
                            for device in &self.devices {
                                let selected = self.selected.as_ref() == Some(device);
                                let mut line = ui.selectable_label(selected, label(device));
                                if let Some(reason) = &device.protected {
                                    line = line.on_hover_text(reason);
                                }
                                if line.clicked() {
                                    self.selected = Some(device.clone());
                                }
                            }
                        });
                });
                ui.add_space(10.0);
                if theme::button(ui, "Refresh", Kind::Ghost, enabled).clicked() {
                    self.refresh_devices();
                }
            });
            ui.add_space(6.0);
            ui.label(theme::small(
                "Only physical drives are listed. The system/OS disk is detected and cannot be \
                 flashed.",
                FAINT,
            ));
        });
    }

    fn action_card(&mut self, ui: &mut Ui) {
        theme::card(ui, 3, "Wipe and flash", |ui| {
            ui.label(RichText::new(&self.status).font(theme::strong(17.33)).color(INK));
            ui.add_space(8.0);
            theme::progress(ui, self.fraction, self.done);
            ui.add_space(6.0);
            // A space keeps the line's height while there is nothing to show.
            let detail = if self.detail.is_empty() { " " } else { &self.detail };
            ui.label(theme::small(detail, MUTED));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let start = self.idle() && !self.scanning;
                if theme::button(ui, "Download & Flash", Kind::Main, start).clicked() {
                    self.request_flash();
                }
                ui.add_space(8.0);
                let running = matches!(self.state, State::Flashing { .. }) && !self.cancelling();
                if theme::button(ui, "Cancel", Kind::Ghost, running).clicked() {
                    self.cancel();
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().icon_spacing = 6.0;
                    let text = theme::small("Keep downloaded image", MUTED);
                    ui.add_enabled(self.idle(), egui::Checkbox::new(&mut self.keep_image, text));
                });
            });
        });
    }

    fn log_card(&self, ui: &mut Ui) {
        // The card fills what is left of the window.
        let height = (ui.available_height() - 4.0).max(130.0);
        theme::panel().show(ui, |ui| {
            ui.set_min_size(vec2(ui.available_width(), height - 26.0));
            theme::heading(ui, "Activity log");
            ui.add_space(8.0);
            Frame::new().fill(LOG_BG).inner_margin(Margin::symmetric(12, 10)).show(ui, |ui| {
                let size = ui.available_size();
                ScrollArea::vertical()
                    .id_salt("log")
                    .auto_shrink(false)
                    .max_height(size.y)
                    .min_scrolled_height(40.0)
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        ui.label(RichText::new(&self.log).monospace().color(LOG_TEXT));
                    });
            });
        });
    }

    fn dialogs(&mut self) {
        let Some(dialog) = self.dialog.take() else { return };
        // Each branch puts the dialog back unless it was answered.
        match dialog {
            Dialog::Notice { title, text, error } => {
                let color = if error { DANGER } else { CYAN };
                if ask(&self.ctx, title, color, &text, None, "OK").is_none() {
                    self.dialog = Some(Dialog::Notice { title, text, error });
                }
            }
            Dialog::Confirm(plan) => {
                let text = confirm_text(&plan);
                match ask(
                    &self.ctx,
                    "Confirm destructive write",
                    DANGER,
                    &text,
                    Some("Yes, erase it"),
                    "No",
                ) {
                    Some(true) => self.confirmed(plan),
                    Some(false) => {}
                    None => self.dialog = Some(Dialog::Confirm(plan)),
                }
            }
            Dialog::Quit => {
                let text = "A flash operation is still running. Quitting now can leave the card \
                            incomplete.\n\nQuit anyway?";
                match ask(
                    &self.ctx,
                    "Quit while flashing?",
                    DANGER,
                    text,
                    Some("Quit"),
                    "Keep flashing",
                ) {
                    Some(true) => {
                        self.closing = true;
                        self.cancel();
                        self.status = "Cancelling — cleaning up before exit ...".into();
                    }
                    Some(false) => {}
                    None => self.dialog = Some(Dialog::Quit),
                }
            }
            Dialog::Password { plan, rejected, mut text } => {
                match ask_password(&self.ctx, rejected, &mut text) {
                    Some(true) => self.elevate(plan, Some(text)),
                    Some(false) => {}
                    None => self.dialog = Some(Dialog::Password { plan, rejected, text }),
                }
            }
        }
    }

    fn close_requested(&mut self) {
        // Closing again while cleaning up quits at once; the helper notices
        // that its pipe is gone and stops by itself.
        if matches!(self.state, State::Flashing { .. }) && !self.closing {
            self.ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.dialog = Some(Dialog::Quit);
        }
    }

    fn draw(&mut self, ui: &mut Ui) {
        egui::Panel::top("header")
            .frame(Frame::new().fill(BG))
            .show_separator_line(false)
            .show(ui, |ui| self.header(ui));
        egui::Panel::bottom("footer")
            .frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(24, 8)))
            .show_separator_line(false)
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    theme::warning_sign(ui);
                    ui.add_space(8.0);
                    let text = "Writing to a drive erases everything on it — double-check the \
                                device above. BananaLinux and BananaOS are community projects; \
                                this tool is unaffiliated with Anbernic or Retroid.";
                    ui.add(egui::Label::new(theme::small(text, MUTED)).wrap());
                });
            });
        egui::CentralPanel::default().frame(Frame::new().fill(BG)).show(ui, |ui| {
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                let margin = Margin { left: 24, right: 24, top: 12, bottom: 0 };
                Frame::new().inner_margin(margin).show(ui, |ui| {
                    self.model_card(ui);
                    self.drive_card(ui);
                    self.action_card(ui);
                    self.log_card(ui);
                });
            });
        });
        self.dialogs();
    }
}

impl window::App for App {
    fn frame(&mut self, ui: &mut Ui) {
        self.fit_window();
        while let Ok(message) = self.inbox.try_recv() {
            self.handle(message);
        }
        if ui.input(|i| i.viewport().close_requested()) {
            self.close_requested();
        }
        if self.closing && self.idle() {
            ui.send_viewport_cmd(ViewportCommand::Close);
        }
        self.draw(ui);
    }
}

fn confirm_text(plan: &Plan) -> String {
    let model = &MODELS[plan.model];
    let fixed = if plan.device.removable {
        ""
    } else {
        "This does NOT look like a memory card. It may be an internal drive of this \
         computer.\n\n"
    };
    format!(
        "{fixed}You are about to ERASE and overwrite:\n\n    {}\n\nwith:\n\n    {}\n    release {} \
         from {}\n    SHA-256 {}… (will be verified)\n\nALL data on that drive will be permanently \
         destroyed, including its partition table.\n\nDo you want to continue?",
        plan.device.describe(),
        model.asset,
        plan.asset.tag,
        model.repo,
        &plan.asset.sha256[..16],
    )
}

/// Draws a dialog around `content`. Returns the answer once there is one;
/// Escape and a click outside mean no.
fn modal(
    ctx: &egui::Context,
    title: &str,
    color: Color32,
    content: impl FnOnce(&mut Ui) -> Option<bool>,
) -> Option<bool> {
    let frame = theme::panel().inner_margin(Margin::symmetric(22, 18));
    let response = Modal::new(egui::Id::unique("dialog")).frame(frame).show(ctx, |ui| {
        ui.set_width((ctx.content_rect().width() - 80.0).min(520.0));
        ui.label(RichText::new(title.to_uppercase()).font(theme::pixel(12.5)).color(color));
        ui.add_space(12.0);
        content(ui)
    });
    response.inner.or_else(|| response.should_close().then_some(false))
}

/// `no` has the keyboard focus, so Enter never confirms something destructive.
fn ask(
    ctx: &egui::Context,
    title: &str,
    color: Color32,
    text: &str,
    yes: Option<&str>,
    no: &str,
) -> Option<bool> {
    modal(ctx, title, color, |ui| {
        let height = (ctx.content_rect().height() - 180.0).max(80.0);
        ScrollArea::vertical().max_height(height).show(ui, |ui| ui.label(text));
        ui.add_space(16.0);
        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
            let button = theme::button(ui, no, Kind::Ghost, true);
            if ui.memory(|m| m.focused().is_none()) {
                button.request_focus();
            }
            let mut answer = button.clicked().then_some(false);
            if let Some(yes) = yes {
                ui.add_space(8.0);
                if theme::button(ui, yes, Kind::Main, true).clicked() {
                    answer = Some(true);
                }
            }
            answer
        })
        .inner
    })
}

fn ask_password(ctx: &egui::Context, rejected: bool, text: &mut String) -> Option<bool> {
    modal(ctx, "Elevated rights required", LABEL, |ui| {
        ui.label(
            RichText::new(
                "Writing to a drive needs sudo. Your password is passed to sudo once and is not \
                 stored.",
            )
            .color(MUTED),
        );
        if rejected {
            ui.add_space(8.0);
            ui.label(RichText::new("sudo rejected the password. Please try again.").color(DANGER));
        }
        ui.add_space(12.0);
        let edit = TextEdit::singleline(text)
            .password(true)
            .margin(Margin::symmetric(8, 7))
            .desired_width(f32::INFINITY);
        let edit = ui.add(edit);
        let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        if ui.memory(|m| m.focused().is_none()) && !enter {
            edit.request_focus();
        }
        let mut answer = enter.then_some(true);
        ui.add_space(16.0);
        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
            if theme::button(ui, "Unlock", Kind::Main, true).clicked() {
                answer = Some(true);
            }
            ui.add_space(8.0);
            if theme::button(ui, "Cancel", Kind::Ghost, true).clicked() {
                answer = Some(false);
            }
        });
        answer
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::tests::card;
    use egui::{Event, Modifiers, RawInput, Rect};

    fn app() -> App {
        let mut app = App::new(&egui::Context::default());
        app.releases[0] = Release::Ready(Asset {
            url: String::new(),
            size: 200 << 20,
            tag: "v9".into(),
            sha256: "ab".repeat(32),
        });
        app.on_devices(Ok(vec![card()]));
        app
    }

    /// Draws one frame, with the given keys pressed.
    fn frame(app: &mut App, keys: &[Key]) {
        let events = keys
            .iter()
            .map(|&key| Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            })
            .collect();
        let screen_rect = Some(Rect::from_min_size(Default::default(), theme::WINDOW));
        let input = RawInput { screen_rect, events, focused: true, ..Default::default() };
        let ctx = app.ctx.clone();
        ctx.run_ui(input, |ui| app.draw(ui)).textures_delta.clear();
    }

    fn flashing(app: &mut App) -> Arc<AtomicBool> {
        app.request_flash();
        let Some(Dialog::Confirm(plan)) = app.dialog.take() else { panic!("no confirmation") };
        let cancel = Arc::new(AtomicBool::new(false));
        app.state = State::Flashing { plan, cancel: cancel.clone() };
        cancel
    }

    #[test]
    fn enter_and_escape_do_not_confirm_the_erase() {
        for key in [Key::Enter, Key::Space, Key::Escape] {
            let mut app = app();
            app.request_flash();
            assert!(matches!(app.dialog, Some(Dialog::Confirm(_))));
            frame(&mut app, &[]);
            frame(&mut app, &[]);
            assert!(matches!(app.dialog, Some(Dialog::Confirm(_))));
            frame(&mut app, &[key]);
            assert!(app.dialog.is_none(), "{key:?} did not answer");
            assert!(app.idle(), "{key:?} started the flash");
        }
    }

    #[test]
    fn protected_missing_and_unresolved_targets_are_refused() {
        let mut protected = card();
        protected.protected = Some("it holds the running system".into());
        let mut app = app();
        app.selected = Some(protected);
        app.request_flash();
        assert!(
            matches!(&app.dialog, Some(Dialog::Notice { text, .. }) if text.contains("running system"))
        );

        app.selected = None;
        app.request_flash();
        assert!(matches!(&app.dialog, Some(Dialog::Notice { title: "No drive selected", .. })));

        app.selected = Some(card());
        app.releases[0] = Release::Checking;
        app.request_flash();
        assert!(matches!(
            &app.dialog,
            Some(Dialog::Notice { title: "Release not available yet", .. })
        ));
        assert!(app.idle());
    }

    #[test]
    fn confirmation_warns_about_fixed_drives() {
        let mut app = app();
        let mut fixed = card();
        fixed.removable = false;
        for (device, warned) in [(card(), false), (fixed, true)] {
            app.selected = Some(device);
            app.request_flash();
            let Some(Dialog::Confirm(plan)) = &app.dialog else { panic!("no confirmation") };
            assert_eq!(confirm_text(plan).contains("does NOT look like a memory card"), warned);
        }
    }

    #[test]
    fn a_replaced_card_loses_the_selection() {
        let mut app = app();
        assert_eq!(app.selected, Some(card()));
        let mut other = card();
        other.serial = "another".into();
        app.on_devices(Ok(vec![other.clone(), card()]));
        assert_eq!(app.selected, Some(card()));
        app.on_devices(Ok(vec![other.clone(), {
            let mut c = other;
            c.path += "2";
            c
        }]));
        assert_eq!(app.selected, None);
        app.on_devices(Err(crate::Error::msg("broken")));
        assert!(app.devices.is_empty() && app.log.contains("broken"));
    }

    #[test]
    fn closing_while_flashing_asks_and_then_cancels() {
        let mut app = app();
        let cancel = flashing(&mut app);
        app.close_requested();
        assert!(matches!(app.dialog, Some(Dialog::Quit)));
        frame(&mut app, &[]);
        frame(&mut app, &[Key::Enter]);
        assert!(app.dialog.is_none() && !app.closing && !cancel.load(Ordering::Relaxed));

        app.cancel();
        assert!(cancel.load(Ordering::Relaxed));
        app.handle(Message::Worker(Update::Status("Flashing image ...")));
        assert_eq!(app.status, "Cancelling ...");
        app.handle(Message::Worker(Update::Finished(Err(Failure {
            message: "Cancelled.".into(),
            cancelled: true,
            touched: true,
        }))));
        assert!(app.idle() && app.status.contains("incomplete"));
    }

    #[test]
    fn success_and_failure_are_reported() {
        let mut app = app();
        flashing(&mut app);
        let failure =
            Failure { message: "Read-back differs.".into(), cancelled: false, touched: true };
        app.on_finished(Err(failure));
        assert!(matches!(&app.dialog, Some(Dialog::Notice { text, error: true, .. })
            if text.contains("Read-back differs.") && text.contains("incomplete")));
        assert!(!app.done);
        app.dialog = None;
        flashing(&mut app);
        app.on_finished(Ok(Report {
            written: 1 << 30,
            elapsed: std::time::Duration::from_secs(61),
        }));
        assert!(app.done && app.detail == "Wrote and verified 1.0 GiB in 1m 01s");
    }

    #[test]
    fn rejected_password_is_asked_again_and_escape_gives_up() {
        let mut app = app();
        flashing(&mut app);
        let State::Flashing { plan, .. } = std::mem::replace(&mut app.state, State::Idle) else {
            unreachable!()
        };
        app.state = State::Elevating(plan);
        app.on_access(Ok(Access::PasswordRejected));
        assert!(matches!(app.dialog, Some(Dialog::Password { rejected: true, .. })));
        frame(&mut app, &[]);
        frame(&mut app, &[]);
        assert!(app.dialog.is_some());
        frame(&mut app, &[Key::Escape]);
        assert!(app.dialog.is_none() && app.idle());
    }
}
