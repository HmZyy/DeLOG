use crate::ui::dialog;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::time::{SystemTime, UNIX_EPOCH};

use delog_stream::{Endpoint, EndpointKind};

use crate::config::settings::{
    LiveConnectionMode, LiveConnectionSettings, NetworkEndpointSettings,
};

#[derive(Debug)]
struct NetworkFields {
    host: String,
    port: String,
}

impl NetworkFields {
    fn from_settings(settings: &NetworkEndpointSettings) -> Self {
        Self {
            host: settings.host.clone(),
            port: settings.port.to_string(),
        }
    }

    fn to_settings(&self, default: NetworkEndpointSettings) -> NetworkEndpointSettings {
        NetworkEndpointSettings {
            host: self.host.trim().to_owned(),
            port: self.port.trim().parse().unwrap_or(default.port),
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, host_label: &str) {
        dialog::field(ui, host_label, |ui| dialog::text_field(ui, &mut self.host));
        dialog::field(ui, "Port", |ui| dialog::text_field(ui, &mut self.port));
    }

    fn socket_addr(&self) -> Result<SocketAddr, String> {
        let ip = self
            .host
            .trim()
            .parse::<IpAddr>()
            .map_err(|_| "address must be an IP literal".to_owned())?;
        let port = self
            .port
            .trim()
            .parse::<u16>()
            .map_err(|_| "port must be 0-65535".to_owned())?;
        Ok(SocketAddr::new(ip, port))
    }
}

#[derive(Debug)]
pub struct ConnectionDialog {
    kind: EndpointKind,
    udp: NetworkFields,
    tcp: NetworkFields,
    serial_path: String,
    baud: String,
    recording_enabled: bool,
    recording_dir: String,
    folder_picker: Option<Receiver<Option<PathBuf>>>,
    error: Option<String>,
}

impl Default for ConnectionDialog {
    fn default() -> Self {
        Self {
            kind: EndpointKind::UdpServer,
            udp: NetworkFields::from_settings(&NetworkEndpointSettings::default_udp()),
            tcp: NetworkFields::from_settings(&NetworkEndpointSettings::default_tcp()),
            serial_path: default_serial_path(),
            baud: "115200".to_owned(),
            recording_enabled: false,
            recording_dir: String::new(),
            folder_picker: None,
            error: None,
        }
    }
}

impl ConnectionDialog {
    pub fn from_settings(settings: &LiveConnectionSettings) -> Self {
        Self {
            kind: endpoint_kind(settings.mode),
            udp: NetworkFields::from_settings(&settings.udp),
            tcp: NetworkFields::from_settings(&settings.tcp),
            serial_path: settings.serial_path.clone(),
            baud: settings.baud.to_string(),
            recording_enabled: settings.recording_enabled,
            recording_dir: settings.recording_dir.clone(),
            folder_picker: None,
            error: None,
        }
    }

    pub fn to_settings(&self) -> LiveConnectionSettings {
        LiveConnectionSettings {
            mode: live_connection_mode(self.kind),
            udp: self.udp.to_settings(NetworkEndpointSettings::default_udp()),
            tcp: self.tcp.to_settings(NetworkEndpointSettings::default_tcp()),
            serial_path: self.serial_path.trim().to_owned(),
            baud: self.baud.trim().parse().unwrap_or(115_200),
            recording_enabled: self.recording_enabled,
            recording_dir: self.recording_dir.trim().to_owned(),
        }
    }

