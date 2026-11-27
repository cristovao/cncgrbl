mod grbl;
mod svg_engrave;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    App, Application, Bounds, Context, CursorStyle, Decorations, FocusHandle, Global,
    HitboxBehavior, KeyBinding, Menu, MenuItem, MouseButton, PathBuilder, PathPromptOptions,
    Pixels, Point, ResizeEdge, SharedString, Size, TitlebarOptions, WeakEntity, Window,
    WindowBounds, WindowDecorations, WindowOptions, actions, canvas, div, img, point, prelude::*,
    px, rgb, size,
};

use grbl::{
    DEFAULT_LASER_POWER_PCT, GrblConnection, LASER_POWER_STEP_PCT, LaserInfo,
    MAX_LASER_POWER_PCT, MIN_LASER_POWER_PCT, PortInfo, WorkerEvent, build_engrave_gcode_bbox,
    build_engrave_gcode_from_drawing, power_pct_to_s, save_job_gcode,
};

const APP_NAME: &str = "CNC GRBL";
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const TITLEBAR_HEIGHT: Pixels = px(36.0);
const RESIZE_EDGE: Pixels = px(6.0);
const DEFAULT_SVG_SIZE_MM: f32 = 10.0;
const MIN_SVG_SIZE_MM: f32 = 1.0;
const HANDLE_SIZE: Pixels = px(10.0);
const RULER_SIZE: Pixels = px(28.0);
const PROPERTIES_PANEL_WIDTH: Pixels = px(260.0);
const DEFAULT_GRID_SIZE: Pixels = px(640.0);
const DEFAULT_LIMIT_MM: f32 = 300.0;
const MIN_LIMIT_MM: f32 = 1.0;
const MAX_LIMIT_MM: f32 = 1000.0;
const LIMIT_STEP_MM: f32 = 1.0;
const WORK_AREA_PRESETS_MM: [f32; 5] = [100.0, 150.0, 200.0, 300.0, 400.0];
const DEFAULT_ZOOM: f32 = 1.0;
const MIN_ZOOM: f32 = 0.25;
const MAX_ZOOM: f32 = 4.0;
const ZOOM_STEP: f32 = 0.1;
const TOWER_STEP_MM: f32 = 1.0;
const TOWER_TARGET_SIZE: Pixels = px(22.0);
const TOWER_HOLD_INITIAL_MS: u64 = 350;
const TOWER_HOLD_REPEAT_MS: u64 = 50;

actions!(
    cncgrbl,
    [
        ImportSvg,
        Quit,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        TowerUp,
        TowerDown,
        TowerLeft,
        TowerRight,
        TowerHome
    ]
);

struct WorkspaceHandle(WeakEntity<Workspace>);

impl Global for WorkspaceHandle {}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SvgHandle {
    Nw,
    Ne,
    Sw,
    Se,
}

struct SvgResizeDrag {
    handle: SvgHandle,
    start_mouse: Point<Pixels>,
    start_origin_mm: (f32, f32),
    start_size_mm: (f32, f32),
}

struct SvgMoveDrag {
    start_mouse: Point<Pixels>,
    start_origin_mm: (f32, f32),
}

enum SvgDrag {
    Move(SvgMoveDrag),
    Resize(SvgResizeDrag),
}

impl SvgDrag {
    fn start_mouse(&self) -> Point<Pixels> {
        match self {
            SvgDrag::Move(drag) => drag.start_mouse,
            SvgDrag::Resize(drag) => drag.start_mouse,
        }
    }
}

struct Workspace {
    svg_path: Option<Arc<Path>>,
    file_name: Option<SharedString>,
    file_menu_open: bool,
    /// Origem do SVG em mm (espaço de trabalho físico).
    svg_origin_mm: (f32, f32),
    /// Tamanho do SVG em mm.
    svg_size_mm: (f32, f32),
    svg_drag: Option<SvgDrag>,
    /// Área visível do viewport (pixels da janela disponíveis para a grid).
    viewport_size: Size<Pixels>,
    /// Fator de zoom sobre a escala que cabe o limite no viewport.
    zoom: f32,
    /// Limite horizontal da área de trabalho (mm).
    limit_width_mm: f32,
    /// Limite vertical da área de trabalho (mm).
    limit_height_mm: f32,
    /// Posição da torre CNC (mm) no plano de trabalho.
    tower_pos_mm: (f32, f32),
    /// Geração do hold das setas; incrementar cancela a repetição ativa.
    tower_hold_generation: u64,
    focus_handle: FocusHandle,
    /// Portas seriais USB disponíveis.
    ports: Vec<PortInfo>,
    /// Porta selecionada na lista.
    selected_port: Option<String>,
    /// Conexão ativa com a CNC (se houver).
    connection: Option<GrblConnection>,
    /// Status textual da máquina / conexão.
    machine_status: SharedString,
    /// Potência do laser detectada na última conexão.
    laser_info: Option<LaserInfo>,
    /// Potência de gravação escolhida (0–100% de $30).
    laser_power_pct: f32,
    /// Job de gravação enviado / em andamento.
    engraving: bool,
}

impl Workspace {
    fn new(focus_handle: FocusHandle) -> Self {
        let ports = grbl::list_ports();
        let selected_port = ports.first().map(|p| p.name.clone());
        Self {
            svg_path: None,
            file_name: None,
            file_menu_open: false,
            svg_origin_mm: (0.0, 0.0),
            svg_size_mm: (DEFAULT_SVG_SIZE_MM, DEFAULT_SVG_SIZE_MM),
            svg_drag: None,
            viewport_size: size(DEFAULT_GRID_SIZE, DEFAULT_GRID_SIZE),
            zoom: DEFAULT_ZOOM,
            limit_width_mm: DEFAULT_LIMIT_MM,
            limit_height_mm: DEFAULT_LIMIT_MM,
            tower_pos_mm: (0.0, 0.0),
            tower_hold_generation: 0,
            focus_handle,
            ports,
            selected_port,
            connection: None,
            machine_status: SharedString::from("Desconectado"),
            laser_info: None,
            laser_power_pct: DEFAULT_LASER_POWER_PCT,
            engraving: false,
        }
    }

    /// px/mm que faz o retângulo do limite caber no viewport (object-fit: contain).
    fn fit_px_per_mm(&self) -> f32 {
        let vw = f32::from(self.viewport_size.width).max(1.0);
        let vh = f32::from(self.viewport_size.height).max(1.0);
        let lw = self.limit_width_mm.max(0.001);
        let lh = self.limit_height_mm.max(0.001);
        (vw / lw).min(vh / lh)
    }

    /// Escala uniforme: proporção dos limites preservada (sem deformação).
    fn px_per_mm(&self) -> f32 {
        self.fit_px_per_mm() * self.zoom.max(0.001)
    }

    fn content_size(&self) -> Size<Pixels> {
        let ppm = self.px_per_mm();
        size(
            px(self.limit_width_mm * ppm),
            px(self.limit_height_mm * ppm),
        )
    }

    fn set_viewport_size(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) {
        let dw = (f32::from(size.width) - f32::from(self.viewport_size.width)).abs();
        let dh = (f32::from(size.height) - f32::from(self.viewport_size.height)).abs();
        if dw > 0.5 || dh > 0.5 {
            self.viewport_size = size;
            cx.notify();
        }
    }

