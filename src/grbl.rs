use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serialport::SerialPort;

pub const GRBL_BAUD: u32 = 115_200;
pub const JOG_FEED_MM_MIN: f32 = 1000.0;
pub const ENGRAVE_FEED_MM_MIN: f32 = 800.0;
pub const ENGRAVE_LINE_SPACING_MM: f32 = 0.4;
pub const DEFAULT_LASER_POWER_PCT: f32 = 50.0;
pub const MIN_LASER_POWER_PCT: f32 = 0.0;
pub const MAX_LASER_POWER_PCT: f32 = 100.0;
pub const LASER_POWER_STEP_PCT: f32 = 5.0;

#[derive(Clone, Debug)]
pub struct PortInfo {
    pub name: String,
    pub label: String,
}

/// Potência do laser / spindle reportada pelo GRBL ($30/$31/$32 + FS).
#[derive(Clone, Debug, Default)]
pub struct LaserInfo {
    /// $30 — valor máximo de S (PWM).
    pub max_s: Option<f32>,
    /// $31 — valor mínimo de S.
    pub min_s: Option<f32>,
    /// $32 — modo laser ativo.
    pub laser_mode: Option<bool>,
    /// Potência/S atual (segundo valor de FS no status).
    pub current_s: Option<f32>,
}

impl LaserInfo {
    pub fn summary(&self) -> String {
        let cur = self
            .current_s
            .map(|v| format!("{v:.0}"))
            .unwrap_or_else(|| "0".into());
        let max = self
            .max_s
            .map(|v| format!("{v:.0}"))
            .unwrap_or_else(|| "?".into());
        let pct = match (self.current_s, self.max_s) {
            (Some(c), Some(m)) if m > 0.0 => format!(" ({:.0}%)", 100.0 * c / m),
            _ => String::new(),
        };
        let mode = match self.laser_mode {
            Some(true) => "laser",
            Some(false) => "spindle",
            None => "?",
        };
        format!("S {cur}/{max}{pct} · {mode}")
    }
}

#[derive(Clone, Debug, Default)]
pub struct MachineSnapshot {
    pub work_pos_mm: Option<(f32, f32)>,
    pub laser: LaserInfo,
}

#[derive(Debug)]
pub enum GrblError {
    Open(String),
    NotGrbl,
    Disconnected,
}

impl std::fmt::Display for GrblError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GrblError::Open(msg) => write!(f, "Falha ao abrir porta: {msg}"),
            GrblError::NotGrbl => write!(f, "Dispositivo não parece ser GRBL"),
            GrblError::Disconnected => write!(f, "CNC desconectada"),
        }
    }
}

enum WorkerCmd {
    Jog { dx_mm: f32, dy_mm: f32 },
    Job { lines: Vec<String> },
    Disconnect,
}

/// Eventos da thread serial (progresso / fim do job).
#[derive(Debug, Clone)]
pub enum WorkerEvent {
    JobProgress { done: usize, total: usize },
    JobFinished { ok: bool, detail: String },
}