    pub fn ui(&mut self, ctx: &egui::Context, open: &mut bool) -> Option<Endpoint> {
        self.poll_folder_picker();
        if !*open {
            return None;
        }
        let mut out = None;
        let mut close = false;
        egui::Window::new("MAVLink Connection")
            .title_bar(false)
            .frame(dialog::frame(ctx))
            .collapsible(false)
            .default_pos(ctx.content_rect().center())
            .pivot(egui::Align2::CENTER_CENTER)
            .resizable(false)
            .show(ctx, |ui| {
                dialog::fixed_width(ui, dialog::FORM);
                dialog::header(ui, "MAVLink Connection", "");
                dialog::field(ui, "Mode", |ui| {
                    egui::ComboBox::from_id_salt("live_endpoint_kind")
                        .width(ui.available_width())
                        .selected_text(self.kind.label())
                        .show_ui(ui, |ui| {
                            for kind in EndpointKind::ALL {
                                ui.selectable_value(&mut self.kind, kind, kind.label());
                            }
                        });
                });
                match self.kind {
                    EndpointKind::UdpServer => self.udp.ui(ui, "Listen on"),
                    EndpointKind::TcpClient => self.tcp.ui(ui, "Connect to"),
                    EndpointKind::Serial => {
                        dialog::field(ui, "Device", |ui| {
                            dialog::text_field(ui, &mut self.serial_path)
                        });
                        dialog::field(ui, "Baud rate", |ui| dialog::text_field(ui, &mut self.baud));
                    }
                }

                dialog::field(ui, "Recording", |ui| {
                    ui.checkbox(
                        &mut self.recording_enabled,
                        "Save incoming frames to a .tlog",
                    );
                });
                if self.recording_enabled {
                    dialog::field(ui, "Folder", |ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let picking = self.folder_picker.is_some();
                            if ui
                                .add_enabled(!picking, egui::Button::new("Choose Folder..."))
                                .clicked()
                            {
                                self.choose_recording_folder(ui.ctx());
                            }
                            ui.with_layout(
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    let dir = self.recording_dir.trim();
                                    let (text, color) = if dir.is_empty() {
                                        ("No folder selected", dialog::hint_color(ui))
                                    } else {
                                        (dir, dialog::body_color(ui))
                                    };
                                    ui.add(
                                        egui::Label::new(egui::RichText::new(text).color(color))
                                            .truncate(),
                                    )
                                    .on_hover_text(text);
                                },
                            );
                        });
                    });
                }

                if let Some(error) = &self.error {
                    ui.add_space(4.0);
                    dialog::notice(ui, dialog::Tone::Error, error);
                }

                dialog::actions(ui, |ui| {
                    if dialog::primary(ui, true, "Connect").clicked() {
                        match (self.endpoint(), self.recording_path()) {
                            (Ok(endpoint), Ok(_recording)) => {
                                out = Some(endpoint);
                                close = true;
                            }
                            (Err(err), _) | (_, Err(err)) => self.error = Some(err),
                        }
                    }
                    if dialog::secondary(ui, "Cancel").clicked() {
                        close = true;
                    }
                });
            });
        if close || dialog::escape_pressed(ctx) {
            self.error = None;
            *open = false;
        }
        out
    }

    pub fn endpoint(&self) -> Result<Endpoint, String> {
        match self.kind {
            EndpointKind::UdpServer => Ok(Endpoint::UdpServer {
                bind: self.udp.socket_addr()?,
            }),
            EndpointKind::TcpClient => Ok(Endpoint::TcpClient {
                remote: self.tcp.socket_addr()?,
            }),
            EndpointKind::Serial => {
                let baud = self
                    .baud
                    .trim()
                    .parse::<u32>()
                    .map_err(|_| "baud must be a positive integer".to_owned())?;
                Endpoint::serial(self.serial_path.trim(), baud).map_err(|err| err.to_string())
            }
        }
    }

    pub fn recording_path(&self) -> Result<Option<PathBuf>, String> {
        self.recording_path_at(now_unix_us())
    }

    pub fn recording_path_at(&self, unix_us: i64) -> Result<Option<PathBuf>, String> {
        if !self.recording_enabled {
            return Ok(None);
        }
        let dir = self.recording_dir.trim();
        if dir.is_empty() {
            return Err("recording folder is required".to_owned());
        }
        Ok(Some(PathBuf::from(dir).join(recording_filename(unix_us))))
    }

    fn choose_recording_folder(&mut self, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        let start_dir = self.recording_dir.trim().to_owned();
        match std::thread::Builder::new()
            .name("delog-recording-folder".into())
            .spawn(move || {
                let mut dialog = rfd::FileDialog::new().set_title("Choose recording folder");
                if !start_dir.is_empty() {
                    dialog = dialog.set_directory(start_dir);
                }
                let _ = tx.send(dialog.pick_folder());
                ctx.request_repaint();
            }) {
            Ok(_) => self.folder_picker = Some(rx),
            Err(err) => self.error = Some(format!("open folder picker: {err}")),
        }
    }

    fn poll_folder_picker(&mut self) {
        let Some(rx) = self.folder_picker.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(Some(path)) => self.recording_dir = path.display().to_string(),
            Ok(None) | Err(mpsc::TryRecvError::Disconnected) => {}
            Err(mpsc::TryRecvError::Empty) => {
                self.folder_picker = Some(rx);
            }
        }
    }
}