    fn set_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        let zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        if (zoom - self.zoom).abs() > 0.001 {
            self.zoom = zoom;
            cx.notify();
        }
    }

    fn zoom_by(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.set_zoom(self.zoom + delta, cx);
    }

    fn clamp_svg_to_limits(&mut self) {
        let max_w = self.limit_width_mm.max(MIN_SVG_SIZE_MM);
        let max_h = self.limit_height_mm.max(MIN_SVG_SIZE_MM);
        self.svg_size_mm.0 = self.svg_size_mm.0.clamp(MIN_SVG_SIZE_MM, max_w);
        self.svg_size_mm.1 = self.svg_size_mm.1.clamp(MIN_SVG_SIZE_MM, max_h);
        self.svg_origin_mm.0 = self
            .svg_origin_mm
            .0
            .clamp(0.0, (self.limit_width_mm - self.svg_size_mm.0).max(0.0));
        self.svg_origin_mm.1 = self
            .svg_origin_mm
            .1
            .clamp(0.0, (self.limit_height_mm - self.svg_size_mm.1).max(0.0));
    }

    fn clamp_tower_to_limits(&mut self) {
        self.tower_pos_mm.0 = self.tower_pos_mm.0.clamp(0.0, self.limit_width_mm.max(0.0));
        self.tower_pos_mm.1 = self.tower_pos_mm.1.clamp(0.0, self.limit_height_mm.max(0.0));
    }

    fn nudge_tower(&mut self, dx_mm: f32, dy_mm: f32, cx: &mut Context<Self>) {
        let before = self.tower_pos_mm;
        self.tower_pos_mm.0 += dx_mm;
        self.tower_pos_mm.1 += dy_mm;
        self.clamp_tower_to_limits();
        let sent_dx = self.tower_pos_mm.0 - before.0;
        let sent_dy = self.tower_pos_mm.1 - before.1;
        if (sent_dx.abs() > 1e-6 || sent_dy.abs() > 1e-6)
            && let Some(conn) = self.connection.as_ref()
        {
            if let Err(err) = conn.jog(sent_dx, sent_dy) {
                self.machine_status = SharedString::from(format!("Erro ao jog: {err}"));
                if let Some(conn) = self.connection.take() {
                    conn.disconnect();
                }
            }
        }
        cx.notify();
    }

    /// Volta o alvo (e a CNC, se conectada) para a origem 0×0 mm.
    fn reset_tower_home(&mut self, cx: &mut Context<Self>) {
        self.stop_tower_hold(cx);
        let dx = -self.tower_pos_mm.0;
        let dy = -self.tower_pos_mm.1;
        self.tower_pos_mm = (0.0, 0.0);
        if (dx.abs() > 1e-6 || dy.abs() > 1e-6)
            && let Some(conn) = self.connection.as_ref()
        {
            if let Err(err) = conn.jog(dx, dy) {
                self.machine_status = SharedString::from(format!("Erro ao ir à origem: {err}"));
                if let Some(conn) = self.connection.take() {
                    conn.disconnect();
                }
            }
        }
        cx.notify();
    }

    fn adjust_laser_power(&mut self, delta_pct: f32, cx: &mut Context<Self>) {
        self.laser_power_pct = (self.laser_power_pct + delta_pct)
            .clamp(MIN_LASER_POWER_PCT, MAX_LASER_POWER_PCT);
        cx.notify();
    }

    fn set_laser_power(&mut self, pct: f32, cx: &mut Context<Self>) {
        self.laser_power_pct = pct.clamp(MIN_LASER_POWER_PCT, MAX_LASER_POWER_PCT);
        cx.notify();
    }

    fn refresh_ports(&mut self, cx: &mut Context<Self>) {
        self.ports = grbl::list_ports();
        if let Some(selected) = &self.selected_port
            && !self.ports.iter().any(|p| &p.name == selected)
        {
            self.selected_port = self.ports.first().map(|p| p.name.clone());
        } else if self.selected_port.is_none() {
            self.selected_port = self.ports.first().map(|p| p.name.clone());
        }
        if self.connection.is_none() {
            self.machine_status = SharedString::from(format!(
                "Desconectado · {} porta(s)",
                self.ports.len()
            ));
        }
        cx.notify();
    }

    fn select_port(&mut self, name: String, cx: &mut Context<Self>) {
        self.selected_port = Some(name);
        cx.notify();
    }

    fn connect_machine(&mut self, cx: &mut Context<Self>) {
        let Some(port_name) = self.selected_port.clone() else {
            self.machine_status = SharedString::from("Selecione uma porta USB");
            cx.notify();
            return;
        };

        if let Some(prev) = self.connection.take() {
            prev.disconnect();
        }

        self.machine_status = SharedString::from(format!("Conectando a {port_name}…"));
        cx.notify();

        match GrblConnection::connect(&port_name) {
            Ok((conn, snapshot)) => {
                if let Some((x, y)) = snapshot.work_pos_mm {
                    self.tower_pos_mm = (x, y);
                    self.clamp_tower_to_limits();
                }
                self.laser_info = Some(snapshot.laser.clone());
                let laser = snapshot.laser.summary();
                self.machine_status = SharedString::from(format!(
                    "Conectado: {} · torre {:.1},{:.1} mm · {laser}",
                    conn.port_name, self.tower_pos_mm.0, self.tower_pos_mm.1
                ));
                self.connection = Some(conn);
            }
            Err(err) => {
                self.connection = None;
                self.laser_info = None;
                self.machine_status = SharedString::from(format!("Falha: {err}"));
            }
        }
        cx.notify();
    }

    fn disconnect_machine(&mut self, cx: &mut Context<Self>) {
        if let Some(conn) = self.connection.take() {
            conn.disconnect();
        }
        self.laser_info = None;
        self.engraving = false;
        self.machine_status = SharedString::from("Desconectado");
        cx.notify();
    }

    fn start_engraving(&mut self, cx: &mut Context<Self>) {
        if self.svg_path.is_none() {
            self.machine_status =
                SharedString::from("Importe um SVG para o grid antes de gravar");
            cx.notify();
            return;
        }
        if self.engraving {
            self.machine_status = SharedString::from("Gravação já em andamento");
            cx.notify();
            return;
        }
        let Some(conn) = self.connection.as_ref() else {
            self.machine_status =
                SharedString::from("Conecte a CNC antes de iniciar a gravação");
            cx.notify();
            return;
        };

        let laser = self.laser_info.clone().unwrap_or_default();
        let max_pct = self.laser_power_pct;
        let svg_path = self.svg_path.clone();

        let (lines, mode_label) = match svg_path.as_ref().and_then(|p| std::fs::read_to_string(p).ok())
        {
            Some(svg_text) => match svg_engrave::parse_svg_drawing(&svg_text) {
                Ok(drawing) => {
                    let n = drawing.strokes.len();
                    let gcode = build_engrave_gcode_from_drawing(
                        &drawing,
                        self.svg_origin_mm,
                        self.svg_size_mm,
                        &laser,
                        max_pct,
                    );
                    (gcode, format!("{n} traços · máx {max_pct:.0}%"))
                }
                Err(err) => {
                    let gcode = build_engrave_gcode_bbox(
                        self.svg_origin_mm,
                        self.svg_size_mm,
                        &laser,
                        max_pct,
                    );
                    (gcode, format!("fallback bbox ({err})"))
                }
            },
            None => {
                let gcode = build_engrave_gcode_bbox(
                    self.svg_origin_mm,
                    self.svg_size_mm,
                    &laser,
                    max_pct,
                );
                (gcode, "fallback bbox".into())
            }
        };
        let line_count = lines.len();
        let peak_s = power_pct_to_s(&laser, max_pct);
        let gcode_note = save_job_gcode(&lines)
            .map(|p| format!(" · gcode {}", p.display()))
            .unwrap_or_default();

        match conn.send_job(lines) {
            Ok(()) => {
                self.engraving = true;
                self.machine_status = SharedString::from(format!(
                    "Gravando 0/{line_count} · {mode_label} · M3 S≤{peak_s:.0}{gcode_note}"
                ));
                // Acompanha progresso até JobFinished (não libera o botão cedo).
                cx.spawn(async move |this, cx| {
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(200))
                            .await;
                        let done = this
                            .update(cx, |workspace, cx| {
                                workspace.poll_grbl_events(cx)
                            })
                            .ok()
                            .flatten();
                        if done == Some(true) {
                            break;
                        }
                    }
                })
                .detach();
            }
            Err(err) => {
                self.engraving = false;
                self.machine_status = SharedString::from(format!("Falha ao gravar: {err}"));
                if let Some(conn) = self.connection.take() {
                    conn.disconnect();
                }
            }
        }
        cx.notify();
    }

    fn cancel_engraving(&mut self, cx: &mut Context<Self>) {
        if let Some(conn) = self.connection.as_ref() {
            conn.cancel_job();
            self.machine_status = SharedString::from("A cancelar gravação…");
            cx.notify();
        }
    }

    /// Consome eventos da thread GRBL. Retorna `Some(true)` quando o job terminou.
    fn poll_grbl_events(&mut self, cx: &mut Context<Self>) -> Option<bool> {
        let Some(conn) = self.connection.as_ref() else {
            self.engraving = false;
            cx.notify();
            return Some(true);
        };
        let events = conn.poll_events();
        let mut finished = None;
        for ev in events {
            match ev {
                WorkerEvent::JobProgress { done, total } => {
                    self.machine_status =
                        SharedString::from(format!("Gravando {done}/{total} linhas…"));
                    cx.notify();
                }
                WorkerEvent::JobFinished { ok, detail } => {
                    self.engraving = false;
                    if ok {
                        // G-code termina em G0 X0 Y0 — alinha a torre na UI.
                        self.tower_pos_mm = (0.0, 0.0);
                    }
                    let log = std::env::temp_dir().join("cncgrbl_last_job.log");
                    self.machine_status = SharedString::from(if ok {
                        format!("{detail} · origem 0,0 · log {}", log.display())
                    } else {
                        format!(
                            "Gravação interrompida: {detail} · ver {}",
                            log.display()
                        )
                    });
                    cx.notify();
                    finished = Some(true);
                }
            }
        }
        finished
    }

    fn is_connected(&self) -> bool {
        self.connection.is_some()
    }

    fn connected_port(&self) -> Option<&str> {
        self.connection.as_ref().map(|c| c.port_name.as_str())
    }

    fn start_tower_hold(&mut self, dx_mm: f32, dy_mm: f32, cx: &mut Context<Self>) {
        self.tower_hold_generation = self.tower_hold_generation.wrapping_add(1);
        let generation = self.tower_hold_generation;
        self.nudge_tower(dx_mm, dy_mm, cx);

        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(TOWER_HOLD_INITIAL_MS))
                .await;

            loop {
                let cont = this
                    .update(cx, |workspace, cx| {
                        if workspace.tower_hold_generation != generation {
                            return false;
                        }
                        workspace.nudge_tower(dx_mm, dy_mm, cx);
                        true
                    })
                    .unwrap_or(false);
                if !cont {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(TOWER_HOLD_REPEAT_MS))
                    .await;
            }
        })
        .detach();
    }

    fn stop_tower_hold(&mut self, _cx: &mut Context<Self>) {
        self.tower_hold_generation = self.tower_hold_generation.wrapping_add(1);
    }

    fn set_limits(&mut self, width_mm: f32, height_mm: f32, cx: &mut Context<Self>) {
        self.limit_width_mm = width_mm.clamp(MIN_LIMIT_MM, MAX_LIMIT_MM);
        self.limit_height_mm = height_mm.clamp(MIN_LIMIT_MM, MAX_LIMIT_MM);
        self.clamp_svg_to_limits();
        self.clamp_tower_to_limits();
        cx.notify();
    }

    fn adjust_limit_width(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.limit_width_mm = (self.limit_width_mm + delta).clamp(MIN_LIMIT_MM, MAX_LIMIT_MM);
        self.clamp_svg_to_limits();
        self.clamp_tower_to_limits();
        cx.notify();
    }

    fn adjust_limit_height(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.limit_height_mm = (self.limit_height_mm + delta).clamp(MIN_LIMIT_MM, MAX_LIMIT_MM);
        self.clamp_svg_to_limits();
        self.clamp_tower_to_limits();
        cx.notify();
    }

    fn set_svg(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .map(|name| SharedString::from(name.to_owned()));
        self.svg_path = Some(path.into());
        let side = DEFAULT_SVG_SIZE_MM
            .min(self.limit_width_mm)
            .min(self.limit_height_mm)
            .max(MIN_SVG_SIZE_MM);
        self.svg_size_mm = (side, side);
        self.svg_origin_mm = (
            ((self.limit_width_mm - side) * 0.5).max(0.0),
            ((self.limit_height_mm - side) * 0.5).max(0.0),
        );
        self.svg_drag = None;
        self.file_menu_open = false;
        cx.notify();
    }

    fn begin_svg_move(&mut self, mouse: Point<Pixels>, cx: &mut Context<Self>) {
        self.svg_drag = Some(SvgDrag::Move(SvgMoveDrag {
            start_mouse: mouse,
            start_origin_mm: self.svg_origin_mm,
        }));
        cx.notify();
    }

    fn begin_svg_resize(
        &mut self,
        handle: SvgHandle,
        mouse: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.svg_drag = Some(SvgDrag::Resize(SvgResizeDrag {
            handle,
            start_mouse: mouse,
            start_origin_mm: self.svg_origin_mm,
            start_size_mm: self.svg_size_mm,
        }));
        cx.notify();
    }

    fn update_svg_drag(&mut self, mouse: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(drag) = self.svg_drag.as_ref() else {
            return;
        };

        let ppm = self.px_per_mm().max(0.001);
        let dx = f32::from(mouse.x - drag.start_mouse().x) / ppm;
        let dy = f32::from(mouse.y - drag.start_mouse().y) / ppm;
        let limit_w = self.limit_width_mm;
        let limit_h = self.limit_height_mm;

        match drag {
            SvgDrag::Move(drag) => {
                let mut ox = drag.start_origin_mm.0 + dx;
                let mut oy = drag.start_origin_mm.1 + dy;
                ox = ox.clamp(0.0, (limit_w - self.svg_size_mm.0).max(0.0));
                oy = oy.clamp(0.0, (limit_h - self.svg_size_mm.1).max(0.0));
                self.svg_origin_mm = (ox, oy);
            }
            SvgDrag::Resize(drag) => {
                let (sx, sy) = drag.start_origin_mm;
                let (sw, sh) = drag.start_size_mm;

                let (mut ox, mut oy, mut nw, mut nh) = match drag.handle {
                    SvgHandle::Se => (sx, sy, sw + dx, sh + dy),
                    SvgHandle::Sw => (sx + dx, sy, sw - dx, sh + dy),
                    SvgHandle::Ne => (sx, sy + dy, sw + dx, sh - dy),
                    SvgHandle::Nw => (sx + dx, sy + dy, sw - dx, sh - dy),
                };

                nw = nw.clamp(MIN_SVG_SIZE_MM, limit_w);
                nh = nh.clamp(MIN_SVG_SIZE_MM, limit_h);

                match drag.handle {
                    SvgHandle::Se => {}
                    SvgHandle::Sw => {
                        ox = sx + sw - nw;
                    }
                    SvgHandle::Ne => {
                        oy = sy + sh - nh;
                    }
                    SvgHandle::Nw => {
                        ox = sx + sw - nw;
                        oy = sy + sh - nh;
                    }
                }

                ox = ox.clamp(0.0, (limit_w - nw).max(0.0));
                oy = oy.clamp(0.0, (limit_h - nh).max(0.0));

                self.svg_origin_mm = (ox, oy);
                self.svg_size_mm = (nw, nh);
            }
        }

        cx.notify();
    }

    fn end_svg_drag(&mut self, cx: &mut Context<Self>) {
        if self.svg_drag.take().is_some() {
            cx.notify();
        }
    }

    fn import_svg(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Importar SVG".into()),
        });

        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else {
                return;
            };

            let Some(path) = paths.into_iter().next() else {
                return;
            };

            if !is_svg_path(&path) {
                eprintln!("Arquivo ignorado (não é SVG): {}", path.display());
                return;
            }

            let _ = this.update(cx, |workspace, cx| {
                workspace.set_svg(path, cx);
            });
        })
        .detach();
    }

    fn toggle_file_menu(&mut self, cx: &mut Context<Self>) {
        self.file_menu_open = !self.file_menu_open;
        cx.notify();
    }

    fn close_file_menu(&mut self, cx: &mut Context<Self>) {
        if self.file_menu_open {
            self.file_menu_open = false;
            cx.notify();
        }
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let file_menu_open = self.file_menu_open;
        let svg_path = self.svg_path.clone();
        let svg_origin_mm = self.svg_origin_mm;
        let svg_size_mm = self.svg_size_mm;
        let viewport_size = self.viewport_size;
        let zoom = self.zoom;
        let px_per_mm = self.px_per_mm();
        let content_size = self.content_size();
        let dragging = self.svg_drag.is_some();
        let moving = matches!(self.svg_drag, Some(SvgDrag::Move(_)));
        let limit_w = self.limit_width_mm;
        let limit_h = self.limit_height_mm;
        let tower_pos_mm = self.tower_pos_mm;
        let zoom_pct = (zoom * 100.0).round();
        let ports = self.ports.clone();
        let selected_port = self.selected_port.clone();
        let connected_port = self.connected_port().map(|s| s.to_owned());
        let machine_status = self.machine_status.clone();
        let laser_info = self.laser_info.clone();
        let is_connected = self.is_connected();
        let has_svg = self.svg_path.is_some();
        let engraving = self.engraving;
        let laser_power_pct = self.laser_power_pct;
        let status = match &self.file_name {
            Some(name) => format!(
                "SVG: {name}  —  X: {:.2} mm  Y: {:.2} mm  ·  {:.2} × {:.2} mm  ·  torre {:.1},{:.1} mm  ·  área {limit_w:.0}×{limit_h:.0} mm  ·  zoom {zoom_pct:.0}%  ·  {machine_status}",
                svg_origin_mm.0, svg_origin_mm.1, svg_size_mm.0, svg_size_mm.1,
                tower_pos_mm.0, tower_pos_mm.1
            ),
            None => format!(
                "Área de trabalho: {limit_w:.0} × {limit_h:.0} mm  ·  torre {:.1},{:.1} mm  ·  zoom {zoom_pct:.0}%  ·  {machine_status}",
                tower_pos_mm.0, tower_pos_mm.1
            ),
        };
        let decorations = window.window_decorations();
        let client_side = matches!(decorations, Decorations::Client { .. });
        let controls = window.window_controls();
        let is_maximized = window.is_maximized();

        if client_side {
            window.set_client_inset(RESIZE_EDGE);
        }

        div()
            .id("window-root")
            .relative()
            .size_full()
            .track_focus(&self.focus_handle)
            .bg(if client_side {
                gpui::transparent_black()
            } else {
                rgb(0x1e1e1e).into()
            })
            .text_color(rgb(0xe8e8e8))
            .on_action(cx.listener(|this, _: &ImportSvg, _window, cx| {
                this.import_svg(cx);
            }))
            .on_action(cx.listener(|this, _: &ZoomIn, _window, cx| {
                this.zoom_by(ZOOM_STEP, cx);
            }))
            .on_action(cx.listener(|this, _: &ZoomOut, _window, cx| {
                this.zoom_by(-ZOOM_STEP, cx);
            }))
            .on_action(cx.listener(|this, _: &ZoomReset, _window, cx| {
                this.set_zoom(DEFAULT_ZOOM, cx);
            }))
            .on_action(cx.listener(|this, _: &TowerUp, _window, cx| {
                this.nudge_tower(0.0, -TOWER_STEP_MM, cx);
            }))
            .on_action(cx.listener(|this, _: &TowerDown, _window, cx| {
                this.nudge_tower(0.0, TOWER_STEP_MM, cx);
            }))
            .on_action(cx.listener(|this, _: &TowerLeft, _window, cx| {
                this.nudge_tower(-TOWER_STEP_MM, 0.0, cx);
            }))
            .on_action(cx.listener(|this, _: &TowerRight, _window, cx| {
                this.nudge_tower(TOWER_STEP_MM, 0.0, cx);
            }))
            .on_action(cx.listener(|this, _: &TowerHome, _window, cx| {
                this.reset_tower_home(cx);
            }))
            .on_action(|_: &Quit, window, _cx| {
                window.remove_window();
            })
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.stop_tower_hold(cx);
                }),
            )
            .when(client_side, |el| {
                el.child(resize_overlay()).on_mouse_move(|_, window, _| {
                    window.refresh();
                })
            })
            .child(
                div()
                    .id("window-frame")
                    .relative()
                    .size_full()
                    .bg(rgb(0x1e1e1e))
                    .border_1()
                    .border_color(rgb(0x3c3c3c))
                    .when(client_side, |el| {
                        el.when(!is_maximized, |el| el.m(RESIZE_EDGE))
                            .on_mouse_move(|_, _, cx| cx.stop_propagation())
                    })
                    // Conteúdo primeiro; a titlebar é pintada por cima para o menu
                    // Arquivo ficar visível sobre a grid.
                    .child(
                        div()
                            .id("window-body")
                            .flex()
                            .flex_col()
                            .size_full()
                            .child(
                                div()
                                    .id("title-bar-spacer")
                                    .h(TITLEBAR_HEIGHT)
                                    .flex_shrink_0(),
                            )
                            .child(
                                div()
                                    .id("main-content")
                                    .flex()
                                    .flex_row()
                                    .flex_1()
                                    .min_h_0()
                                    .w_full()
                                    .child(
                                        div()
                                            .id("workspace")
                                            .relative()
                                            .flex_1()
                                            .min_w_0()
                                            .min_h_0()
                                            .child(viewport_sensor(cx))
                                            .child(
                                                div()
                                                    .id("workspace-scroll")
                                                    .size_full()
                                                    .overflow_scroll()
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _, cx| {
                                                            this.close_file_menu(cx)
                                                        }),
                                                    )
                                                    .on_mouse_move(cx.listener(
                                                        move |this,
                                                              ev: &gpui::MouseMoveEvent,
                                                              _,
                                                              cx| {
                                                            if this.svg_drag.is_some() {
                                                                this.update_svg_drag(
                                                                    ev.position,
                                                                    cx,
                                                                );
                                                            }
                                                        },
                                                    ))
                                                    .on_mouse_up(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _, cx| {
                                                            this.end_svg_drag(cx);
                                                            this.stop_tower_hold(cx);
                                                        }),
                                                    )
                                                    .on_scroll_wheel(cx.listener(
                                                        |this, ev: &gpui::ScrollWheelEvent, _, cx| {
                                                            if ev.modifiers.control
                                                                || ev.modifiers.platform
                                                            {
                                                                let delta = match ev.delta {
                                                                    gpui::ScrollDelta::Lines(p) => {
                                                                        p.y
                                                                    }
                                                                    gpui::ScrollDelta::Pixels(p) => {
                                                                        f32::from(p.y) / 40.0
                                                                    }
                                                                };
                                                                this.zoom_by(
                                                                    delta * ZOOM_STEP,
                                                                    cx,
                                                                );
                                                                cx.stop_propagation();
                                                            }
                                                        },
                                                    ))
                                                    .when(dragging && moving, |el| {
                                                        el.cursor(CursorStyle::ClosedHand)
                                                    })
                                                    .when(dragging && !moving, |el| {
                                                        el.cursor(
                                                            CursorStyle::ResizeUpLeftDownRight,
                                                        )
                                                    })
                                                    .child(work_area(
                                                        svg_path,
                                                        svg_origin_mm,
                                                        svg_size_mm,
                                                        tower_pos_mm,
                                                        viewport_size,
                                                        content_size,
                                                        px_per_mm,
                                                        zoom,
                                                        limit_w,
                                                        limit_h,
                                                        cx,
                                                    )),
                                            ),
                                    )
                                    .child(properties_panel(
                                        limit_w,
                                        limit_h,
                                        zoom,
                                        tower_pos_mm,
                                        ports,
                                        selected_port,
                                        connected_port,
                                        machine_status,
                                        laser_info,
                                        is_connected,
                                        has_svg,
                                        engraving,
                                        laser_power_pct,
                                        cx,
                                    )),
                            )
                            .child(status_bar(status)),
                    )
                    .child(
                        div()
                            .id("title-bar-layer")
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .child(title_bar(
                                file_menu_open,
                                client_side,
                                controls.minimize,
                                controls.maximize,
                                is_maximized,
                                cx,
                            )),
                    ),
            )
    }
}