/// Handle de escrita assíncrona para a CNC (thread dedicada).
pub struct GrblConnection {
    pub port_name: String,
    tx: Sender<WorkerCmd>,
    events: Receiver<WorkerEvent>,
    cancel: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl GrblConnection {
    /// Conecta, confirma GRBL, lê posição e potência do laser.
    pub fn connect(port_name: &str) -> Result<(Self, MachineSnapshot), GrblError> {
        let mut port = serialport::new(port_name, GRBL_BAUD)
            .data_bits(serialport::DataBits::Eight)
            .parity(serialport::Parity::None)
            .stop_bits(serialport::StopBits::One)
            .flow_control(serialport::FlowControl::None)
            .timeout(Duration::from_millis(200))
            .open()
            .map_err(|e| GrblError::Open(e.to_string()))?;

        // Soft-reset para obter banner limpo.
        let _ = port.write_all(&[0x18]);
        let _ = port.flush();
        thread::sleep(Duration::from_millis(500));
        let _ = drain_available(&mut *port);

        if !probe_grbl(&mut *port) {
            return Err(GrblError::NotGrbl);
        }

        let snapshot = query_machine_snapshot(&mut *port);

        let (tx, rx) = mpsc::channel::<WorkerCmd>();
        let (event_tx, event_rx) = mpsc::channel::<WorkerEvent>();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_worker = Arc::clone(&cancel);
        let join = thread::spawn(move || {
            let mut line_buf = LineBuf::default();
            while let Ok(cmd) = rx.recv() {
                match cmd {
                    WorkerCmd::Disconnect => break,
                    WorkerCmd::Jog { dx_mm, dy_mm } => {
                        if dx_mm.abs() < 1e-6 && dy_mm.abs() < 1e-6 {
                            continue;
                        }
                        let line = format!(
                            "$J=G91 G21 X{dx_mm:.3} Y{dy_mm:.3} F{JOG_FEED_MM_MIN:.0}\r\n"
                        );
                        if port.write_all(line.as_bytes()).is_err() {
                            break;
                        }
                        let _ = port.flush();
                        let _ = wait_line_ack(
                            &mut *port,
                            &mut line_buf,
                            None,
                            &cancel_worker,
                            Duration::from_secs(60),
                        );
                    }
                    WorkerCmd::Job { lines } => {
                        cancel_worker.store(false, Ordering::SeqCst);
                        let result = stream_gcode_job(
                            &mut *port,
                            &mut line_buf,
                            &lines,
                            &event_tx,
                            &cancel_worker,
                        );
                        match &result {
                            Ok(()) => {
                                let _ = event_tx.send(WorkerEvent::JobFinished {
                                    ok: true,
                                    detail: "Gravação concluída".into(),
                                });
                            }
                            Err(err) => {
                                // Soft-reset limpa linha a meio / buffer travado (stall sem ok).
                                let _ = port.write_all(&[0x18]);
                                let _ = port.flush();
                                thread::sleep(Duration::from_millis(400));
                                line_buf.clear();
                                let _ = drain_available(&mut *port);
                                let _ = event_tx.send(WorkerEvent::JobFinished {
                                    ok: false,
                                    detail: err.to_string(),
                                });
                            }
                        }
                        cancel_worker.store(false, Ordering::SeqCst);
                    }
                }
            }
        });

        Ok((
            Self {
                port_name: port_name.to_owned(),
                tx,
                events: event_rx,
                cancel,
                join: Some(join),
            },
            snapshot,
        ))
    }

    pub fn jog(&self, dx_mm: f32, dy_mm: f32) -> Result<(), GrblError> {
        self.tx
            .send(WorkerCmd::Jog { dx_mm, dy_mm })
            .map_err(|_| GrblError::Disconnected)
    }

    pub fn send_job(&self, lines: Vec<String>) -> Result<(), GrblError> {
        self.cancel.store(false, Ordering::SeqCst);
        self.tx
            .send(WorkerCmd::Job { lines })
            .map_err(|_| GrblError::Disconnected)
    }

    /// Pede cancelamento do job em curso (desbloqueia a UI).
    pub fn cancel_job(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    /// Consome eventos pendentes da thread serial (não bloqueia).
    pub fn poll_events(&self) -> Vec<WorkerEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.events.try_recv() {
            out.push(ev);
        }
        out
    }

    pub fn disconnect(mut self) {
        let _ = self.tx.send(WorkerCmd::Disconnect);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for GrblConnection {
    fn drop(&mut self) {
        let _ = self.tx.send(WorkerCmd::Disconnect);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

pub fn list_ports() -> Vec<PortInfo> {
    let Ok(ports) = serialport::available_ports() else {
        return Vec::new();
    };

    let by_id = usb_by_id_labels();

    let mut list: Vec<PortInfo> = ports
        .into_iter()
        .filter(is_plugged_usb_serial)
        .map(|p| {
            let label = match &p.port_type {
                serialport::SerialPortType::UsbPort(info) => {
                    let product = info.product.as_deref().unwrap_or("USB");
                    let manufacturer = info.manufacturer.as_deref().unwrap_or("");
                    if manufacturer.is_empty() {
                        format!("{product} — {}", p.port_name)
                    } else {
                        format!("{manufacturer} {product} — {}", p.port_name)
                    }
                }
                _ => by_id
                    .get(&p.port_name)
                    .cloned()
                    .or_else(|| sysfs_usb_label(&p.port_name))
                    .unwrap_or_else(|| format!("USB — {}", p.port_name)),
            };
            PortInfo {
                name: p.port_name,
                label,
            }
        })
        .collect();

    list.sort_by(|a, b| a.name.cmp(&b.name));
    list
}

/// Mantém apenas portas USB seriais realmente plugadas (ignora ttyS* virtuais, PCI, etc.).
fn is_plugged_usb_serial(info: &serialport::SerialPortInfo) -> bool {
    if !Path::new(&info.port_name).exists() {
        return false;
    }

    match &info.port_type {
        serialport::SerialPortType::UsbPort(_) => true,
        serialport::SerialPortType::BluetoothPort | serialport::SerialPortType::PciPort => false,
        serialport::SerialPortType::Unknown => is_linux_usb_tty(&info.port_name),
    }
}

fn tty_basename(port_name: &str) -> &str {
    port_name.rsplit('/').next().unwrap_or(port_name)
}

fn is_linux_usb_tty(port_name: &str) -> bool {
    let name = tty_basename(port_name);
    if !(name.starts_with("ttyUSB") || name.starts_with("ttyACM")) {
        return false;
    }
    sysfs_is_usb(name)
}

fn sysfs_is_usb(tty_name: &str) -> bool {
    let mut path = PathBuf::from(format!("/sys/class/tty/{tty_name}/device"));
    for _ in 0..12 {
        if !path.exists() {
            break;
        }
        if path.join("idVendor").exists() {
            return true;
        }
        let Ok(canon) = path.canonicalize() else {
            break;
        };
        if canon.to_string_lossy().contains("/usb") {
            return true;
        }
        match canon.parent() {
            Some(parent) if parent != canon => path = parent.to_path_buf(),
            _ => break,
        }
    }
    // ttyUSB*/ttyACM* com nó em /dev já indica USB plugado.
    tty_name.starts_with("ttyUSB") || tty_name.starts_with("ttyACM")
}

fn sysfs_usb_label(port_name: &str) -> Option<String> {
    let name = tty_basename(port_name);
    let mut path = PathBuf::from(format!("/sys/class/tty/{name}/device"));
    for _ in 0..12 {
        let manufacturer = fs::read_to_string(path.join("manufacturer"))
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let product = fs::read_to_string(path.join("product"))
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        if manufacturer.is_some() || product.is_some() {
            let m = manufacturer.unwrap_or_default();
            let p = product.unwrap_or_else(|| "USB".into());
            return Some(if m.is_empty() {
                format!("{p} — {port_name}")
            } else {
                format!("{m} {p} — {port_name}")
            });
        }
        let Ok(canon) = path.canonicalize() else {
            break;
        };
        match canon.parent() {
            Some(parent) if parent != canon => path = parent.to_path_buf(),
            _ => break,
        }
    }
    None
}

/// Mapa /dev/ttyUSBx → rótulo amigável a partir de /dev/serial/by-id.
fn usb_by_id_labels() -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    let Ok(entries) = fs::read_dir("/dev/serial/by-id") else {
        return map;
    };
    for entry in entries.flatten() {
        let link = entry.path();
        let Ok(target) = fs::canonicalize(&link) else {
            continue;
        };
        let port = target.to_string_lossy().into_owned();
        let id = entry.file_name().to_string_lossy().replace('_', " ");
        map.insert(port.clone(), format!("{id} — {port}"));
    }
    map
}

fn probe_grbl(port: &mut dyn SerialPort) -> bool {
    // Lê o que restou do reset (banner Grbl X.Xx).
    let mut buf = String::new();
    buf.push_str(&read_for(port, Duration::from_millis(400)));
    if buf.to_ascii_lowercase().contains("grbl") {
        return true;
    }

    // Fallback: pedir identificação.
    let _ = port.write_all(b"$I\n");
    let _ = port.flush();
    buf.push_str(&read_for(port, Duration::from_millis(800)));
    let lower = buf.to_ascii_lowercase();
    lower.contains("grbl") || lower.contains("[ver:") || lower.contains("[opt:")
}

/// Converte percentual (0–100) no valor S do GRBL, respeitando $30/$31.
pub fn power_pct_to_s(laser: &LaserInfo, power_pct: f32) -> f32 {
    let max_s = laser.max_s.unwrap_or(1000.0).max(1.0);
    let min_s = laser.min_s.unwrap_or(0.0).clamp(0.0, max_s);
    let pct = power_pct.clamp(MIN_LASER_POWER_PCT, MAX_LASER_POWER_PCT) / 100.0;
    (min_s + (max_s - min_s) * pct).clamp(min_s, max_s)
}

/// G-code seguindo os traços do SVG; potência por cor limitada a `max_power_pct`.
///
/// Usa **M3 (potência constante)**, nunca M4: com M4 (laser dinâmico) hachuras
/// curtas quase não marcam o material — a imagem parece “parar a meio”.
/// Em modo laser ($32=1), G0 desliga o laser sozinho; G1 com S liga.
pub fn build_engrave_gcode_from_drawing(
    drawing: &crate::svg_engrave::SvgDrawing,
    origin_mm: (f32, f32),
    size_mm: (f32, f32),
    laser: &LaserInfo,
    max_power_pct: f32,
) -> Vec<String> {
    use crate::svg_engrave::{color_to_power_pct_with_opacity, svg_to_machine_mm};

    let laser_mode = laser.laser_mode.unwrap_or(true);
    let mut lines = vec![
        "G21".into(),
        "G90".into(),
        "G94".into(),
        "M5".into(),
        format!("G1 F{ENGRAVE_FEED_MM_MIN:.0}"),
    ];

    let mut last_s: Option<i32> = None;
    let mut spindle_on = false;

    for stroke in &drawing.strokes {
        if stroke.points.len() < 2 {
            continue;
        }
        let pct =
            color_to_power_pct_with_opacity(stroke.color, stroke.opacity, max_power_pct);
        let first = stroke.points[0];
        let (x0, y0) = svg_to_machine_mm(
            first,
            drawing.view_min,
            drawing.view_size,
            origin_mm,
            size_mm,
        );

        if pct < 0.5 {
            // Quase branco: desloca sem laser.
            if !laser_mode && spindle_on {
                lines.push("M5".into());
                spindle_on = false;
                last_s = None;
            }
            lines.push(format!("G0 X{x0:.3} Y{y0:.3}"));
            continue;
        }

        let power = power_pct_to_s(laser, pct).round().max(1.0) as i32;

        // Viagem até o início do traço (laser off via G0 em modo laser, ou M5).
        if !laser_mode && spindle_on {
            lines.push("M5".into());
            spindle_on = false;
        }
        lines.push(format!("G0 X{x0:.3} Y{y0:.3}"));

        if !spindle_on || last_s != Some(power) {
            // Só M3 S… — evitar `S` em G1 (alguns 1.1h respondem error:20).
            lines.push(format!("M3 S{power}"));
            spindle_on = true;
            last_s = Some(power);
        }

        let mut last = (x0, y0);
        for &pt in stroke.points.iter().skip(1) {
            let (x, y) =
                svg_to_machine_mm(pt, drawing.view_min, drawing.view_size, origin_mm, size_mm);
            if (x - last.0).abs() < 0.001 && (y - last.1).abs() < 0.001 {
                continue;
            }
            // F em cada corte: após alarm/unlock o feed modal pode ter-se perdido.
            lines.push(format!("G1 F{ENGRAVE_FEED_MM_MIN:.0} X{x:.3} Y{y:.3}"));
            last = (x, y);
        }
    }

    lines.push("M5".into());
    lines.push("G0 X0 Y0".into());
    lines
}

/// Fallback: retângulo + hachura se o SVG não puder ser interpretado.
pub fn build_engrave_gcode_bbox(
    origin_mm: (f32, f32),
    size_mm: (f32, f32),
    laser: &LaserInfo,
    power_pct: f32,
) -> Vec<String> {
    let (x0, y0) = origin_mm;
    let (w, h) = size_mm;
    let x1 = x0 + w.max(0.01);
    let y1 = y0 + h.max(0.01);

    let power = power_pct_to_s(laser, power_pct).round().max(1.0) as i32;
    let laser_mode = laser.laser_mode.unwrap_or(true);

    let mut lines = vec![
        "G21".into(),
        "G90".into(),
        "G94".into(),
        "M5".into(),
        format!("G0 X{x0:.3} Y{y0:.3}"),
        format!("M3 S{power}"),
        format!("G1 F{ENGRAVE_FEED_MM_MIN:.0} X{x1:.3} Y{y0:.3}"),
        format!("G1 F{ENGRAVE_FEED_MM_MIN:.0} X{x1:.3} Y{y1:.3}"),
        format!("G1 F{ENGRAVE_FEED_MM_MIN:.0} X{x0:.3} Y{y1:.3}"),
        format!("G1 F{ENGRAVE_FEED_MM_MIN:.0} X{x0:.3} Y{y0:.3}"),
    ];

    let mut y = y0 + ENGRAVE_LINE_SPACING_MM;
    let mut left_to_right = true;
    while y < y1 - 0.001 {
        if laser_mode {
            if left_to_right {
                lines.push(format!("G0 X{x0:.3} Y{y:.3}"));
                lines.push(format!("G1 F{ENGRAVE_FEED_MM_MIN:.0} X{x1:.3} Y{y:.3}"));
            } else {
                lines.push(format!("G0 X{x1:.3} Y{y:.3}"));
                lines.push(format!("G1 F{ENGRAVE_FEED_MM_MIN:.0} X{x0:.3} Y{y:.3}"));
            }
        } else if left_to_right {
            lines.push(format!("G1 F{ENGRAVE_FEED_MM_MIN:.0} X{x0:.3} Y{y:.3}"));
            lines.push(format!("G1 F{ENGRAVE_FEED_MM_MIN:.0} X{x1:.3} Y{y:.3}"));
        } else {
            lines.push(format!("G1 F{ENGRAVE_FEED_MM_MIN:.0} X{x1:.3} Y{y:.3}"));
            lines.push(format!("G1 F{ENGRAVE_FEED_MM_MIN:.0} X{x0:.3} Y{y:.3}"));
        }
        left_to_right = !left_to_right;
        y += ENGRAVE_LINE_SPACING_MM;
    }

    lines.push("M5".into());
    lines.push("G0 X0 Y0".into());
    lines
}

/// Grava o G-code do último job para diagnóstico.
pub fn save_job_gcode(lines: &[String]) -> Option<PathBuf> {
    let path = std::env::temp_dir().join("cncgrbl_last_job.gcode");
    let body = lines.join("\n") + "\n";
    fs::write(&path, body).ok()?;
    Some(path)
}

fn query_machine_snapshot(port: &mut dyn SerialPort) -> MachineSnapshot {
    let mut snapshot = MachineSnapshot::default();

    let _ = drain_available(port);
    let _ = port.write_all(b"?");
    let _ = port.flush();
    let status = read_for(port, Duration::from_millis(600));
    snapshot.work_pos_mm = parse_grbl_status_xy(&status);
    snapshot.laser.current_s = parse_grbl_status_spindle(&status);

    let _ = drain_available(port);
    let _ = port.write_all(b"$$\n");
    let _ = port.flush();
    let settings = read_raw_until_ok(port, Duration::from_millis(1500));
    apply_laser_settings(&mut snapshot.laser, &settings);

    snapshot
}

fn read_raw_until_ok(port: &mut dyn SerialPort, timeout: Duration) -> String {
    let start = Instant::now();
    let mut out = String::new();
    while start.elapsed() < timeout {
        out.push_str(&read_for(port, Duration::from_millis(150)));
        if out.lines().any(|l| {
            let t = l.trim();
            t == "ok" || t.starts_with("error") || t.starts_with("ALARM")
        }) {
            break;
        }
    }
    out
}

/// Extrai S atual do campo `FS:feed,spindle` no status.
pub fn parse_grbl_status_spindle(status: &str) -> Option<f32> {
    let start = status.find("FS:")? + 3;
    let rest = &status[start..];
    let end = rest
        .find(|c: char| c == '|' || c == '>')
        .unwrap_or(rest.len());
    let parts: Vec<&str> = rest[..end].split(',').collect();
    if parts.len() >= 2 {
        parts[1].trim().parse().ok()
    } else {
        None
    }
}

fn apply_laser_settings(laser: &mut LaserInfo, settings: &str) {
    for line in settings.lines() {
        let line = line.trim();
        if let Some(v) = parse_setting_f32(line, "$30=") {
            laser.max_s = Some(v);
        } else if let Some(v) = parse_setting_f32(line, "$31=") {
            laser.min_s = Some(v);
        } else if let Some(v) = parse_setting_f32(line, "$32=") {
            laser.laser_mode = Some(v >= 0.5);
        }
    }
}

fn parse_setting_f32(line: &str, key: &str) -> Option<f32> {
    let rest = line.strip_prefix(key)?;
    rest.split_whitespace()
        .next()
        .and_then(|v| v.trim_end_matches('\r').parse().ok())
}

/// Buffer de linha serial: `\n` ou `\r` terminam a linha (clones GRBL variam).
#[derive(Default)]
struct LineBuf {
    partial: String,
}

impl LineBuf {
    fn clear(&mut self) {
        self.partial.clear();
    }

    fn push_bytes(&mut self, chunk: &str) -> Vec<String> {
        let mut lines = Vec::new();
        for c in chunk.chars() {
            if c == '\n' || c == '\r' {
                let t = self.partial.trim().to_string();
                self.partial.clear();
                if !t.is_empty() {
                    lines.push(t);
                }
            } else {
                self.partial.push(c);
            }
        }
        lines
    }
}

#[derive(Debug)]
enum StreamError {
    Io,
    Cancelled,
    Timeout { line: usize, total: usize },
    GrblError { line: usize, total: usize, msg: String },
    Alarm(String),
    Stall { line: usize, total: usize },
}

impl std::fmt::Display for StreamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StreamError::Io => write!(f, "Falha de escrita serial"),
            StreamError::Cancelled => write!(f, "Cancelada pelo utilizador"),
            StreamError::Timeout { line, total } => {
                write!(f, "Timeout à espera de ok (linha {line}/{total})")
            }
            StreamError::GrblError { line, total, msg } => {
                write!(f, "GRBL {msg} na linha {line}/{total}")
            }
            StreamError::Alarm(msg) => write!(f, "ALARM: {msg}"),
            StreamError::Stall { line, total } => {
                write!(
                    f,
                    "CNC parada sem ok (linha {line}/{total}) — possível perda serial"
                )
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum LineAck {
    Ok,
    Error(String),
    Alarm(String),
    Other,
}

fn classify_grbl_line(line: &str) -> LineAck {
    let t = line.trim();
    if t == "ok" || t.starts_with("ok ") {
        LineAck::Ok
    } else if t.starts_with("error") {
        LineAck::Error(t.to_string())
    } else if t.starts_with("ALARM") {
        LineAck::Alarm(t.to_string())
    } else {
        LineAck::Other
    }
}

fn status_is_idle(line: &str) -> bool {
    line.contains("<Idle") || line.contains("|Idle|")
}

fn status_is_alarm(line: &str) -> bool {
    line.contains("<Alarm") || line.starts_with("ALARM")
}

/// Extrai eixos com fim de curso ativo em `Pn:` (ex.: `Pn:PXY` → X e Y).
/// `P`=probe, `D`=door, `R`=reset, `H`=hold — não são limites de eixo.
fn active_hard_limit_axes(status: &str) -> Vec<char> {
    let Some(start) = status.find("Pn:") else {
        return Vec::new();
    };
    let rest = &status[start + 3..];
    let end = rest
        .find(|c: char| c == '|' || c == '>' || c.is_whitespace())
        .unwrap_or(rest.len());
    rest[..end]
        .chars()
        .filter(|c| matches!(c, 'X' | 'Y' | 'Z'))
        .collect()
}

/// Espera `ok`, com probe `?` se a CNC ficar Idle sem responder (stall).
fn wait_line_ack(
    port: &mut dyn SerialPort,
    buf: &mut LineBuf,
    resend: Option<&str>,
    cancel: &AtomicBool,
    timeout: Duration,
) -> Result<(), StreamError> {
    let start = Instant::now();
    let mut last_probe = Instant::now();
    let mut resends: u8 = 0;

    while start.elapsed() < timeout {
        if cancel.load(Ordering::SeqCst) {
            return Err(StreamError::Cancelled);
        }

        let chunk = read_for(port, Duration::from_millis(80));
        for line in buf.push_bytes(&chunk) {
            match classify_grbl_line(&line) {
                LineAck::Ok => return Ok(()),
                LineAck::Error(msg) => {
                    return Err(StreamError::GrblError {
                        line: 0,
                        total: 0,
                        msg,
                    });
                }
                LineAck::Alarm(msg) => return Err(StreamError::Alarm(msg)),
                LineAck::Other => {
                    if status_is_alarm(&line) {
                        return Err(StreamError::Alarm(line));
                    }
                }
            }
        }

        // A cada ~1.5s: se a máquina está Idle e ainda não veio `ok`, a linha
        // ou o ack perderam-se — reenvia (até 2×) em vez de ficar preso 10 min.
        if last_probe.elapsed() >= Duration::from_millis(1500) {
            last_probe = Instant::now();
            let _ = port.write_all(b"?");
            let _ = port.flush();
            let probe = read_for(port, Duration::from_millis(250));
            let mut idle = probe.contains("<Idle");
            for line in buf.push_bytes(&probe) {
                match classify_grbl_line(&line) {
                    LineAck::Ok => return Ok(()),
                    LineAck::Error(msg) => {
                        return Err(StreamError::GrblError {
                            line: 0,
                            total: 0,
                            msg,
                        });
                    }
                    LineAck::Alarm(msg) => return Err(StreamError::Alarm(msg)),
                    LineAck::Other => {
                        if status_is_idle(&line) {
                            idle = true;
                        }
                        if status_is_alarm(&line) {
                            return Err(StreamError::Alarm(line));
                        }
                    }
                }
            }

            if idle && start.elapsed() >= Duration::from_millis(1500) {
                if resends < 2 {
                    if let Some(raw) = resend {
                        // Flush possível comando incompleto no RX do GRBL.
                        let _ = port.write_all(b"\r\n");
                        let _ = port.flush();
                        thread::sleep(Duration::from_millis(30));
                        let _ = drain_available(port).map(|extra| {
                            for line in buf.push_bytes(&extra) {
                                let _ = classify_grbl_line(&line);
                            }
                        });
                        let framed = if raw.ends_with('\n') {
                            raw.to_string()
                        } else {
                            format!("{raw}\r\n")
                        };
                        if port.write_all(framed.as_bytes()).is_err() {
                            return Err(StreamError::Io);
                        }
                        let _ = port.flush();
                        resends += 1;
                        continue;
                    }
                }
                return Err(StreamError::Stall {
                    line: 0,
                    total: 0,
                });
            }
        }
    }
    Err(StreamError::Timeout { line: 0, total: 0 })
}

fn stream_gcode_job(
    port: &mut dyn SerialPort,
    buf: &mut LineBuf,
    lines: &[String],
    events: &Sender<WorkerEvent>,
    cancel: &AtomicBool,
) -> Result<(), StreamError> {
    let log_path = std::env::temp_dir().join("cncgrbl_last_job.log");
    let mut log = fs::File::create(&log_path).ok();
    let mut log_line = |msg: &str| {
        if let Some(f) = log.as_mut() {
            let _ = writeln!(f, "{msg}");
        }
    };

    let _ = drain_available(port).map(|extra| {
        for line in buf.push_bytes(&extra) {
            log_line(&format!("drain: {line}"));
            let _ = classify_grbl_line(&line);
        }
    });

    // ALARM:1 (hard limit) deixa a máquina bloqueada até $X — sem isto o job
    // falha a meio com erros opacos.
    ensure_unlocked(port, buf, &mut log_line)?;

    let actionable: Vec<String> = lines
        .iter()
        .map(|r| r.trim().to_string())
        .filter(|t| !t.is_empty() && !t.starts_with(';') && !t.starts_with('('))
        .collect();
    let total = actionable.len();
    log_line(&format!("job start: {total} lines"));

    for (idx, raw) in actionable.iter().enumerate() {
        if cancel.load(Ordering::SeqCst) {
            log_line("! cancelled");
            return Err(StreamError::Cancelled);
        }

        let line = format!("{raw}\r\n");
        log_line(&format!("> [{}/{total}] {raw}", idx + 1));
        if port.write_all(line.as_bytes()).is_err() {
            log_line("! io error on write");
            return Err(StreamError::Io);
        }
        let _ = port.flush();

        // 45s/linha com recovery Idle; não deixa a UI presa 10 minutos.
        match wait_line_ack(
            port,
            buf,
            Some(raw.as_str()),
            cancel,
            Duration::from_secs(45),
        ) {
            Ok(()) => log_line("< ok"),
            Err(StreamError::GrblError { msg, .. }) => {
                log_line(&format!("! {msg}  (cmd: {raw})"));
                let detail = if msg.contains("error:20") {
                    format!(
                        "{msg} (comando não suportado: {raw}). Verifique limites / $X / $H"
                    )
                } else if msg.contains("error:9") {
                    format!("{msg} — máquina em alarme; desbloqueie com $X ou faça homing $H")
                } else {
                    msg
                };
                return Err(StreamError::GrblError {
                    line: idx + 1,
                    total,
                    msg: detail,
                });
            }
            Err(StreamError::Timeout { .. }) => {
                log_line("! timeout waiting ok");
                return Err(StreamError::Timeout {
                    line: idx + 1,
                    total,
                });
            }
            Err(StreamError::Stall { .. }) => {
                log_line("! stall (Idle sem ok)");
                return Err(StreamError::Stall {
                    line: idx + 1,
                    total,
                });
            }
            Err(other) => {
                log_line(&format!("! {other}"));
                return Err(other);
            }
        }

        if idx == 0 || (idx + 1) % 10 == 0 || idx + 1 == total {
            let _ = events.send(WorkerEvent::JobProgress {
                done: idx + 1,
                total,
            });
        }
    }

    log_line("waiting idle…");
    wait_until_idle(port, buf, cancel, Duration::from_secs(300))?;
    log_line("job done (idle)");
    Ok(())
}

fn ensure_unlocked(
    port: &mut dyn SerialPort,
    buf: &mut LineBuf,
    log_line: &mut dyn FnMut(&str),
) -> Result<(), StreamError> {
    let _ = port.write_all(b"?");
    let _ = port.flush();
    let probe = read_for(port, Duration::from_millis(400));
    log_line(&format!("status: {}", probe.replace('\r', " ").trim()));
    for line in buf.push_bytes(&probe) {
        let _ = classify_grbl_line(&line);
    }

    // Pn:XY = switches de limite a pressionar AGORA. Gravar assim → ALARM:1
    // (muitas vezes no M3, por ruído elétrico nos fios dos fins de curso).
    let limits = active_hard_limit_axes(&probe);
    if !limits.is_empty() {
        let axes: String = limits.iter().collect();
        log_line(&format!("refuse: hard limit pins active ({axes})"));
        return Err(StreamError::Alarm(format!(
            "ALARM:1 — fins de curso {axes} ativos (Pn:{axes}). \
             Afaste a cabeça dos switches; se Pn aparecer longe dos fins de curso, \
             inverta $5=1 ou verifique a cablagem. Depois $X ou $H."
        )));
    }

    let alarm = probe.contains("<Alarm") || probe.contains("ALARM:");
    if !alarm {
        return Ok(());
    }

    log_line("unlock: $X");
    let _ = port.write_all(b"$X\r\n");
    let _ = port.flush();
    let no_cancel = AtomicBool::new(false);
    match wait_line_ack(port, buf, None, &no_cancel, Duration::from_secs(5)) {
        Ok(()) | Err(StreamError::Timeout { .. }) => {}
        Err(StreamError::Alarm(msg)) => {
            return Err(StreamError::Alarm(format!(
                "{msg} — hard limit; afaste dos fins de curso e use $X/$H"
            )));
        }
        Err(e) => return Err(e),
    }

    let _ = port.write_all(b"?");
    let _ = port.flush();
    let after = read_for(port, Duration::from_millis(400));
    log_line(&format!("status after $X: {}", after.replace('\r', " ").trim()));
    let limits_after = active_hard_limit_axes(&after);
    if !limits_after.is_empty() {
        let axes: String = limits_after.iter().collect();
        return Err(StreamError::Alarm(format!(
            "Fins de curso {axes} ainda ativos após $X — não é seguro gravar"
        )));
    }
    if after.contains("<Alarm") {
        return Err(StreamError::Alarm(
            "Ainda em Alarm após $X. Afaste dos switches e tente $H".into(),
        ));
    }
    Ok(())
}

fn wait_until_idle(
    port: &mut dyn SerialPort,
    buf: &mut LineBuf,
    cancel: &AtomicBool,
    timeout: Duration,
) -> Result<(), StreamError> {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if cancel.load(Ordering::SeqCst) {
            return Err(StreamError::Cancelled);
        }
        let _ = port.write_all(b"?");
        let _ = port.flush();
        let chunk = read_for(port, Duration::from_millis(300));
        for line in buf.push_bytes(&chunk) {
            match classify_grbl_line(&line) {
                LineAck::Error(msg) => {
                    return Err(StreamError::GrblError {
                        line: 0,
                        total: 0,
                        msg,
                    });
                }
                LineAck::Alarm(msg) => return Err(StreamError::Alarm(msg)),
                LineAck::Ok | LineAck::Other => {
                    if status_is_idle(&line) {
                        return Ok(());
                    }
                }
            }
        }
        if chunk.contains("<Idle") {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(120));
    }
    Err(StreamError::Timeout { line: 0, total: 0 })
}

/// Extrai X,Y de um status GRBL (`WPos` preferido; senão `MPos` − `WCO`).
pub fn parse_grbl_status_xy(status: &str) -> Option<(f32, f32)> {
    if let Some(wpos) = extract_axis_pair(status, "WPos:") {
        return Some(wpos);
    }
    let mpos = extract_axis_pair(status, "MPos:")?;
    if let Some(wco) = extract_axis_pair(status, "WCO:") {
        return Some((mpos.0 - wco.0, mpos.1 - wco.1));
    }
    Some(mpos)
}

fn extract_axis_pair(text: &str, key: &str) -> Option<(f32, f32)> {
    let start = text.find(key)? + key.len();
    let rest = &text[start..];
    let end = rest
        .find(|c: char| c == '|' || c == '>' || c.is_whitespace())
        .unwrap_or(rest.len());
    let coords: Vec<f32> = rest[..end]
        .split(',')
        .filter_map(|part| part.trim().parse().ok())
        .collect();
    if coords.len() >= 2 {
        Some((coords[0], coords[1]))
    } else {
        None
    }
}

fn read_for(port: &mut dyn SerialPort, timeout: Duration) -> String {
    let start = Instant::now();
    let mut out = String::new();
    let mut byte = [0u8; 1];
    while start.elapsed() < timeout {
        match port.read(&mut byte) {
            Ok(1) => {
                out.push(byte[0] as char);
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                if !out.is_empty() {
                    // Pequena pausa extra se já recebeu algo.
                    thread::sleep(Duration::from_millis(50));
                    let _ = drain_available(port).map(|extra| out.push_str(&extra));
                    break;
                }
            }
            Err(_) => break,
        }
    }
    out
}

fn drain_available(port: &mut dyn SerialPort) -> Result<String, std::io::Error> {
    let mut out = String::new();
    let mut buf = [0u8; 256];
    loop {
        match port.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => out.push_str(&String::from_utf8_lossy(&buf[..n])),
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => break,
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::{
        LaserInfo, LineAck, LineBuf, active_hard_limit_axes, apply_laser_settings,
        classify_grbl_line, parse_grbl_status_spindle, parse_grbl_status_xy,
    };

    #[test]
    fn parses_limit_pins_from_pn() {
        let s = "<Idle|MPos:0.938,0.225,0.000|FS:0,0|Pn:PXY|WCO:0.000,0.000,0.000>";
        assert_eq!(active_hard_limit_axes(s), vec!['X', 'Y']);
        assert!(active_hard_limit_axes("<Idle|WPos:0,0,0|FS:0,0>").is_empty());
        assert_eq!(
            active_hard_limit_axes("<Idle|Pn:XYZ|FS:0,0>"),
            vec!['X', 'Y', 'Z']
        );
    }

    #[test]
    fn line_buf_reassembles_fragmented_ok() {
        let mut buf = LineBuf::default();
        assert!(buf.push_bytes("o").is_empty());
        let lines = buf.push_bytes("k\r\n");
        assert_eq!(lines, vec!["ok"]);
        assert_eq!(classify_grbl_line(&lines[0]), LineAck::Ok);
    }

    #[test]
    fn line_buf_accepts_cr_only() {
        let mut buf = LineBuf::default();
        assert_eq!(buf.push_bytes("ok\r"), vec!["ok"]);
    }

    #[test]
    fn parses_wpos() {
        let s = "<Idle|WPos:12.500,-3.250,0.000|FS:0,0>";
        assert_eq!(parse_grbl_status_xy(s), Some((12.5, -3.25)));
    }

    #[test]
    fn parses_mpos_minus_wco() {
        let s = "<Idle|MPos:10.000,20.000,0.000|WCO:1.000,2.000,0.000|FS:0,0>";
        assert_eq!(parse_grbl_status_xy(s), Some((9.0, 18.0)));
    }

    #[test]
    fn parses_spindle_from_fs() {
        let s = "<Idle|WPos:0.000,0.000,0.000|FS:500.0,250.0>";
        assert_eq!(parse_grbl_status_spindle(s), Some(250.0));
    }

    #[test]
    fn parses_laser_settings() {
        let mut laser = LaserInfo::default();
        apply_laser_settings(
            &mut laser,
            "$30=1000.000\r\n$31=0.000\r\n$32=1\r\nok\r\n",
        );
        assert_eq!(laser.max_s, Some(1000.0));
        assert_eq!(laser.min_s, Some(0.0));
        assert_eq!(laser.laser_mode, Some(true));
    }
}
