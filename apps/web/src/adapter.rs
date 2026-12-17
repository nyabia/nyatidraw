use std::{cell::RefCell, collections::BTreeMap, rc::Rc, sync::Arc};

use nyatidraw_api::{
    BrushMode, BrushSettings, DockCommand, DockTree, DrawingTool, EditorCommand, EditorEvent,
    EventEnvelope, HistoryCommand, HistoryEntryProjection, HistoryOperationLabel, LayerCommand,
    PencilTemplate, Revision, ToolCommand, UiProjection, ViewportCommand, ViewportProjection,
    WorkspaceProjection,
};
use nyatidraw_editor_ui::{
    layout_store::PanelHeights,
    preview::{LayerThumbnailSnapshot, NavigatorSnapshot, NavigatorViewport},
    workspace_appearance::WorkspaceAppearance,
};
use nyatidraw_input::{CanvasInputMode, Point, PressurePreset};
use nyatidraw_web_core::{WebDocument, WebTool};

use crate::{browser, runtime::Editor};

#[derive(Default)]
struct Preferences {
    brush_presets: Vec<nyatidraw_api::NamedBrushPreset>,
    brush_presets_writable: bool,
    canvas_input_mode: CanvasInputMode,
    input_mode_writable: bool,
    pressure_preset: PressurePreset,
    pressure_writable: bool,
    dock: DockTree,
    heights: Option<PanelHeights>,
    appearance: WorkspaceAppearance,
    pins: [Option<[u8; 4]>; 10],
    pencil: PencilTemplate,
    project_epoch: u64,
}

impl Preferences {
    fn load(editor: &Editor) -> Self {
        let mut preferences = Self {
            pressure_writable: true,
            input_mode_writable: true,
            brush_presets_writable: true,
            ..Self::default()
        };
        for key in [
            "pins",
            "heights",
            "appearance",
            "dock",
            "pen-pressure",
            "input-mode",
            "brush-presets",
        ] {
            match browser::load_preference(key) {
                Ok(Some(value)) if preferences.restore(key, &value).is_none() => {
                    if key == "brush-presets" {
                        preferences.brush_presets_writable = false;
                    }
                    if key == "input-mode" {
                        preferences.input_mode_writable = false;
                    }
                    if key == "pen-pressure" {
                        preferences.pressure_writable = false;
                    }
                    editor.warn(
                        "화면 설정 일부를 읽지 못해 기본값을 사용합니다. 그림 데이터는 유지됩니다.",
                    );
                }
                Err(error) => {
                    if key == "brush-presets" {
                        preferences.brush_presets_writable = false;
                    }
                    if key == "input-mode" {
                        preferences.input_mode_writable = false;
                    }
                    if key == "pen-pressure" {
                        preferences.pressure_writable = false;
                    }
                    editor.warn(format!(
                        "화면 설정을 읽지 못했습니다: {}",
                        browser::error_text(&error)
                    ));
                }
                _ => {}
            }
        }
        browser::set_canvas_input_mode(preferences.canvas_input_mode.storage_value());
        preferences
    }

    fn restore(&mut self, key: &str, value: &str) -> Option<()> {
        match key {
            "brush-presets" => {
                if value.len() > nyatidraw_api::BRUSH_PRESETS_MAX_BYTES * 4 {
                    return None;
                }
                let bytes = value
                    .split(',')
                    .map(str::parse::<u8>)
                    .collect::<Result<Vec<_>, _>>()
                    .ok()?;
                self.brush_presets = nyatidraw_api::decode_brush_presets(&bytes)?;
            }
            "input-mode" => self.canvas_input_mode = CanvasInputMode::from_storage(value)?,
            "pen-pressure" => {
                self.pressure_preset = PressurePreset::from_storage(value)?;
            }
            "dock" => {
                if value.len() > 16384 {
                    return None;
                }
                let bytes = value
                    .split(',')
                    .map(str::parse::<u8>)
                    .collect::<Result<Vec<_>, _>>()
                    .ok()?;
                self.dock = nyatidraw_editor_ui::layout_codec::decode(&bytes).ok()?;
            }
            "pins" => {
                let entries: Vec<_> = value.split(':').collect();
                if entries.len() != 10 {
                    return None;
                }
                let mut pins = [None; 10];
                for (index, entry) in entries.into_iter().enumerate() {
                    if entry == "-" {
                        continue;
                    }
                    if entry.len() != 8 {
                        return None;
                    }
                    pins[index] = Some(u32::from_str_radix(entry, 16).ok()?.to_be_bytes());
                }
                self.pins = pins;
            }
            "heights" => {
                let entries: Vec<_> = value
                    .split(',')
                    .map(str::parse::<u16>)
                    .collect::<Result<_, _>>()
                    .ok()?;
                if entries.len() != 12
                    || entries.iter().any(|v| *v != 0 && !(64..=4096).contains(v))
                {
                    return None;
                }
                let mut heights = PanelHeights::default();
                heights.values.copy_from_slice(&entries);
                self.heights = Some(heights);
            }
            "appearance" => {
                let (check, hex) = value.split_once(':')?;
                if !["0", "1"].contains(&check) || hex.len() != 6 {
                    return None;
                }
                let [_, red, green, blue] = u32::from_str_radix(hex, 16).ok()?.to_be_bytes();
                self.appearance.checkerboard = check == "1";
                self.appearance.solid_rgb = [red, green, blue];
            }
            _ => return None,
        }
        Some(())
    }
}