fn status_bar(status: String) -> impl IntoElement {
    div()
        .id("status-bar")
        .flex()
        .flex_row()
        .items_center()
        .w_full()
        .h(px(28.0))
        .px_3()
        .bg(rgb(0x252525))
        .border_t_1()
        .border_color(rgb(0x3c3c3c))
        .text_xs()
        .text_color(rgb(0xa0a0a0))
        .child(status)
}

fn properties_panel(
    limit_w: f32,
    limit_h: f32,
    zoom: f32,
    tower_pos_mm: (f32, f32),
    ports: Vec<PortInfo>,
    selected_port: Option<String>,
    connected_port: Option<String>,
    machine_status: SharedString,
    laser_info: Option<LaserInfo>,
    is_connected: bool,
    has_svg: bool,
    engraving: bool,
    laser_power_pct: f32,
    cx: &mut Context<Workspace>,
) -> impl IntoElement {
    let zoom_pct = (zoom * 100.0).round();

    div()
        .id("properties-panel")
        .flex()
        .flex_col()
        .w(PROPERTIES_PANEL_WIDTH)
        .h_full()
        .bg(rgb(0x252525))
        .border_l_1()
        .border_color(rgb(0x3c3c3c))
        .child(
            div()
                .px_3()
                .py_2()
                .flex_shrink_0()
                .border_b_1()
                .border_color(rgb(0x3c3c3c))
                .text_sm()
                .text_color(rgb(0xe8e8e8))
                .child("Propriedades"),
        )
        .child(
            div()
                .id("properties-scroll")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .p_3()
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(0x8a8a8a))
                                .child("MÁQUINA CNC"),
                        )
                        .child(machine_controls(
                            ports,
                            selected_port,
                            connected_port,
                            machine_status,
                            laser_info.clone(),
                            is_connected,
                            cx,
                        ))
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(0x8a8a8a))
                                .child("ÁREA DE TRABALHO"),
                        )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .px_3()
                        .py_3()
                        .rounded_md()
                        .bg(rgb(0x2b2b2b))
                        .border_1()
                        .border_color(rgb(0x3c3c3c))
                        .child(
                            div()
                                .text_sm()
                                .text_color(rgb(0xc8c8c8))
                                .child("Limites (mm)"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(0x8a8a8a))
                                .child("Predefinições"),
                        )
                        .child(work_area_presets(limit_w, limit_h, cx))
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(0x8a8a8a))
                                .child("Personalizado"),
                        )
                        .child(limit_control("Largura (X)", limit_w, true, cx))
                        .child(limit_control("Altura (Y)", limit_h, false, cx))
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(0x6a6a6a))
                                .child(format!("Área útil: {limit_w:.0} × {limit_h:.0} mm")),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(0x8a8a8a))
                        .child("TORRE CNC"),
                )
                .child(tower_controls(tower_pos_mm, cx))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(0x8a8a8a))
                        .child("GRAVAÇÃO"),
                )
                .child(engrave_controls(
                    has_svg,
                    is_connected,
                    engraving,
                    laser_power_pct,
                    laser_info.clone(),
                    cx,
                ))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(0x8a8a8a))
                        .child("VISUALIZAÇÃO"),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .px_3()
                        .py_3()
                        .rounded_md()
                        .bg(rgb(0x2b2b2b))
                        .border_1()
                        .border_color(rgb(0x3c3c3c))
                        .child(
                            div()
                                .text_sm()
                                .text_color(rgb(0xc8c8c8))
                                .child("Zoom"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(step_button("zoom-out".into(), "−", cx, |this, cx| {
                                    this.zoom_by(-ZOOM_STEP, cx);
                                }))
                                .child(
                                    div()
                                        .flex_1()
                                        .px_2()
                                        .py_1()
                                        .rounded_sm()
                                        .bg(rgb(0x1e1e1e))
                                        .border_1()
                                        .border_color(rgb(0x4a4a4a))
                                        .text_sm()
                                        .text_color(rgb(0xe8e8e8))
                                        .flex()
                                        .justify_center()
                                        .child(format!("{zoom_pct:.0}%")),
                                )
                                .child(step_button("zoom-in".into(), "+", cx, |this, cx| {
                                    this.zoom_by(ZOOM_STEP, cx);
                                })),
                        )
                        .child(
                            div()
                                .id("zoom-reset")
                                .px_2()
                                .py_1()
                                .rounded_sm()
                                .bg(rgb(0x3d3d3d))
                                .hover(|el| el.bg(rgb(0x4a4a4a)))
                                .cursor_pointer()
                                .text_xs()
                                .flex()
                                .justify_center()
                                .child("Resetar 100%")
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        this.set_zoom(DEFAULT_ZOOM, cx);
                                    }),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(0x6a6a6a))
                                .child("Ctrl + scroll para zoom"),
                        ),
                ),
                ),
        )
}