fn endpoint_kind(mode: LiveConnectionMode) -> EndpointKind {
    match mode {
        LiveConnectionMode::UdpServer => EndpointKind::UdpServer,
        LiveConnectionMode::TcpClient => EndpointKind::TcpClient,
        LiveConnectionMode::Serial => EndpointKind::Serial,
    }
}

fn live_connection_mode(kind: EndpointKind) -> LiveConnectionMode {
    match kind {
        EndpointKind::UdpServer => LiveConnectionMode::UdpServer,
        EndpointKind::TcpClient => LiveConnectionMode::TcpClient,
        EndpointKind::Serial => LiveConnectionMode::Serial,
    }
}

fn recording_filename(unix_us: i64) -> String {
    let secs = unix_us.div_euclid(1_000_000);
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let (y, mo, d) = civil_from_days(days);
    format!(
        "delog-live-{y:04}-{mo:02}-{d:02}_{:02}-{:02}-{:02}.tlog",
        sod / 3_600,
        (sod / 60) % 60,
        sod % 60
    )
}

fn now_unix_us() -> i64 {
    let Ok(duration) = SystemTime::now().duration_since(UNIX_EPOCH) else {
        return 0;
    };
    duration.as_micros().min(i64::MAX as u128) as i64
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

fn default_serial_path() -> String {
    #[cfg(windows)]
    {
        "COM3".to_owned()
    }
    #[cfg(not(windows))]
    {
        "/dev/ttyACM0".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    fn dialog(kind: EndpointKind) -> ConnectionDialog {
        ConnectionDialog {
            kind,
            udp: NetworkFields {
                host: "127.0.0.1".to_owned(),
                port: "14550".to_owned(),
            },
            tcp: NetworkFields {
                host: "127.0.0.1".to_owned(),
                port: "5760".to_owned(),
            },
            serial_path: "/dev/ttyUSB0".to_owned(),
            baud: "57600".to_owned(),
            recording_enabled: false,
            recording_dir: String::new(),
            folder_picker: None,
            error: None,
        }
    }

    fn dialog_frame(
        ctx: &egui::Context,
        dialog: &mut ConnectionDialog,
        open: &mut bool,
        events: Vec<egui::Event>,
    ) -> bool {
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let _ = ctx.run_ui(input, |ui| {
            dialog.ui(ui.ctx(), open);
        });
        ctx.memory(|memory| {
            memory
                .areas()
                .visible_layer_ids()
                .iter()
                .any(|layer| layer.id == egui::Id::new("MAVLink Connection"))
        })
    }

    #[test]
    fn a_closed_dialog_is_not_drawn_and_escape_closes_an_open_one() {
        let ctx = egui::Context::default();
        let mut dialog = ConnectionDialog::default();
        let mut open = false;
        assert!(!dialog_frame(&ctx, &mut dialog, &mut open, Vec::new()));

        open = true;
        assert!(dialog_frame(&ctx, &mut dialog, &mut open, Vec::new()));
        let escape = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        dialog_frame(&ctx, &mut dialog, &mut open, vec![escape]);
        assert!(!open);
        dialog_frame(&ctx, &mut dialog, &mut open, Vec::new());
        assert!(!dialog_frame(&ctx, &mut dialog, &mut open, Vec::new()));
    }

    #[test]
    fn builds_network_endpoint_for_each_mode() {
        let addr = |port| SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
        assert_eq!(
            dialog(EndpointKind::UdpServer).endpoint().unwrap(),
            Endpoint::UdpServer { bind: addr(14550) }
        );
        assert_eq!(
            dialog(EndpointKind::TcpClient).endpoint().unwrap(),
            Endpoint::TcpClient { remote: addr(5760) }
        );
    }

    #[test]
    fn builds_serial_endpoint() {
        assert_eq!(
            dialog(EndpointKind::Serial).endpoint().unwrap(),
            Endpoint::Serial {
                path: "/dev/ttyUSB0".to_owned(),
                baud: 57_600
            }
        );
    }

    #[test]
    fn reports_invalid_address_and_baud() {
        let mut d = dialog(EndpointKind::TcpClient);
        d.tcp.host = "localhost".to_owned();
        assert_eq!(d.endpoint().unwrap_err(), "address must be an IP literal");

        let mut d = dialog(EndpointKind::Serial);
        d.baud = "fast".to_owned();
        assert_eq!(d.endpoint().unwrap_err(), "baud must be a positive integer");
    }

    #[test]
    fn restores_endpoint_from_last_live_connection_settings() {
        let settings = crate::config::settings::LiveConnectionSettings {
            mode: crate::config::settings::LiveConnectionMode::TcpClient,
            udp: NetworkEndpointSettings {
                host: "127.0.0.1".to_owned(),
                port: 14600,
            },
            tcp: NetworkEndpointSettings {
                host: "192.168.1.20".to_owned(),
                port: 5760,
            },
            serial_path: "/dev/ttyUSB0".to_owned(),
            baud: 921_600,
            recording_enabled: true,
            recording_dir: "/tmp/logs".to_owned(),
        };

        let dialog = ConnectionDialog::from_settings(&settings);
        assert_eq!(
            dialog.endpoint().unwrap(),
            Endpoint::TcpClient {
                remote: "192.168.1.20:5760".parse().unwrap()
            }
        );
        assert_eq!(dialog.to_settings(), settings);
        assert_eq!(
            dialog.recording_path_at(1_781_369_696_000_000).unwrap(),
            Some(std::path::PathBuf::from(
                "/tmp/logs/delog-live-2026-06-13_16-54-56.tlog"
            ))
        );
    }

    #[test]
    fn each_mode_keeps_its_own_address_and_port() {
        let mut dialog = ConnectionDialog::default();
        dialog.udp.host = "127.0.0.1".to_owned();
        dialog.udp.port = "14600".to_owned();

        dialog.kind = EndpointKind::TcpClient;
        assert_eq!(
            dialog.endpoint().unwrap(),
            Endpoint::TcpClient {
                remote: "127.0.0.1:5760".parse().unwrap()
            }
        );
        dialog.tcp.host = "192.168.1.20".to_owned();
        dialog.tcp.port = "5762".to_owned();

        dialog.kind = EndpointKind::UdpServer;
        let mut restored = ConnectionDialog::from_settings(&dialog.to_settings());
        for dialog in [&mut dialog, &mut restored] {
            assert_eq!(
                dialog.endpoint().unwrap(),
                Endpoint::UdpServer {
                    bind: "127.0.0.1:14600".parse().unwrap()
                }
            );
            dialog.kind = EndpointKind::TcpClient;
            assert_eq!(
                dialog.endpoint().unwrap(),
                Endpoint::TcpClient {
                    remote: "192.168.1.20:5762".parse().unwrap()
                }
            );
        }
    }

    #[test]
    fn an_invalid_port_in_an_inactive_mode_falls_back_to_that_modes_default() {
        let mut dialog = dialog(EndpointKind::Serial);
        dialog.udp.port = "abc".to_owned();
        dialog.tcp.port = String::new();

        assert!(dialog.endpoint().is_ok());
        let settings = dialog.to_settings();
        assert_eq!(settings.udp.port, 14550);
        assert_eq!(settings.tcp.port, 5760);
    }

    #[test]
    fn recording_folder_is_optional_until_recording_is_enabled() {
        let mut dialog = dialog(EndpointKind::UdpServer);
        assert_eq!(dialog.recording_path_at(0).unwrap(), None);

        dialog.recording_enabled = true;
        assert_eq!(
            dialog.recording_path_at(0).unwrap_err(),
            "recording folder is required"
        );

        dialog.recording_dir = "/tmp/logs".to_owned();
        assert_eq!(
            dialog.recording_path_at(0).unwrap(),
            Some(std::path::PathBuf::from(
                "/tmp/logs/delog-live-1970-01-01_00-00-00.tlog"
            ))
        );
    }
}