pub struct WebUiBackend {
    pub editor: Editor,
    preferences: RefCell<Preferences>,
    previews: RefCell<WebPreviews>,
}

#[derive(Default)]
struct WebPreviews {
    generation: Option<(u64, u64)>,
    navigator: NavigatorSnapshot,
    layers: LayerThumbnailSnapshot,
    layer_inputs: BTreeMap<nyatidraw_api::LayerId, LayerPreviewInput>,
}

#[derive(PartialEq)]
struct LayerPreviewInput {
    tiles: nyatidraw_tiles::ContentRoot,
    canvas: nyatidraw_api::CanvasSpec,
    mask: Option<nyatidraw_document::LayerMask>,
}

impl WebUiBackend {
    pub fn new(editor: &Editor) -> Rc<Self> {
        Rc::new(Self {
            editor: editor.clone(),
            preferences: RefCell::new(Preferences::load(editor)),
            previews: RefCell::default(),
        })
    }

    pub fn configure_embed_panels(&self) {
        if !browser::is_hosted() {
            return;
        }
        // The host origin has only been verified after the integration handshake.
        match browser::load_preference("dock") {
            Ok(Some(value))
                if self
                    .preferences
                    .borrow_mut()
                    .restore("dock", &value)
                    .is_none() =>
            {
                self.editor
                    .warn("화면 배치를 읽지 못해 기본 배치를 사용합니다.");
            }
            Err(error) => self.editor.warn(format!(
                "화면 배치를 읽지 못했습니다: {}",
                browser::error_text(&error)
            )),
            _ => {}
        }
        if browser::embed_prefers_history() {
            self.preferences
                .borrow_mut()
                .dock
                .activate_panel(nyatidraw_api::PanelKind::History);
        }
        self.editor.refresh();
    }

    fn save_preference(&self, key: &str, value: &str) {
        if let Err(error) = browser::store_preference(key, value) {
            self.editor.warn(format!(
                "화면 설정을 저장하지 못했습니다: {}",
                browser::error_text(&error)
            ));
        }
    }

    fn restore_project_tool(&self) {
        let Some((epoch, pencil_template)) = self
            .editor
            .read(|runtime| (runtime.project_epoch, runtime.document.pencil_template()))
        else {
            return;
        };
        let mut preferences = self.preferences.borrow_mut();
        if preferences.project_epoch == epoch {
            return;
        }
        preferences.project_epoch = epoch;
        preferences.pencil = pencil_template;
    }

    fn update_previews(&self) {
        let generation = self
            .editor
            .read(|runtime| (runtime.project_epoch, runtime.preview_generation));
        if self.previews.borrow().generation == generation {
            return;
        }
        let started = browser::monotonic_now();
        let Some(next) = self.editor.read(|runtime| {
            let previous = self.previews.borrow();
            let document = &runtime.document;
            let revision = runtime.preview_generation;
            let frame = crate::preview::navigator(document, revision).map(Arc::new);
            let rect = runtime.canvas.get_bounding_client_rect();
            let page = document.canvas();
            let corners = [
                [0.0, 0.0],
                [rect.width(), 0.0],
                [rect.width(), rect.height()],
                [0.0, rect.height()],
            ];
            let viewport = NavigatorViewport {
                quad_page_10k: corners.map(|[x, y]| {
                    let point = runtime
                        .viewport
                        .logical_to_document(Point { x, y })
                        .unwrap_or_default();
                    [
                        bounded_i32(point.x / f64::from(page.width_px) * 10_000.0),
                        bounded_i32(point.y / f64::from(page.height_px) * 10_000.0),
                    ]
                }),
            };
            let tiles = document.snapshot().root();
            let mut layer_inputs = BTreeMap::new();
            let same_project = previous.generation.map(|g| g.0) == Some(runtime.project_epoch);
            let frames = nyatidraw_editor::layer_edit::raster_layer_ids(document.render_layers())
                .into_iter()
                .filter_map(|id| {
                    let input = LayerPreviewInput {
                        tiles,
                        canvas: page,
                        mask: document.render_layers().raster(id)?.mask,
                    };
                    let frame = if same_project && previous.layer_inputs.get(&id) == Some(&input) {
                        previous.layers.frame(id)?
                    } else {
                        Arc::new(crate::preview::layer_thumbnail(document, id)?)
                    };
                    layer_inputs.insert(id, input);
                    Some((id, frame))
                })
                .collect();
            WebPreviews {
                generation,
                navigator: NavigatorSnapshot {
                    frame,
                    viewport: Some(viewport),
                },
                layers: LayerThumbnailSnapshot {
                    generation: revision,
                    frames,
                },
                layer_inputs,
            }
        }) else {
            return;
        };
        *self.previews.borrow_mut() = next;
        browser::record_work("previews", started);
    }

    fn select_tool(&self, tool: DrawingTool) -> Result<(), String> {
        self.switch_tool(tool, self.web_painting_tool(tool), |_| {})
    }

    fn web_painting_tool(&self, tool: DrawingTool) -> Option<WebTool> {
        match tool {
            DrawingTool::Pencil => Some(
                if self.preferences.borrow().pencil == PencilTemplate::Graphite2B {
                    WebTool::Pencil2B
                } else {
                    WebTool::Pencil2H
                },
            ),
            DrawingTool::Pen => Some(WebTool::Pen),
            DrawingTool::Brush => Some(WebTool::SoftBrush),
            DrawingTool::Eraser => Some(WebTool::Eraser),
            _ => None,
        }
    }