fn viewport_sensor(cx: &mut Context<Workspace>) -> impl IntoElement {
    let workspace = cx.weak_entity();

    canvas(
        move |bounds, _, cx| {
            // Desconta réguas do viewport medido.
            let measured = size(
                (bounds.size.width - RULER_SIZE).max(px(1.0)),
                (bounds.size.height - RULER_SIZE).max(px(1.0)),
            );
            let entity = workspace.clone();
            cx.defer(move |cx| {
                let _ = entity.update(cx, |this, cx| {
                    this.set_viewport_size(measured, cx);
                });
            });
        },
        |_, _, _, _| {},
    )
    .size_full()
    .absolute()
    .inset_0()
}

fn work_area_presets(
    limit_w: f32,
    limit_h: f32,
    cx: &mut Context<Workspace>,
) -> impl IntoElement {
    div()
        .id("work-area-presets")
        .flex()
        .flex_row()
        .flex_wrap()
        .gap_1()
        .children(WORK_AREA_PRESETS_MM.into_iter().map(|side| {
            let selected =
                (limit_w - side).abs() < 0.01 && (limit_h - side).abs() < 0.01;
            let label = format!("{side:.0}×{side:.0}");
            div()
                .id(SharedString::from(format!("preset-{side:.0}")))
                .px_2()
                .py_1()
                .rounded_sm()
                .bg(if selected {
                    rgb(0x3b82f6)
                } else {
                    rgb(0x3d3d3d)
                })
                .hover(|el| {
                    if selected {
                        el
                    } else {
                        el.bg(rgb(0x4a4a4a))
                    }
                })
                .cursor_pointer()
                .text_xs()
                .text_color(rgb(0xe8e8e8))
                .child(label)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &gpui::MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.set_limits(side, side, cx);
                    }),
                )
        }))
}

fn limit_control(
    label: &'static str,
    value: f32,
    is_width: bool,
    cx: &mut Context<Workspace>,
) -> impl IntoElement {
    let id_prefix = if is_width { "limit-w" } else { "limit-h" };

    div()
        .id(id_prefix)
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_xs()
                .text_color(rgb(0x8a8a8a))
                .child(label),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(step_button(
                    format!("{id_prefix}-dec"),
                    "−",
                    cx,
                    move |this, cx| {
                        if is_width {
                            this.adjust_limit_width(-LIMIT_STEP_MM, cx);
                        } else {
                            this.adjust_limit_height(-LIMIT_STEP_MM, cx);
                        }
                    },
                ))
                .child(
                    div()
                        .flex_1()
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .bg(rgb(0x1e1e1e))
                        .border_1()
                        .border_color(rgb(0x4a4a4a))
                        .text_sm()
                        .text_color(rgb(0xe8e8e8))
                        .flex()
                        .justify_center()
                        .child(format!("{value:.0}")),
                )
                .child(step_button(
                    format!("{id_prefix}-inc"),
                    "+",
                    cx,
                    move |this, cx| {
                        if is_width {
                            this.adjust_limit_width(LIMIT_STEP_MM, cx);
                        } else {
                            this.adjust_limit_height(LIMIT_STEP_MM, cx);
                        }
                    },
                )),
        )
}

fn step_button(
    id: String,
    label: &'static str,
    cx: &mut Context<Workspace>,
    on_click: impl Fn(&mut Workspace, &mut Context<Workspace>) + 'static,
) -> impl IntoElement {
    div()
        .id(SharedString::from(id))
        .w(px(28.0))
        .h(px(28.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded_sm()
        .bg(rgb(0x3d3d3d))
        .hover(|el| el.bg(rgb(0x4a4a4a)))
        .cursor_pointer()
        .text_sm()
        .child(label)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _: &gpui::MouseDownEvent, _, cx| {
                cx.stop_propagation();
                on_click(this, cx);
            }),
        )
}

fn machine_controls(
    ports: Vec<PortInfo>,
    selected_port: Option<String>,
    connected_port: Option<String>,
    machine_status: SharedString,
    laser_info: Option<LaserInfo>,
    is_connected: bool,
    cx: &mut Context<Workspace>,
) -> impl IntoElement {
    let status_color = if is_connected {
        rgb(0x4ade80)
    } else if machine_status.as_ref().starts_with("Falha")
        || machine_status.as_ref().starts_with("Erro")
    {
        rgb(0xf87171)
    } else {
        rgb(0x8a8a8a)
    };
    let laser_line = laser_info.as_ref().map(|info| {
        let max = info
            .max_s
            .map(|v| format!("{v:.0}"))
            .unwrap_or_else(|| "—".into());
        let min = info
            .min_s
            .map(|v| format!("{v:.0}"))
            .unwrap_or_else(|| "—".into());
        let cur = info
            .current_s
            .map(|v| format!("{v:.0}"))
            .unwrap_or_else(|| "0".into());
        let pct = match (info.current_s, info.max_s) {
            (Some(c), Some(m)) if m > 0.0 => format!(" ({:.0}%)", 100.0 * c / m),
            _ => String::new(),
        };
        let mode = match info.laser_mode {
            Some(true) => "Modo laser ON",
            Some(false) => "Modo spindle",
            None => "Modo desconhecido",
        };
        format!("Laser: S atual {cur}{pct} · máx {max} · mín {min} · {mode}")
    });

    div()
        .flex()
        .flex_col()
        .gap_2()
        .px_3()
        .py_3()
        .rounded_md()
        .bg(rgb(0x2b2b2b))
        .border_1()
        .border_color(rgb(0x3c3c3c))
        .child(
            div()
                .text_sm()
                .text_color(rgb(0xc8c8c8))
                .child("Porta USB"),
        )
        .child(
            div()
                .id("port-list")
                .flex()
                .flex_col()
                .gap_1()
                .max_h(px(120.0))
                .overflow_y_scroll()
                // Impede que o scroll da lista propague para o painel de propriedades.
                .on_scroll_wheel(cx.listener(
                    |_this, _: &gpui::ScrollWheelEvent, _, cx| {
                        cx.stop_propagation();
                    },
                ))
                .children(if ports.is_empty() {
                    vec![div()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .text_color(rgb(0x6a6a6a))
                        .child("Nenhuma porta encontrada")
                        .into_any_element()]
                } else {
                    ports
                        .into_iter()
                        .map(|port| {
                            let name = port.name.clone();
                            let selected = selected_port.as_deref() == Some(name.as_str());
                            let connected = connected_port.as_deref() == Some(name.as_str());
                            let label = if connected {
                                format!("● {}", port.label)
                            } else {
                                port.label
                            };
                            div()
                                .id(SharedString::from(format!("port-{name}")))
                                .px_2()
                                .py_1()
                                .rounded_sm()
                                .bg(if connected {
                                    rgb(0x14532d)
                                } else if selected {
                                    rgb(0x3b82f6)
                                } else {
                                    rgb(0x1e1e1e)
                                })
                                .hover(|el| el.bg(rgb(0x4a4a4a)))
                                .cursor_pointer()
                                .text_xs()
                                .text_color(rgb(0xe8e8e8))
                                .child(label)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _: &gpui::MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        this.select_port(name.clone(), cx);
                                    }),
                                )
                                .into_any_element()
                        })
                        .collect()
                }),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap_1()
                .child(
                    div()
                        .id("port-refresh")
                        .flex_1()
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .bg(rgb(0x3d3d3d))
                        .hover(|el| el.bg(rgb(0x4a4a4a)))
                        .cursor_pointer()
                        .text_xs()
                        .flex()
                        .justify_center()
                        .child("Atualizar")
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.refresh_ports(cx);
                            }),
                        ),
                )
                .child(
                    div()
                        .id("port-connect")
                        .flex_1()
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .bg(if is_connected {
                            rgb(0x2a2a2a)
                        } else {
                            rgb(0x166534)
                        })
                        .when(!is_connected, |el| el.hover(|el| el.bg(rgb(0x15803d))))
                        .cursor_pointer()
                        .text_xs()
                        .flex()
                        .justify_center()
                        .child("Conectar")
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                if !this.is_connected() {
                                    this.connect_machine(cx);
                                }
                            }),
                        ),
                )
                .child(
                    div()
                        .id("port-disconnect")
                        .flex_1()
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .bg(if is_connected {
                            rgb(0x7f1d1d)
                        } else {
                            rgb(0x2a2a2a)
                        })
                        .when(is_connected, |el| el.hover(|el| el.bg(rgb(0x991b1b))))
                        .cursor_pointer()
                        .text_xs()
                        .flex()
                        .justify_center()
                        .child("Desconectar")
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.disconnect_machine(cx);
                            }),
                        ),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(status_color)
                .child(machine_status),
        )
        .when_some(laser_line, |el, line| {
            el.child(
                div()
                    .text_xs()
                    .text_color(rgb(0xfbbf24))
                    .child(line),
            )
        })
}

fn tower_hold_button(
    id: &'static str,
    label: &'static str,
    dx_mm: f32,
    dy_mm: f32,
    cx: &mut Context<Workspace>,
) -> impl IntoElement {
    div()
        .id(id)
        .w(px(28.0))
        .h(px(28.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded_sm()
        .bg(rgb(0x3d3d3d))
        .hover(|el| el.bg(rgb(0x4a4a4a)))
        .cursor_pointer()
        .text_sm()
        .child(label)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _: &gpui::MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.start_tower_hold(dx_mm, dy_mm, cx);
            }),
        )
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.stop_tower_hold(cx);
            }),
        )
}

fn engrave_controls(
    has_svg: bool,
    is_connected: bool,
    engraving: bool,
    laser_power_pct: f32,
    laser_info: Option<LaserInfo>,
    cx: &mut Context<Workspace>,
) -> impl IntoElement {
    let can_start = has_svg && is_connected && !engraving;
    let laser = laser_info.unwrap_or_default();
    let power_s = power_pct_to_s(&laser, laser_power_pct);
    let max_s = laser.max_s.unwrap_or(1000.0);
    let hint = if !has_svg {
        "Importe um SVG para habilitar a gravação"
    } else if !is_connected {
        "Conecte a CNC para iniciar"
    } else if engraving {
        "Gravação em andamento…"
    } else {
        "Segue os traços do SVG; cores escuras = mais potência (até o % definido)"
    };

    div()
        .flex()
        .flex_col()
        .gap_2()
        .px_3()
        .py_3()
        .rounded_md()
        .bg(rgb(0x2b2b2b))
        .border_1()
        .border_color(rgb(0x3c3c3c))
        .child(
            div()
                .text_sm()
                .text_color(rgb(0xc8c8c8))
                .child("Potência do laser"),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(step_button(
                    "laser-power-dec".into(),
                    "−",
                    cx,
                    |this, cx| {
                        this.adjust_laser_power(-LASER_POWER_STEP_PCT, cx);
                    },
                ))
                .child(
                    div()
                        .flex_1()
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .bg(rgb(0x1e1e1e))
                        .border_1()
                        .border_color(rgb(0x4a4a4a))
                        .text_sm()
                        .text_color(rgb(0xe8e8e8))
                        .flex()
                        .justify_center()
                        .child(format!("{laser_power_pct:.0}%")),
                )
                .child(step_button(
                    "laser-power-inc".into(),
                    "+",
                    cx,
                    |this, cx| {
                        this.adjust_laser_power(LASER_POWER_STEP_PCT, cx);
                    },
                )),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap_1()
                .children([10.0_f32, 25.0, 50.0, 75.0, 100.0].into_iter().map(|pct| {
                    let selected = (laser_power_pct - pct).abs() < 0.1;
                    div()
                        .id(SharedString::from(format!("laser-preset-{pct:.0}")))
                        .flex_1()
                        .px_1()
                        .py_1()
                        .rounded_sm()
                        .bg(if selected {
                            rgb(0xb45309)
                        } else {
                            rgb(0x3d3d3d)
                        })
                        .hover(|el| {
                            if selected {
                                el
                            } else {
                                el.bg(rgb(0x4a4a4a))
                            }
                        })
                        .cursor_pointer()
                        .text_xs()
                        .flex()
                        .justify_center()
                        .child(format!("{pct:.0}%"))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _: &gpui::MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.set_laser_power(pct, cx);
                            }),
                        )
                })),
        )
        .child(
            div()
                .text_xs()
                .text_color(rgb(0xfbbf24))
                .child(format!("S {power_s:.0} / {max_s:.0}")),
        )
        .child(
            div()
                .text_sm()
                .text_color(rgb(0xc8c8c8))
                .child("Job a laser"),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap_2()
                .child(
                    div()
                        .id("engrave-start")
                        .flex_1()
                        .px_2()
                        .py_2()
                        .rounded_sm()
                        .bg(if can_start {
                            rgb(0xb45309)
                        } else if engraving {
                            rgb(0x3d3d3d)
                        } else {
                            rgb(0x2a2a2a)
                        })
                        .when(can_start, |el| el.hover(|el| el.bg(rgb(0xd97706))))
                        .when(can_start, |el| el.cursor_pointer())
                        .text_sm()
                        .text_color(if can_start {
                            rgb(0xffffff)
                        } else {
                            rgb(0x6a6a6a)
                        })
                        .flex()
                        .justify_center()
                        .child(if engraving {
                            "Gravando…"
                        } else {
                            "Iniciar gravação"
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _: &gpui::MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                if can_start {
                                    this.start_engraving(cx);
                                }
                            }),
                        ),
                )
                .when(engraving, |row| {
                    row.child(
                        div()
                            .id("engrave-cancel")
                            .px_2()
                            .py_2()
                            .rounded_sm()
                            .bg(rgb(0x7f1d1d))
                            .hover(|el| el.bg(rgb(0x991b1b)))
                            .cursor_pointer()
                            .text_sm()
                            .text_color(rgb(0xffffff))
                            .flex()
                            .justify_center()
                            .child("Cancelar")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.cancel_engraving(cx);
                                }),
                            ),
                    )
                }),
        )
        .child(
            div()
                .text_xs()
                .text_color(rgb(0x6a6a6a))
                .child(hint),
        )
}