    fn switch_tool(
        &self,
        tool: DrawingTool,
        web_tool: Option<WebTool>,
        configure: impl FnOnce(&mut nyatidraw_web_core::BrushSettings),
    ) -> Result<(), String> {
        if self
            .editor
            .read(|r| r.document.color_adjustment_projection().is_some())
            .unwrap_or(false)
        {
            self.editor.try_edit(|document| {
                document.apply_edit(nyatidraw_api::EditCommand::ColorAdjustment(
                    nyatidraw_api::ColorAdjustmentCommand::Cancel,
                ))
            })?;
        }
        if self
            .editor
            .read(|r| r.document.transform_projection().is_some())
            .unwrap_or(false)
        {
            self.editor
                .try_edit(WebDocument::finish_transform_for_tool_switch)?;
        }
        self.editor.try_select_tool(tool, |document| {
            if let Some(tool) = web_tool {
                document.select_tool(tool)?;
                let previous = document.brush_settings();
                let mut settings = previous;
                configure(&mut settings);
                if settings != previous {
                    document.set_brush_settings(settings)?;
                }
            }
            Ok(())
        })
    }

    fn active_brush_mode(&self) -> Option<BrushMode> {
        self.editor
            .read(|runtime| {
                (runtime.selected_tool == DrawingTool::Brush)
                    .then_some(runtime.document.brush_settings().mode)
            })
            .flatten()
    }

    fn brush(
        &self,
        change: impl FnOnce(&mut nyatidraw_web_core::BrushSettings),
    ) -> Result<(), String> {
        self.editor.try_preferences(|document| {
            let mut settings = document.brush_settings();
            change(&mut settings);
            document.set_brush_settings(settings)
        })
    }