fn tower_controls(
    tower_pos_mm: (f32, f32),
    cx: &mut Context<Workspace>,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_3()
        .px_3()
        .py_3()
        .rounded_md()
        .bg(rgb(0x2b2b2b))
        .border_1()
        .border_color(rgb(0x3c3c3c))
        .child(
            div()
                .text_sm()
                .text_color(rgb(0xc8c8c8))
                .child("Posição do alvo"),
        )
        .child(
            div()
                .flex()
                .justify_center()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_1()
                        .child(tower_hold_button(
                            "tower-up",
                            "↑",
                            0.0,
                            -TOWER_STEP_MM,
                            cx,
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .child(tower_hold_button(
                                    "tower-left",
                                    "←",
                                    -TOWER_STEP_MM,
                                    0.0,
                                    cx,
                                ))
                                .child(
                                    div()
                                        .w(px(52.0))
                                        .px_1()
                                        .py_1()
                                        .rounded_sm()
                                        .bg(rgb(0x1e1e1e))
                                        .border_1()
                                        .border_color(rgb(0x4a4a4a))
                                        .text_xs()
                                        .text_color(rgb(0xe8e8e8))
                                        .flex()
                                        .justify_center()
                                        .child(format!(
                                            "{:.0},{:.0}",
                                            tower_pos_mm.0, tower_pos_mm.1
                                        )),
                                )
                                .child(tower_hold_button(
                                    "tower-right",
                                    "→",
                                    TOWER_STEP_MM,
                                    0.0,
                                    cx,
                                )),
                        )
                        .child(tower_hold_button(
                            "tower-down",
                            "↓",
                            0.0,
                            TOWER_STEP_MM,
                            cx,
                        )),
                ),
        )
        .child(
            div()
                .id("tower-home")
                .px_2()
                .py_1()
                .rounded_sm()
                .bg(rgb(0x3d3d3d))
                .hover(|el| el.bg(rgb(0x4a4a4a)))
                .cursor_pointer()
                .text_xs()
                .flex()
                .justify_center()
                .child("Resetar origem 0×0")
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.reset_tower_home(cx);
                    }),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(rgb(0x6a6a6a))
                .child(format!(
                    "X {:.1} mm · Y {:.1} mm  (passo {TOWER_STEP_MM:.0} mm · Home = 0×0)",
                    tower_pos_mm.0, tower_pos_mm.1
                )),
        )
}

fn work_area(
    svg_path: Option<Arc<Path>>,
    svg_origin_mm: (f32, f32),
    svg_size_mm: (f32, f32),
    tower_pos_mm: (f32, f32),
    viewport_size: Size<Pixels>,
    content_size: Size<Pixels>,
    px_per_mm: f32,
    zoom: f32,
    limit_w: f32,
    limit_h: f32,
    cx: &mut Context<Workspace>,
) -> impl IntoElement {
    let world_w = content_size.width.max(viewport_size.width) + RULER_SIZE;
    let world_h = content_size.height.max(viewport_size.height) + RULER_SIZE;
    let zoomed_out = zoom < 0.999;

    div()
        .id("work-world")
        .flex()
        .items_center()
        .justify_center()
        .w(world_w)
        .h(world_h)
        .bg(rgb(0x1a1a1a))
        .child(
            div()
                .id("work-area")
                .flex()
                .flex_col()
                .w(content_size.width + RULER_SIZE)
                .h(content_size.height + RULER_SIZE)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .w_full()
                        .child(
                            div()
                                .id("ruler-corner")
                                .size(RULER_SIZE)
                                .flex_shrink_0()
                                .bg(rgb(0x2b2b2b))
                                .border_1()
                                .border_color(rgb(0x3c3c3c))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_xs()
                                .text_color(rgb(0x8a8a8a))
                                .child("mm"),
                        )
                        .child(horizontal_ruler(limit_w, content_size.width)),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(vertical_ruler(limit_h, content_size.height))
                        .child(position_grid(
                            svg_path,
                            svg_origin_mm,
                            svg_size_mm,
                            tower_pos_mm,
                            content_size,
                            px_per_mm,
                            zoomed_out,
                            limit_w,
                            limit_h,
                            cx,
                        )),
                ),
        )
}

fn horizontal_ruler(limit_mm: f32, axis_px: Pixels) -> impl IntoElement {
    let labels = ruler_labels(limit_mm, axis_px, true);

    div()
        .id("ruler-h")
        .relative()
        .flex_1()
        .min_w_0()
        .h(RULER_SIZE)
        .bg(rgb(0x2b2b2b))
        .border_1()
        .border_color(rgb(0x3c3c3c))
        .overflow_hidden()
        .child(
            canvas(
                move |_, _, _| limit_mm,
                move |bounds, limit, window, _| paint_horizontal_ruler(bounds, limit, window),
            )
            .size_full()
            .absolute()
            .inset_0(),
        )
        .children(labels)
}

fn vertical_ruler(limit_mm: f32, axis_px: Pixels) -> impl IntoElement {
    let labels = ruler_labels(limit_mm, axis_px, false);

    div()
        .id("ruler-v")
        .relative()
        .w(RULER_SIZE)
        .flex_shrink_0()
        .h_full()
        .bg(rgb(0x2b2b2b))
        .border_1()
        .border_color(rgb(0x3c3c3c))
        .overflow_hidden()
        .child(
            canvas(
                move |_, _, _| limit_mm,
                move |bounds, limit, window, _| paint_vertical_ruler(bounds, limit, window),
            )
            .size_full()
            .absolute()
            .inset_0(),
        )
        .children(labels)
}

fn ruler_labels(limit_mm: f32, axis_px: Pixels, horizontal: bool) -> Vec<gpui::AnyElement> {
    let step = ruler_label_step(limit_mm);
    let mut labels = Vec::new();
    let mut value = 0.0_f32;

    while value <= limit_mm + 0.001 {
        let ratio = if limit_mm > 0.0 { value / limit_mm } else { 0.0 };
        let text = format!("{value:.0}");

        let label = if horizontal {
            let x = axis_px * ratio;
            div()
                .id(SharedString::from(format!("rh-{value:.0}")))
                .absolute()
                .left(x - px(10.0))
                .top(px(2.0))
                .w(px(20.0))
                .flex()
                .justify_center()
                .text_xs()
                .text_color(rgb(0xb0b0b0))
                .child(text)
                .into_any_element()
        } else {
            let y = axis_px * ratio;
            div()
                .id(SharedString::from(format!("rv-{value:.0}")))
                .absolute()
                .top(y - px(7.0))
                .left(px(1.0))
                .w(RULER_SIZE - px(4.0))
                .flex()
                .justify_center()
                .text_xs()
                .text_color(rgb(0xb0b0b0))
                .child(text)
                .into_any_element()
        };

        labels.push(label);
        value += step;
    }

    labels
}

fn ruler_label_step(limit_mm: f32) -> f32 {
    if limit_mm <= 20.0 {
        5.0
    } else if limit_mm <= 50.0 {
        10.0
    } else if limit_mm <= 100.0 {
        20.0
    } else if limit_mm <= 250.0 {
        50.0
    } else {
        100.0
    }
}

fn paint_horizontal_ruler(bounds: Bounds<Pixels>, limit_mm: f32, window: &mut Window) {
    if limit_mm <= 0.0 {
        return;
    }

    let px_per_mm = f32::from(bounds.size.width) / limit_mm;
    let major_every = ruler_label_step(limit_mm);
    let minor_every = (major_every / 5.0).max(1.0);
    let bottom = bounds.origin.y + bounds.size.height;

    let mut mm = 0.0_f32;
    while mm <= limit_mm + 0.001 {
        let x = bounds.origin.x + px(mm * px_per_mm);
        let is_major = (mm % major_every).abs() < 0.001 || (mm - limit_mm).abs() < 0.001;
        let is_minor = (mm % minor_every).abs() < 0.001;
        if !is_major && !is_minor {
            mm += 0.5;
            continue;
        }

        let tick_h = if is_major {
            f32::from(RULER_SIZE) * 0.55
        } else {
            f32::from(RULER_SIZE) * 0.3
        };
        stroke_line(
            window,
            point(x, bottom - px(tick_h)),
            point(x, bottom),
            if is_major {
                rgb(0xc0c0c0)
            } else {
                rgb(0x6a6a6a)
            },
        );
        mm += minor_every;
    }
}