    #[allow(clippy::too_many_lines)]
    fn tool_command(&self, command: ToolCommand) -> Result<(), String> {
        match command {
            ToolCommand::ApplyBrushPreset(index) => {
                if self
                    .editor
                    .read(|r| r.document.color_adjustment_projection().is_some())
                    .unwrap_or(false)
                {
                    self.editor.try_edit(|document| {
                        document.apply_edit(nyatidraw_api::EditCommand::ColorAdjustment(
                            nyatidraw_api::ColorAdjustmentCommand::Cancel,
                        ))
                    })?;
                }
                if self
                    .editor
                    .read(|r| r.document.transform_projection().is_some())
                    .unwrap_or(false)
                {
                    return Err("변형을 확정하거나 취소한 뒤 프리셋을 적용하세요.".into());
                }
                let value = self
                    .preferences
                    .borrow()
                    .brush_presets
                    .get(usize::from(index))
                    .ok_or("프리셋이 없습니다.")?
                    .values;
                let tool = match value.tool {
                    DrawingTool::Pencil if value.pencil_template == PencilTemplate::Graphite2B => {
                        WebTool::Pencil2B
                    }
                    DrawingTool::Pencil => WebTool::Pencil2H,
                    DrawingTool::Pen => WebTool::Pen,
                    DrawingTool::Brush if value.settings.mode.is_wet() => WebTool::Smudge,
                    DrawingTool::Brush => WebTool::SoftBrush,
                    DrawingTool::Eraser => WebTool::Eraser,
                    _ => return Err("그리기 도구 프리셋이 아닙니다.".into()),
                };
                self.editor.try_select_tool(value.tool, |document| {
                    document.select_tool(tool)?;
                    document.set_brush_settings(nyatidraw_web_core::BrushSettings::from_protocol(
                        value.size_tenths,
                        value.opacity_u16,
                        value.settings,
                    ))
                })?;
                if value.tool == DrawingTool::Pencil {
                    self.preferences.borrow_mut().pencil = value.pencil_template;
                }
                Ok(())
            }
            ToolCommand::SaveBrushPreset(_)
            | ToolCommand::UpdateBrushPreset(_)
            | ToolCommand::RenameBrushPreset(_, _)
            | ToolCommand::DeleteBrushPreset(_) => {
                let projection = self.protocol_snapshot().0;
                let current = nyatidraw_api::BrushPresetValues::from_projection(&projection);
                let mut preferences = self.preferences.borrow_mut();
                if !preferences.brush_presets_writable {
                    return Err("프리셋 원본을 보존하여 이번 실행에서는 저장하지 않습니다.".into());
                }
                let mut next = preferences.brush_presets.clone();
                nyatidraw_api::edit_brush_presets(&mut next, command, current)
                    .map_err(str::to_owned)?;
                let bytes = nyatidraw_api::encode_brush_presets(&next);
                browser::store_preference(
                    "brush-presets",
                    &bytes
                        .iter()
                        .map(u8::to_string)
                        .collect::<Vec<_>>()
                        .join(","),
                )
                .map_err(|error| browser::error_text(&error))?;
                preferences.brush_presets = next;
                drop(preferences);
                self.editor.refresh();
                Ok(())
            }
            ToolCommand::Select(tool) => self.select_tool(tool),
            ToolCommand::SelectSmudge => {
                self.switch_tool(DrawingTool::Brush, Some(WebTool::Smudge), |_| {})
            }
            ToolCommand::SelectPencilTemplate(template) => {
                let previous = self.preferences.borrow().pencil;
                self.preferences.borrow_mut().pencil = template;
                if let Err(error) = self.switch_tool(
                    DrawingTool::Pencil,
                    self.web_painting_tool(DrawingTool::Pencil),
                    |settings| settings.legacy_tip = false,
                ) {
                    self.preferences.borrow_mut().pencil = previous;
                    return Err(error);
                }
                Ok(())
            }
            ToolCommand::SetBrushBlendMode(mode) => self
                .editor
                .try_preferences(|document| document.set_brush_blend_mode(mode)),
            ToolCommand::SelectBrushMode(mode) => {
                if self
                    .active_brush_mode()
                    .is_none_or(|active| active.is_wet() != mode.is_wet())
                {
                    return Err("모드에 맞는 브러시 또는 문지르기 도구를 먼저 선택하세요.".into());
                }
                self.brush(|s| {
                    s.mode = mode;
                    if !mode.is_wet() {
                        s.legacy_tip = false;
                    }
                })
            }
            ToolCommand::SelectInkPen => {
                if self.editor.read(|runtime| runtime.selected_tool) != Some(DrawingTool::Pen) {
                    return Err("펜을 먼저 선택하세요.".into());
                }
                self.brush(|s| {
                    if s.legacy_tip {
                        s.legacy_tip = false;
                        s.opacity_pressure = true;
                        if s.hardness >= 1.0 {
                            s.hardness =
                                nyatidraw_web_core::BrushSettings::for_tool(WebTool::Pen).hardness;
                        }
                    }
                })
            }
            ToolCommand::SelectEraserTip { soft } => {
                if self.editor.read(|runtime| runtime.selected_tool) != Some(DrawingTool::Eraser) {
                    return Err("지우개를 먼저 선택하세요.".into());
                }
                self.brush(|s| {
                    s.legacy_tip = false;
                    if !soft {
                        s.hardness = 1.0;
                    } else if s.hardness >= 1.0 {
                        s.hardness = f32::from(BrushSettings::SOFT_ERASER_HARDNESS_U16)
                            / f32::from(u16::MAX);
                    }
                })
            }
            ToolCommand::CycleBrushFamily => {
                let tool = self
                    .editor
                    .read(|runtime| runtime.selected_tool)
                    .unwrap_or(DrawingTool::Pencil);
                self.select_tool(match tool {
                    DrawingTool::Pencil => DrawingTool::Pen,
                    DrawingTool::Pen => DrawingTool::Brush,
                    DrawingTool::Brush
                        if self.active_brush_mode().is_some_and(BrushMode::is_wet) =>
                    {
                        DrawingTool::Brush
                    }
                    _ => DrawingTool::Pencil,
                })
            }
            ToolCommand::CycleSmudgeFamily => {
                let mode = if self.active_brush_mode() == Some(BrushMode::Smudge) {
                    BrushMode::Blur
                } else {
                    BrushMode::Smudge
                };
                self.switch_tool(DrawingTool::Brush, Some(WebTool::Smudge), |settings| {
                    settings.mode = mode;
                })
            }
            ToolCommand::CycleSelectionFamily => {
                let tool = self
                    .editor
                    .read(|runtime| runtime.selected_tool)
                    .unwrap_or(DrawingTool::Move);
                self.select_tool(match tool {
                    DrawingTool::MoveArtwork => DrawingTool::Move,
                    DrawingTool::Move => DrawingTool::MoveSelection,
                    DrawingTool::MoveSelection => DrawingTool::Wand,
                    DrawingTool::Wand => DrawingTool::Lasso,
                    DrawingTool::Lasso => DrawingTool::RectangleSelection,
                    _ => DrawingTool::MoveArtwork,
                })
            }
            ToolCommand::CycleFillFamily => {
                let tool = self
                    .editor
                    .read(|runtime| runtime.selected_tool)
                    .unwrap_or(DrawingTool::Fill);
                self.select_tool(if tool == DrawingTool::Fill {
                    DrawingTool::Gradient
                } else {
                    DrawingTool::Fill
                })
            }
            ToolCommand::SetSizeMinimumU16(value) => self.brush(|s| s.size_minimum_u16 = value),
            ToolCommand::SetOpacityMinimumU16(value) => {
                self.brush(|s| s.opacity_minimum_u16 = value)
            }
            ToolCommand::SetEditSource(source) => self.editor.try_preferences(|d| {
                d.edit_settings.source = source;
                Ok(())
            }),
            ToolCommand::SetEditTolerance(value) => self.editor.try_preferences(|d| {
                d.edit_settings.tolerance = value;
                Ok(())
            }),
            ToolCommand::SetFillSource(source) => self.editor.try_preferences(|d| {
                d.edit_settings.fill_source = source;
                Ok(())
            }),
            ToolCommand::SetFillTolerance(value) => self.editor.try_preferences(|d| {
                d.edit_settings.fill_tolerance = value;
                Ok(())
            }),
            ToolCommand::SetSelectionMode(mode) => self.editor.try_preferences(|d| {
                d.edit_settings.selection_mode = mode;
                Ok(())
            }),
            ToolCommand::SetGradientMode(mode) => self.editor.try_preferences(|d| {
                d.edit_settings.gradient_mode = mode;
                Ok(())
            }),
            ToolCommand::SetFillSettings(settings) => self.editor.try_preferences(|d| {
                if settings.gap_close_px > 8 || settings.expand_px > 64 {
                    return Err(nyatidraw_web_core::WebError::InvalidInput);
                }
                d.edit_settings.fill = settings;
                Ok(())
            }),
            ToolCommand::SetFillGapClose(value) => self.editor.try_preferences(|d| {
                d.edit_settings.fill.gap_close_px = value.min(8);
                Ok(())
            }),
            ToolCommand::SetFillExpansion(value) => self.editor.try_preferences(|d| {
                d.edit_settings.fill.expand_px = value.min(64);
                Ok(())
            }),
            ToolCommand::SetFillAntialias(value) => self.editor.try_preferences(|d| {
                d.edit_settings.fill.antialias = value;
                Ok(())
            }),
            ToolCommand::CancelGesture => {
                self.editor.cancel_gesture();
                Ok(())
            }
            ToolCommand::SetSizeTenths(value) => {
                self.brush(|s| s.size_px = f32::from(value) / 10.0)
            }
            ToolCommand::AdjustSizeSteps { steps, tool } => {
                if self.editor.read(|runtime| runtime.selected_tool) != Some(tool) {
                    return Err("현재 도구의 크기만 조절할 수 있습니다.".into());
                }
                self.brush(|s| {
                    let size = tool.adjust_size_steps(ratio_u16(s.size_px * 10.0), steps);
                    s.size_px = f32::from(size) / 10.0;
                })
            }
            ToolCommand::SetOpacityU16(value) => {
                if value == 0 {
                    return Err("브러시 불투명도는 0보다 커야 합니다.".into());
                }
                self.brush(|s| s.opacity = f32::from(value) / 65535.0)
            }
            ToolCommand::SetHardnessU16(value) => {
                self.brush(|s| s.hardness = f32::from(value) / 65535.0)
            }
            ToolCommand::SetSizePressure(value) => self.brush(|s| s.size_pressure = value),
            ToolCommand::SetOpacityPressure(value) => self.brush(|s| s.opacity_pressure = value),
            ToolCommand::SetSmoothing(value) => self.brush(|s| s.smoothing = value),
            ToolCommand::SetColor(color) => self.editor.try_preferences(|document| {
                if color[3] == 0 {
                    return Err(nyatidraw_web_core::WebError::InvalidBrush);
                }
                document.set_foreground(color);
                Ok(())
            }),
            ToolCommand::SetBackgroundColor(color) => self.editor.try_preferences(|document| {
                if color[3] == 0 {
                    return Err(nyatidraw_web_core::WebError::InvalidBrush);
                }
                document.set_background(color);
                Ok(())
            }),
            ToolCommand::SwapColors => self.editor.try_preferences(|document| {
                let foreground = document.foreground();
                document.set_foreground(document.background());
                document.set_background(foreground);
                Ok(())
            }),
        }
    }

    fn viewport_command(&self, command: ViewportCommand) {
        if command == ViewportCommand::FitDocument {
            self.editor.fit();
            return;
        }
        if let Some(runtime) = self.editor.runtime.peek().borrow_mut().as_mut() {
            runtime.fit_to_canvas = false;
            let rect = runtime.canvas.get_bounding_client_rect();
            let center = Point {
                x: rect.width() * 0.5,
                y: rect.height() * 0.5,
            };
            let view = runtime.viewport;
            match command {
                ViewportCommand::ZoomSteps(steps) => {
                    runtime.zoom_at(center, 1.25_f64.powi(i32::from(steps)));
                }
                ViewportCommand::ZoomAt {
                    steps,
                    logical_x,
                    logical_y,
                } => runtime.zoom_at(
                    Point {
                        x: f64::from(logical_x),
                        y: f64::from(logical_y),
                    },
                    1.25_f64.powi(i32::from(steps)),
                ),
                ViewportCommand::PanBy {
                    logical_x,
                    logical_y,
                } => {
                    runtime.viewport.pan.x += f64::from(logical_x);
                    runtime.viewport.pan.y += f64::from(logical_y);
                }
                ViewportCommand::CenterPageAt {
                    page_x_10k,
                    page_y_10k,
                } => {
                    let page = runtime.document.canvas();
                    let point = Point {
                        x: f64::from(page_x_10k) * f64::from(page.width_px) / 10_000.0,
                        y: f64::from(page_y_10k) * f64::from(page.height_px) / 10_000.0,
                    };
                    if let Some(display) = view.document_to_logical(point) {
                        runtime.viewport.pan.x += center.x - display.x;
                        runtime.viewport.pan.y += center.y - display.y;
                    }
                }
                _ => {
                    let (zoom, rotation, mirror) = match command {
                        ViewportCommand::ActualPixels => (1.0 / view.dpi_scale, 0.0, false),
                        ViewportCommand::RotateQuarterSteps(steps) => (
                            view.zoom,
                            view.rotation_radians + f64::from(steps) * std::f64::consts::FRAC_PI_4,
                            view.mirrored_horizontal,
                        ),
                        ViewportCommand::ToggleMirrorHorizontal => {
                            (view.zoom, view.rotation_radians, !view.mirrored_horizontal)
                        }
                        ViewportCommand::SetRotationMillidegrees(angle) => (
                            view.zoom,
                            f64::from(angle.rem_euclid(360_000)).to_radians() / 1_000.0,
                            view.mirrored_horizontal,
                        ),
                        _ => (view.zoom, 0.0, view.mirrored_horizontal),
                    };
                    if let Some(changed) = view.with_view_at(center, zoom, rotation, mirror) {
                        runtime.viewport = changed;
                    }
                }
            }
            runtime.viewport.revision += 1;
        }
        self.editor.refresh();
        self.editor.redraw();
    }