fn paint_vertical_ruler(bounds: Bounds<Pixels>, limit_mm: f32, window: &mut Window) {
    if limit_mm <= 0.0 {
        return;
    }

    let px_per_mm = f32::from(bounds.size.height) / limit_mm;
    let major_every = ruler_label_step(limit_mm);
    let minor_every = (major_every / 5.0).max(1.0);
    let right = bounds.origin.x + bounds.size.width;

    let mut mm = 0.0_f32;
    while mm <= limit_mm + 0.001 {
        let y = bounds.origin.y + px(mm * px_per_mm);
        let is_major = (mm % major_every).abs() < 0.001 || (mm - limit_mm).abs() < 0.001;
        let is_minor = (mm % minor_every).abs() < 0.001;
        if !is_major && !is_minor {
            mm += 0.5;
            continue;
        }

        let tick_w = if is_major {
            f32::from(RULER_SIZE) * 0.55
        } else {
            f32::from(RULER_SIZE) * 0.3
        };
        stroke_line(
            window,
            point(right - px(tick_w), y),
            point(right, y),
            if is_major {
                rgb(0xc0c0c0)
            } else {
                rgb(0x6a6a6a)
            },
        );
        mm += minor_every;
    }
}

fn title_bar(
    file_menu_open: bool,
    client_side: bool,
    show_minimize: bool,
    show_maximize: bool,
    is_maximized: bool,
    cx: &mut Context<Workspace>,
) -> impl IntoElement {
    div()
        .id("title-bar")
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .h(TITLEBAR_HEIGHT)
        .pl_2()
        .pr_1()
        .bg(rgb(0x2b2b2b))
        .border_b_1()
        .border_color(rgb(0x3c3c3c))
        .when(client_side, |el| {
            el.on_mouse_down(MouseButton::Left, |event, window, cx| {
                // Só inicia move se o clique não for em controles/menus
                // (filhos chamam stop_propagation).
                if event.click_count > 1 {
                    window.zoom_window();
                } else {
                    window.start_window_move();
                }
                cx.stop_propagation();
            })
            .on_mouse_down(MouseButton::Right, |event, window, cx| {
                window.show_window_menu(event.position);
                cx.stop_propagation();
            })
        })
        .child(file_menu(file_menu_open, cx))
        .child(
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(rgb(0xc8c8c8))
                .child(format!("{APP_NAME}  v{APP_VERSION}")),
        )
        .when(client_side, |el| {
            el.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .when(show_minimize, |el| {
                        el.child(window_button("minimize", "─", rgb(0x3d3d3d), |window, _| {
                            window.minimize_window();
                        }))
                    })
                    .when(show_maximize, |el| {
                        el.child(window_button(
                            "maximize",
                            if is_maximized { "❐" } else { "□" },
                            rgb(0x3d3d3d),
                            |window, _| {
                                window.zoom_window();
                            },
                        ))
                    })
                    .child(window_button("close", "✕", rgb(0xc42b1c), |window, _| {
                        window.remove_window();
                    })),
            )
        })
}

fn file_menu(file_menu_open: bool, cx: &mut Context<Workspace>) -> impl IntoElement {
    div()
        .id("file-menu")
        .relative()
        .child(
            div()
                .id("file-menu-button")
                .px_3()
                .py_1()
                .rounded_sm()
                .text_sm()
                .cursor_pointer()
                .when(file_menu_open, |el| el.bg(rgb(0x3d3d3d)))
                .hover(|el| el.bg(rgb(0x3d3d3d)))
                .child("Arquivo")
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.toggle_file_menu(cx);
                    }),
                ),
        )
        .when(file_menu_open, |el| {
            el.child(
                div()
                    .id("file-menu-dropdown")
                    .absolute()
                    .top_full()
                    .left_0()
                    .mt_1()
                    .min_w(px(180.0))
                    .py_1()
                    .bg(rgb(0x2b2b2b))
                    .border_1()
                    .border_color(rgb(0x4a4a4a))
                    .rounded_md()
                    .shadow_md()
                    .occlude()
                    .child(menu_item("import-item", "Importar...", cx, |this, cx| {
                        this.import_svg(cx);
                    }))
                    .child(div().h(px(1.0)).my_1().mx_2().bg(rgb(0x4a4a4a)))
                    .child(menu_item("close-item", "Fechar", cx, |_this, cx| {
                        cx.quit();
                    })),
            )
        })
}

fn window_button(
    id: &'static str,
    label: &'static str,
    hover_color: gpui::Rgba,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .w(px(40.0))
        .h(px(28.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded_sm()
        .text_sm()
        .cursor_pointer()
        .hover(move |el| el.bg(hover_color))
        .child(label)
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            on_click(window, cx);
        })
}

fn menu_item(
    id: &'static str,
    label: &'static str,
    cx: &mut Context<Workspace>,
    on_click: impl Fn(&mut Workspace, &mut Context<Workspace>) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px_3()
        .py_1()
        .text_sm()
        .cursor_pointer()
        .hover(|el| el.bg(rgb(0x3d3d3d)))
        .child(label)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _: &gpui::MouseDownEvent, _, cx| {
                cx.stop_propagation();
                on_click(this, cx);
            }),
        )
}

fn resize_overlay() -> impl IntoElement {
    div()
        .id("resize-overlay")
        .size_full()
        .absolute()
        .inset_0()
        .child(
            canvas(
                |_bounds, window, _cx| {
                    window.insert_hitbox(
                        Bounds::new(
                            point(px(0.0), px(0.0)),
                            window.window_bounds().get_bounds().size,
                        ),
                        HitboxBehavior::Normal,
                    )
                },
                move |_bounds, hitbox, window, _cx| {
                    let mouse = window.mouse_position();
                    let size = window.window_bounds().get_bounds().size;
                    let Some(edge) = resize_edge(mouse, RESIZE_EDGE, size) else {
                        return;
                    };
                    window.set_cursor_style(
                        match edge {
                            ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
                            ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
                            ResizeEdge::TopLeft | ResizeEdge::BottomRight => {
                                CursorStyle::ResizeUpLeftDownRight
                            }
                            ResizeEdge::TopRight | ResizeEdge::BottomLeft => {
                                CursorStyle::ResizeUpRightDownLeft
                            }
                        },
                        &hitbox,
                    );
                },
            )
            .size_full(),
        )
        .on_mouse_down(MouseButton::Left, move |e, window, cx| {
            let size = window.window_bounds().get_bounds().size;
            if let Some(edge) = resize_edge(e.position, RESIZE_EDGE, size) {
                window.start_window_resize(edge);
                cx.stop_propagation();
            }
        })
}

fn resize_edge(pos: Point<Pixels>, edge: Pixels, size: Size<Pixels>) -> Option<ResizeEdge> {
    let at_top = pos.y < edge;
    let at_bottom = pos.y > size.height - edge;
    let at_left = pos.x < edge;
    let at_right = pos.x > size.width - edge;

    match (at_top, at_bottom, at_left, at_right) {
        (true, _, true, _) => Some(ResizeEdge::TopLeft),
        (true, _, _, true) => Some(ResizeEdge::TopRight),
        (_, true, true, _) => Some(ResizeEdge::BottomLeft),
        (_, true, _, true) => Some(ResizeEdge::BottomRight),
        (true, _, _, _) => Some(ResizeEdge::Top),
        (_, true, _, _) => Some(ResizeEdge::Bottom),
        (_, _, true, _) => Some(ResizeEdge::Left),
        (_, _, _, true) => Some(ResizeEdge::Right),
        _ => None,
    }
}

fn position_grid(
    svg_path: Option<Arc<Path>>,
    svg_origin_mm: (f32, f32),
    svg_size_mm: (f32, f32),
    tower_pos_mm: (f32, f32),
    content_size: Size<Pixels>,
    px_per_mm: f32,
    zoomed_out: bool,
    limit_w: f32,
    limit_h: f32,
    cx: &mut Context<Workspace>,
) -> impl IntoElement {
    let border_color = if zoomed_out {
        rgb(0xf59e0b)
    } else {
        rgb(0x555555)
    };

    div()
        .id("position-grid")
        .relative()
        .w(content_size.width)
        .h(content_size.height)
        .border_2()
        .border_color(border_color)
        .bg(rgb(0x252525))
        .overflow_hidden()
        .child(
            canvas(
                move |_, _, _| (limit_w, limit_h, zoomed_out),
                move |bounds, state, window, _| {
                    paint_grid(bounds, state.0, state.1, state.2, window)
                },
            )
            .size_full()
            .absolute()
            .inset_0(),
        )
        .child(match svg_path {
            Some(path) => svg_selection(path, svg_origin_mm, svg_size_mm, px_per_mm, cx)
                .into_any_element(),
            None => div()
                .id("empty-hint")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(rgb(0x6a6a6a))
                .child(format!("Área {limit_w:.0} × {limit_h:.0} mm"))
                .into_any_element(),
        })
        .child(tower_target(tower_pos_mm, px_per_mm))
}

fn tower_target(pos_mm: (f32, f32), px_per_mm: f32) -> impl IntoElement {
    let half = TOWER_TARGET_SIZE / 2.0;
    let cx_px = px(pos_mm.0 * px_per_mm);
    let cy_px = px(pos_mm.1 * px_per_mm);

    div()
        .id("tower-target")
        .absolute()
        .left(cx_px - half)
        .top(cy_px - half)
        .size(TOWER_TARGET_SIZE)
        .child(
            canvas(
                |_, _, _| (),
                |bounds, _, window, _| paint_tower_target(bounds, window),
            )
            .size_full(),
        )
}

fn paint_tower_target(bounds: Bounds<Pixels>, window: &mut Window) {
    let color = rgb(0xf87171);
    let cx = bounds.origin.x + bounds.size.width / 2.0;
    let cy = bounds.origin.y + bounds.size.height / 2.0;
    let radius = f32::from(bounds.size.width.min(bounds.size.height)) * 0.5 - 1.5;
    let arm = radius - 1.0;

    // Anel.
    let mut ring = PathBuilder::stroke(px(2.0));
    let segments = 48;
    for i in 0..=segments {
        let angle = std::f32::consts::TAU * (i as f32) / (segments as f32);
        let p = point(cx + px(radius * angle.cos()), cy + px(radius * angle.sin()));
        if i == 0 {
            ring.move_to(p);
        } else {
            ring.line_to(p);
        }
    }
    if let Ok(path) = ring.build() {
        window.paint_path(path, color);
    }

    // Cruz centrada.
    stroke_line(
        window,
        point(cx, cy - px(arm)),
        point(cx, cy + px(arm)),
        color,
    );
    stroke_line(
        window,
        point(cx - px(arm), cy),
        point(cx + px(arm), cy),
        color,
    );

    // Ponto central.
    let mut dot = PathBuilder::fill();
    let dot_r = 2.5_f32;
    for i in 0..=segments {
        let angle = std::f32::consts::TAU * (i as f32) / (segments as f32);
        let p = point(cx + px(dot_r * angle.cos()), cy + px(dot_r * angle.sin()));
        if i == 0 {
            dot.move_to(p);
        } else {
            dot.line_to(p);
        }
    }
    if let Ok(path) = dot.build() {
        window.paint_path(path, color);
    }
}