    fn project_command(&self, command: &nyatidraw_api::ProjectCommand) -> Result<(), String> {
        use nyatidraw_api::ProjectCommand as P;
        match command {
            P::Save => self.editor.download_project(),
            P::CopyPng => self.editor.copy_png(),
            P::ExportScaledPng {
                size,
                project_epoch,
                ..
            } => {
                if *project_epoch != self.project_epoch() {
                    return Err("그림이 바뀌었습니다. 다시 내보내주세요.".into());
                }
                self.editor.download_scaled_png(*size);
            }
            P::ExportSpriteSheet {
                columns,
                project_epoch,
                ..
            } => {
                if *project_epoch != self.project_epoch() {
                    return Err("그림이 바뀌었습니다. 다시 내보내주세요.".into());
                }
                crate::sprite_export::download(self.editor.clone(), *columns);
            }
        }
        Ok(())
    }

    fn layer_command(&self, command: LayerCommand) -> Result<(), String> {
        self.editor
            .try_edit(|document| document.apply_layer_command(command))
    }
}

impl WebUiBackend {
    pub(crate) fn canvas_input_mode(&self) -> CanvasInputMode {
        self.preferences.borrow().canvas_input_mode
    }

    pub(crate) fn set_canvas_input_mode(&self, mode: CanvasInputMode) -> Result<(), String> {
        if !self.preferences.borrow().input_mode_writable {
            return Err("저장된 입력 설정을 읽지 못해 원본을 보존합니다".into());
        }
        browser::store_preference("input-mode", mode.storage_value())
            .map_err(|error| browser::error_text(&error))?;
        browser::set_canvas_input_mode(mode.storage_value());
        self.preferences.borrow_mut().canvas_input_mode = mode;
        self.editor.refresh();
        Ok(())
    }
    pub(crate) fn pressure_preset(&self) -> PressurePreset {
        self.preferences.borrow().pressure_preset
    }

    pub(crate) fn set_pressure_preset(&self, preset: PressurePreset) -> Result<(), String> {
        if !self.preferences.borrow().pressure_writable {
            return Err("저장된 펜 필압 설정을 읽지 못해 원본을 보존합니다".into());
        }
        browser::store_preference("pen-pressure", preset.storage_value())
            .map_err(|error| browser::error_text(&error))?;
        self.preferences.borrow_mut().pressure_preset = preset;
        if let Some(runtime) = self.editor.runtime.peek().borrow_mut().as_mut() {
            runtime.pressure_preset = preset;
        }
        self.editor.refresh();
        Ok(())
    }
    pub(crate) fn protocol_snapshot(&self) -> (UiProjection, Option<EventEnvelope>) {
        self.restore_project_tool();
        let mut projection = UiProjection::empty();
        projection.document_title = "NyatiDraw Web · 실험판".into();
        projection.revision = Revision(*self.editor.revision.peek());
        projection.workspace = WorkspaceProjection::Loading;
        projection.dock = self.preferences.borrow().dock.clone();
        projection.pencil_template = self.preferences.borrow().pencil;
        projection
            .brush_presets
            .clone_from(&self.preferences.borrow().brush_presets);
        projection.brush_presets_writable = self.preferences.borrow().brush_presets_writable;
        self.editor.read(|runtime| {
            let document = &runtime.document;
            let settings = document.brush_settings();
            projection.workspace = WorkspaceProjection::Ready;
            projection.canvas = document.canvas();
            projection.animation = runtime.animation_projection();
            projection.active_layer = Some(document.display_active_layer());
            projection.raster_target = Some(document.raster_target());
            projection.drawing_tool = runtime.selected_tool;
            projection.brush_size_tenths = ratio_u16(settings.size_px * 10.0);
            projection.brush_opacity_u16 = ratio_u16(settings.opacity * 65535.0);
            projection.brush_blend_mode = document.brush_blend_mode();
            projection.brush_settings = BrushSettings {
                mode: settings.mode,
                legacy_tip: settings.legacy_tip,
                size_pressure: settings.size_pressure,
                opacity_pressure: settings.opacity_pressure,
                size_minimum_u16: settings.size_minimum_u16,
                opacity_minimum_u16: settings.opacity_minimum_u16,
                hardness_u16: ratio_u16(settings.hardness * 65535.0),
                smoothing: settings.smoothing,
            };
            projection.brush_color = document.foreground();
            projection.background_color = document.background();
            projection.recent_colors.clone_from(&runtime.recent_colors);
            projection
                .recent_brush_sizes
                .clone_from(&runtime.recent_sizes);
            projection.edit.can_cancel = document.is_drawing()
                || document.selection().is_some()
                || runtime.gesture.is_some()
                || document.transform_projection().is_some()
                || document.color_adjustment_projection().is_some();
            projection.edit.transform = document.transform_projection().cloned();
            projection.edit.color_adjustment = document.color_adjustment_projection().cloned();
            projection.edit.has_selection = document.selection().is_some();
            projection.edit.selected_pixels = document
                .selection()
                .map_or(0, |mask| mask.selected_pixels());
            projection.edit_settings = document.edit_settings;
            projection.solo_node = document.solo_node();
            let edit_tree = document.layer_panel_tree();
            let layer_root = edit_tree
                .as_ref()
                .map_or(document.render_layers().root(), |tree| tree.root());
            nyatidraw_editor::project_children(layer_root, 1, &mut projection.layers);
            projection.history.entries = (0..document.undo_len())
                .map(|_| HistoryEntryProjection {
                    operation: HistoryOperationLabel::Structural,
                })
                .chain(std::iter::once(HistoryEntryProjection {
                    operation: HistoryOperationLabel::Initial,
                }))
                .collect();
            projection.viewport = ViewportProjection {
                pan_x_milli: bounded_i64(runtime.viewport.pan.x * 1000.0),
                pan_y_milli: bounded_i64(runtime.viewport.pan.y * 1000.0),
                zoom_ppm: bounded_u32(runtime.viewport.zoom * 1_000_000.0),
                rotation_millidegrees: bounded_i32(
                    runtime.viewport.rotation_radians.to_degrees() * 1000.0,
                ),
                mirrored_horizontal: runtime.viewport.mirrored_horizontal,
            };
        });
        let event = (projection.workspace == WorkspaceProjection::Ready).then_some(EventEnvelope {
            sequence: projection.revision.0,
            event: EditorEvent::ProjectionChanged {
                revision: projection.revision,
            },
        });
        (projection, event)
    }