fn svg_selection(
    path: Arc<Path>,
    origin_mm: (f32, f32),
    size_mm: (f32, f32),
    px_per_mm: f32,
    cx: &mut Context<Workspace>,
) -> impl IntoElement {
    let half = HANDLE_SIZE / 2.0;
    let display_origin = point(px(origin_mm.0 * px_per_mm), px(origin_mm.1 * px_per_mm));
    let display_size = size(px(size_mm.0 * px_per_mm), px(size_mm.1 * px_per_mm));

    div()
        .id("imported-svg")
        .absolute()
        .left(display_origin.x)
        .top(display_origin.y)
        .w(display_size.width)
        .h(display_size.height)
        .border_1()
        .border_color(rgb(0x4ade80))
        .cursor(CursorStyle::OpenHand)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.begin_svg_move(ev.position, cx);
            }),
        )
        .child(img(path).size_full().object_fit(gpui::ObjectFit::Contain))
        .child(resize_handle(
            "handle-nw",
            SvgHandle::Nw,
            -half,
            -half,
            CursorStyle::ResizeUpLeftDownRight,
            cx,
        ))
        .child(resize_handle(
            "handle-ne",
            SvgHandle::Ne,
            display_size.width - half,
            -half,
            CursorStyle::ResizeUpRightDownLeft,
            cx,
        ))
        .child(resize_handle(
            "handle-sw",
            SvgHandle::Sw,
            -half,
            display_size.height - half,
            CursorStyle::ResizeUpRightDownLeft,
            cx,
        ))
        .child(resize_handle(
            "handle-se",
            SvgHandle::Se,
            display_size.width - half,
            display_size.height - half,
            CursorStyle::ResizeUpLeftDownRight,
            cx,
        ))
}

fn resize_handle(
    id: &'static str,
    handle: SvgHandle,
    left: Pixels,
    top: Pixels,
    cursor: CursorStyle,
    cx: &mut Context<Workspace>,
) -> impl IntoElement {
    div()
        .id(id)
        .absolute()
        .left(left)
        .top(top)
        .size(HANDLE_SIZE)
        .rounded_full()
        .bg(rgb(0x4ade80))
        .border_1()
        .border_color(rgb(0xffffff))
        .cursor(cursor)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.begin_svg_resize(handle, ev.position, cx);
            }),
        )
}

fn paint_grid(
    bounds: Bounds<Pixels>,
    limit_w: f32,
    limit_h: f32,
    zoomed_out: bool,
    window: &mut Window,
) {
    if limit_w <= 0.0 || limit_h <= 0.0 {
        return;
    }

    let px_per_mm_x = f32::from(bounds.size.width) / limit_w;
    let px_per_mm_y = f32::from(bounds.size.height) / limit_h;
    let major_x = ruler_label_step(limit_w);
    let major_y = ruler_label_step(limit_h);
    let minor_x = (major_x / 5.0).max(1.0);
    let minor_y = (major_y / 5.0).max(1.0);

    let mut mm = 0.0_f32;
    while mm <= limit_w + 0.001 {
        let x = bounds.origin.x + px(mm * px_per_mm_x);
        let is_major = (mm % major_x).abs() < 0.001 || (mm - limit_w).abs() < 0.001;
        stroke_line(
            window,
            point(x, bounds.origin.y),
            point(x, bounds.origin.y + bounds.size.height),
            if is_major {
                rgb(0x4a4a4a)
            } else {
                rgb(0x333333)
            },
        );
        mm += minor_x;
    }

    mm = 0.0;
    while mm <= limit_h + 0.001 {
        let y = bounds.origin.y + px(mm * px_per_mm_y);
        let is_major = (mm % major_y).abs() < 0.001 || (mm - limit_h).abs() < 0.001;
        stroke_line(
            window,
            point(bounds.origin.x, y),
            point(bounds.origin.x + bounds.size.width, y),
            if is_major {
                rgb(0x4a4a4a)
            } else {
                rgb(0x333333)
            },
        );
        mm += minor_y;
    }

    // Eixos na origem (0,0).
    stroke_line(
        window,
        point(bounds.origin.x, bounds.origin.y),
        point(bounds.origin.x, bounds.origin.y + bounds.size.height),
        rgb(0x6e8f6e),
    );
    stroke_line(
        window,
        point(bounds.origin.x, bounds.origin.y),
        point(bounds.origin.x + bounds.size.width, bounds.origin.y),
        rgb(0x6e8f6e),
    );

    // Linha de delimitação do limite (mais evidente ao afastar).
    let limit_color = if zoomed_out {
        rgb(0xf59e0b)
    } else {
        rgb(0x88aa66)
    };
    let stroke = if zoomed_out { px(2.5) } else { px(1.5) };
    stroke_rect(window, bounds, limit_color, stroke);
}

fn stroke_rect(window: &mut Window, bounds: Bounds<Pixels>, color: gpui::Rgba, width: Pixels) {
    let tl = bounds.origin;
    let tr = point(bounds.origin.x + bounds.size.width, bounds.origin.y);
    let br = point(
        bounds.origin.x + bounds.size.width,
        bounds.origin.y + bounds.size.height,
    );
    let bl = point(bounds.origin.x, bounds.origin.y + bounds.size.height);

    let mut builder = PathBuilder::stroke(width);
    builder.move_to(tl);
    builder.line_to(tr);
    builder.line_to(br);
    builder.line_to(bl);
    builder.line_to(tl);
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

fn stroke_line(window: &mut Window, from: Point<Pixels>, to: Point<Pixels>, color: gpui::Rgba) {
    let mut builder = PathBuilder::stroke(px(1.0));
    builder.move_to(from);
    builder.line_to(to);
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

fn is_svg_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
}

fn import_svg_action(_: &ImportSvg, cx: &mut App) {
    let Some(handle) = cx.try_global::<WorkspaceHandle>().map(|h| h.0.clone()) else {
        return;
    };

    let _ = handle.update(cx, |workspace, cx| {
        workspace.import_svg(cx);
    });
}

fn quit(_: &Quit, cx: &mut App) {
    cx.quit();
}

fn main() {
    Application::new().run(|cx: &mut App| {
        cx.activate(true);
        cx.on_action(import_svg_action);
        cx.on_action(quit);
        cx.bind_keys([
            KeyBinding::new("ctrl-o", ImportSvg, None),
            KeyBinding::new("cmd-o", ImportSvg, None),
            KeyBinding::new("ctrl-q", Quit, None),
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("ctrl-=", ZoomIn, None),
            KeyBinding::new("ctrl-+", ZoomIn, None),
            KeyBinding::new("ctrl--", ZoomOut, None),
            KeyBinding::new("ctrl-0", ZoomReset, None),
            KeyBinding::new("cmd-=", ZoomIn, None),
            KeyBinding::new("cmd-+", ZoomIn, None),
            KeyBinding::new("cmd--", ZoomOut, None),
            KeyBinding::new("cmd-0", ZoomReset, None),
            KeyBinding::new("up", TowerUp, None),
            KeyBinding::new("down", TowerDown, None),
            KeyBinding::new("left", TowerLeft, None),
            KeyBinding::new("right", TowerRight, None),
            KeyBinding::new("home", TowerHome, None),
        ]);
        cx.set_menus(vec![Menu {
            name: "Arquivo".into(),
            items: vec![
                MenuItem::action("Importar...", ImportSvg),
                MenuItem::separator(),
                MenuItem::action("Fechar", Quit),
            ],
        }]);

        let bounds = Bounds::centered(None, size(px(960.0), px(720.0)), cx);
        cx.open_window(
            WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some(format!("{APP_NAME}  v{APP_VERSION}").into()),
                    // No Linux/Wayland o app desenha a titlebar (CSD).
                    appears_transparent: cfg!(any(target_os = "linux", target_os = "freebsd")),
                    ..Default::default()
                }),
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_decorations: if cfg!(any(target_os = "linux", target_os = "freebsd")) {
                    Some(WindowDecorations::Client)
                } else {
                    Some(WindowDecorations::Server)
                },
                is_movable: true,
                is_resizable: true,
                is_minimizable: true,
                window_min_size: Some(size(px(480.0), px(360.0)),
                ),
                focus: true,
                app_id: Some("cncgrbl".into()),
                ..Default::default()
            },
            |window, cx| {
                let workspace = cx.new(|cx| {
                    let focus_handle = cx.focus_handle();
                    focus_handle.focus(window);
                    cx.observe_window_appearance(window, |_, window, _| {
                        window.refresh();
                    })
                    .detach();
                    Workspace::new(focus_handle)
                });

                // Atualiza portas USB ao abrir (e de novo após um instante,
                // se o kernel ainda estiver a enumerar o dispositivo).
                workspace.update(cx, |_, cx| {
                    cx.spawn(async move |this, cx| {
                        let _ = this.update(cx, |ws, cx| {
                            ws.refresh_ports(cx);
                        });
                        cx.background_executor()
                            .timer(Duration::from_millis(500))
                            .await;
                        let _ = this.update(cx, |ws, cx| {
                            ws.refresh_ports(cx);
                        });
                    })
                    .detach();
                });

                cx.set_global(WorkspaceHandle(workspace.downgrade()));
                workspace
            },
        )
        .unwrap();
    });
}