    pub(crate) fn supports_command(&self, command: &EditorCommand) -> bool {
        use EditorCommand as C;
        match command {
            C::History(HistoryCommand::Undo) => {
                self.editor.ink_closing()
                    || self.editor.read(|r| r.document.can_undo()).unwrap_or(false)
            }
            C::History(HistoryCommand::Redo) => {
                self.editor.read(|r| r.document.can_redo()).unwrap_or(false)
            }
            C::Project(_)
            | C::Viewport(_)
            | C::Tool(_)
            | C::Layer(_)
            | C::Dock(_)
            | C::Edit(_)
            | C::Animation(_)
            | C::Mask(_) => true,
            C::History(_) => false,
        }
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one bounded semantic command dispatch"
    )]
    pub(crate) fn push_editor_command(
        self: &Rc<Self>,
        based_on: Revision,
        command: EditorCommand,
    ) -> Result<(), String> {
        if *self.editor.integration_busy.peek() || *self.editor.integration_closed.peek() {
            return Err("호스트 응답을 기다리는 중입니다.".into());
        }
        self.restore_project_tool();
        if based_on != Revision(*self.editor.revision.peek()) {
            return Err("화면 상태가 바뀌었습니다. 다시 시도해주세요.".into());
        }
        if !self.supports_command(&command) {
            return Err("이 기능은 웹판에 아직 연결되지 않았습니다.".into());
        }
        if self.editor.modal.peek().is_some() {
            return Err("열려 있는 대화상자를 먼저 닫아주세요.".into());
        }
        if self.editor.read(|_| ()).is_none() {
            return Err("그림을 여는 중입니다.".into());
        }
        if matches!(command, EditorCommand::History(_) | EditorCommand::Tool(_))
            && self.editor.ink_closing()
        {
            // The revision was checked at dispatch. Replay relative to the preceding stroke.
            let backend = Rc::downgrade(self);
            return self.editor.after_ink(move || {
                let Some(backend) = backend.upgrade() else {
                    return Ok(());
                };
                let revision = Revision(*backend.editor.revision.peek());
                backend.push_editor_command(revision, command)
            });
        }
        if self
            .editor
            .read(|r| r.document.is_drawing())
            .unwrap_or(false)
            && command != EditorCommand::Tool(ToolCommand::CancelGesture)
        {
            return Err("먼저 현재 획을 마쳐주세요.".into());
        }
        let save_dock = matches!(command, EditorCommand::Dock(_));
        match command {
            EditorCommand::Project(command) => return self.project_command(&command),
            EditorCommand::Animation(command) => return self.editor.animation_command(command),
            EditorCommand::Mask(command) => self.editor.edit(|doc| doc.apply_mask_command(command)),
            EditorCommand::Tool(command) => return self.tool_command(command),
            EditorCommand::Layer(command) => return self.layer_command(command),
            EditorCommand::Viewport(command) => self.viewport_command(command),
            EditorCommand::History(HistoryCommand::Undo) => {
                return self.editor.try_edit(WebDocument::undo);
            }
            EditorCommand::History(HistoryCommand::Redo) => {
                return self.editor.try_edit(WebDocument::redo);
            }
            EditorCommand::Edit(command) => {
                let begin_group = matches!(
                    command,
                    nyatidraw_api::EditCommand::FreeTransform(
                        nyatidraw_api::TransformCommand::BeginGroup(_)
                    )
                );
                self.editor.try_edit_command(command)?;
                if begin_group {
                    if let Some(runtime) = self.editor.runtime.peek().borrow_mut().as_mut() {
                        runtime.selected_tool = DrawingTool::MoveSelection;
                        runtime
                            .document
                            .set_project_tool(DrawingTool::MoveSelection);
                    }
                    browser::set_canvas_tool(crate::runtime::canvas_input_mode(
                        DrawingTool::MoveSelection,
                    ));
                    self.editor.refresh();
                }
                return Ok(());
            }
            EditorCommand::Dock(DockCommand::ActivatePanel(panel)) => {
                self.preferences.borrow_mut().dock.activate_panel(panel);
                self.editor.refresh();
            }
            EditorCommand::Dock(DockCommand::ResetToSafeDefault) => {
                self.preferences.borrow_mut().dock = DockTree::safe_default();
                self.editor.refresh();
            }
            EditorCommand::Dock(DockCommand::Replace(dock)) => {
                self.preferences.borrow_mut().dock = dock;
                self.editor.refresh();
            }
            EditorCommand::Dock(DockCommand::MovePanel {
                panel,
                target,
                position,
            }) => {
                self.preferences
                    .borrow_mut()
                    .dock
                    .dock_panel(panel, target, position)
                    .map_err(|e| format!("{e:?}"))?;
                self.editor.refresh();
            }
            EditorCommand::Dock(DockCommand::MoveToolbarToTop { panel, before }) => {
                self.preferences
                    .borrow_mut()
                    .dock
                    .dock_toolbar_top(panel, before)
                    .map_err(|e| format!("{e:?}"))?;
                self.editor.refresh();
            }
            _ => return Err("이 기능은 웹판에 아직 연결되지 않았습니다.".into()),
        }
        if save_dock {
            let encoded =
                nyatidraw_editor_ui::layout_codec::encode(&self.preferences.borrow().dock);
            self.save_preference(
                "dock",
                &encoded
                    .iter()
                    .map(u8::to_string)
                    .collect::<Vec<_>>()
                    .join(","),
            );
        }
        Ok(())
    }

    pub(crate) fn project_epoch(&self) -> u64 {
        self.editor.read(|r| r.project_epoch).unwrap_or(0)
    }
    pub(crate) fn navigator_snapshot(&self) -> NavigatorSnapshot {
        self.update_previews();
        let mut snapshot = self.previews.borrow().navigator.clone();
        snapshot.viewport = self.editor.read(|runtime| {
            let rect = runtime.canvas.get_bounding_client_rect();
            let page = runtime.document.canvas();
            NavigatorViewport {
                quad_page_10k: [
                    [0.0, 0.0],
                    [rect.width(), 0.0],
                    [rect.width(), rect.height()],
                    [0.0, rect.height()],
                ]
                .map(|[x, y]| {
                    let point = runtime
                        .viewport
                        .logical_to_document(Point { x, y })
                        .unwrap_or_default();
                    [
                        bounded_i32(point.x / f64::from(page.width_px) * 10_000.0),
                        bounded_i32(point.y / f64::from(page.height_px) * 10_000.0),
                    ]
                }),
            }
        });
        snapshot
    }
    pub(crate) fn layer_thumbnail_snapshot(&self) -> LayerThumbnailSnapshot {
        self.update_previews();
        self.previews.borrow().layers.clone()
    }
    pub(crate) fn frame_thumbnail_snapshot(
        &self,
    ) -> nyatidraw_editor_ui::preview::FrameThumbnailSnapshot {
        self.editor.frame_thumbnail_snapshot()
    }
    pub(crate) fn request_frame_thumbnails(&self, frames: &[nyatidraw_api::FrameId]) {
        self.editor.request_frame_thumbnails(frames);
    }
    pub(crate) fn take_legacy_panel_heights(&self) -> Option<PanelHeights> {
        self.preferences.borrow_mut().heights.take()
    }
    pub(crate) fn workspace_appearance(&self) -> WorkspaceAppearance {
        self.preferences.borrow().appearance
    }
    pub(crate) fn set_workspace_appearance(&self, appearance: WorkspaceAppearance) {
        self.preferences.borrow_mut().appearance = appearance;
        if let Some(runtime) = self.editor.runtime.peek().borrow_mut().as_mut() {
            runtime
                .renderer
                .set_background(appearance.background_colors());
        }
        self.editor.redraw();
        self.save_preference(
            "appearance",
            &format!(
                "{}:{:02x}{:02x}{:02x}",
                u8::from(appearance.checkerboard),
                appearance.solid_rgb[0],
                appearance.solid_rgb[1],
                appearance.solid_rgb[2]
            ),
        );
    }
    pub(crate) fn palette_pins(&self) -> [Option<[u8; 4]>; 10] {
        self.preferences.borrow().pins
    }
    pub(crate) fn save_palette_pins(&self, pins: [Option<[u8; 4]>; 10]) {
        self.preferences.borrow_mut().pins = pins;
        self.save_preference(
            "pins",
            &pins
                .iter()
                .map(|value| {
                    value.map_or_else(
                        || "-".to_owned(),
                        |color| format!("{:08x}", u32::from_be_bytes(color)),
                    )
                })
                .collect::<Vec<_>>()
                .join(":"),
        );
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn ratio_u16(value: f32) -> u16 {
    value.round().clamp(0.0, 65535.0) as u16
}
#[allow(clippy::cast_possible_truncation)]
fn bounded_i32(value: f64) -> i32 {
    value
        .round()
        .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}
#[allow(clippy::cast_possible_truncation)]
fn bounded_i64(value: f64) -> i64 {
    value.round().clamp(-9.0e18, 9.0e18) as i64
}
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn bounded_u32(value: f64) -> u32 {
    value.round().clamp(0.0, f64::from(u32::MAX)) as u32
}
