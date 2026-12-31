use std::collections::VecDeque;
use std::sync::{
    Arc, Mutex, MutexGuard, OnceLock,
    atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
};

use nyatidraw_api::{
    CommandEnvelope, CommandId, EditorCommand, EditorEvent, EventEnvelope, LayerId, Revision,
    TransformScaleMode, UiProjection, WorkspaceProjection,
};
use nyatidraw_input::{Point, PointerPhase, PressurePreset, StylusSample, ViewportTransform};
use nyatidraw_input_queue::{InputQueue, PushError, QueuedSample};

use crate::native_canvas::PickerSnapshot;
use crate::preview::{
    LayerThumbnailFrame, LayerThumbnailSnapshot, NavigatorSnapshot, NavigatorViewport,
};

#[cfg(not(target_os = "linux"))]
mod backdrop;
#[cfg(not(target_os = "linux"))]
pub(crate) use backdrop::BackdropView;
mod frame_previews;

/// Canvas geometry shared between the render actor and native input.
///
/// The UI thread measures the child window; the render actor publishes the
/// document mapping once it presents a frame for that geometry.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CanvasViewportSnapshot {
    pub(crate) origin_client_px: Option<Point>,
    pub(crate) width_px: u32,
    pub(crate) height_px: u32,
    pub(crate) scale: f64,
    pub(crate) pan: Point,
    pub(crate) zoom: f64,
    pub(crate) rotation_radians: f64,
    pub(crate) mirrored_horizontal: bool,
    pub(crate) revision: u64,
    pub(crate) geometry_epoch: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct CanvasCommandQueueFull;

/// Native navigation is an ordered input stream, not an optimistic UI edit.
/// Sharing the bounded FIFO keeps zoom, UI commands and lifecycle boundaries
/// ordered; only adjacent native pan deltas may be combined.
#[derive(Debug)]
pub(crate) enum CanvasCommand {
    Ui(CommandEnvelope),
    Assisted {
        epoch: u64,
        envelope: CommandEnvelope,
    },
    Document(Box<crate::native_canvas::assistant::Request>),
    NativeViewport {
        id: CommandId,
        command: nyatidraw_api::ViewportCommand,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum CanvasViewportPublishError {
    InvalidGeometry,
    StaleGeometry,
}

impl CanvasViewportSnapshot {
    fn unavailable() -> Self {
        Self {
            origin_client_px: None,
            width_px: 0,
            height_px: 0,
            scale: 1.0,
            pan: Point { x: 0.0, y: 0.0 },
            zoom: 1.0,
            rotation_radians: 0.0,
            mirrored_horizontal: false,
            revision: 0,
            geometry_epoch: 0,
        }
    }

    #[cfg(any(windows, test))]
    pub(crate) fn recorder_mapping(self) -> Option<nyatidraw_input_platform::ViewportSnapshot> {
        let transform = self.window_viewport_transform()?;
        let origin = transform.window_origin_physical;
        let p0 = transform.window_to_document(origin)?;
        let px = transform.window_to_document(Point {
            x: origin.x + 1.0,
            y: origin.y,
        })?;
        let py = transform.window_to_document(Point {
            x: origin.x,
            y: origin.y + 1.0,
        })?;

        Some(nyatidraw_input_platform::ViewportSnapshot {
            revision: self.revision,
            xx: px.x - p0.x,
            xy: py.x - p0.x,
            yx: px.y - p0.y,
            yy: py.y - p0.y,
            tx: p0.x - (px.x - p0.x) * origin.x - (py.x - p0.x) * origin.y,
            ty: p0.y - (px.y - p0.y) * origin.x - (py.y - p0.y) * origin.y,
        })
    }

    #[cfg(windows)]
    pub(crate) fn contains_document_point(self, point: Point) -> bool {
        let Some(transform) = self.window_viewport_transform() else {
            return false;
        };
        let Some(logical) = transform.document_to_logical(point) else {
            return false;
        };
        logical.x >= 0.0
            && logical.y >= 0.0
            && logical.x * self.scale < f64::from(self.width_px)
            && logical.y * self.scale < f64::from(self.height_px)
    }

    pub(crate) fn client_css_for_document(self, point: Point) -> Option<[f64; 2]> {
        let logical = self
            .window_viewport_transform()?
            .document_to_logical(point)?;
        let origin = self.origin_client_px?;
        Some([
            logical.x + origin.x / self.scale,
            logical.y + origin.y / self.scale,
        ])
    }

    #[cfg(windows)]
    fn contains_client_point(self, point: Point) -> bool {
        let Some(origin) = self.origin_client_px else {
            return false;
        };
        point.x >= origin.x
            && point.y >= origin.y
            && point.x < origin.x + f64::from(self.width_px)
            && point.y < origin.y + f64::from(self.height_px)
    }

    #[cfg(windows)]
    pub(crate) fn document_point_for_client(self, point: Point) -> Option<Point> {
        if !self.contains_client_point(point) {
            return None;
        }
        Some(self.recorder_mapping()?.document_point(point))
    }

    pub(crate) fn window_viewport_transform(self) -> Option<ViewportTransform> {
        let transform = ViewportTransform {
            revision: self.revision,
            window_origin_physical: self.origin_client_px?,
            physical_size: [self.width_px, self.height_px],
            dpi_scale: self.scale,
            pan: self.pan,
            zoom: self.zoom,
            rotation_radians: self.rotation_radians,
            mirrored_horizontal: self.mirrored_horizontal,
        };
        transform.validate().ok()
    }
}

/// Bounded native-input handoff shared by the Win32 hook and GPU paint source.
#[derive(Clone)]
pub(crate) struct LiveInkBridge {
    inner: Arc<LiveInkInner>,
}

pub(crate) struct SampleDevice {
    device: wgpu::Device,
    queue: wgpu::Queue,
    painter: Mutex<Option<nyatidraw_paint_gpu::BrushSamplePainter>>,
}

impl SampleDevice {
    pub(crate) fn render(
        &self,
        sample: &nyatidraw_editor_ui::brush_preview::Sample,
    ) -> nyatidraw_editor_ui::preview::PreviewResult {
        let copy = self
            .painter
            .lock()
            .map_err(|_| "brush sample busy")?
            .get_or_insert_with(|| {
                nyatidraw_paint_gpu::BrushSamplePainter::new(&self.device, &self.queue)
            })
            .paint(&sample.dabs, sample.color, sample.erase, sample.effect)?;
        let frame = copy.resolve().map_err(|e| format!("{e:?}"))?;
        Ok((frame.width, frame.height, frame.pixels))
    }
}

type PanelReply = async_channel::Sender<Result<nyatidraw_paint_gpu::StagedPlane, String>>;
type PanelRequests = std::collections::BTreeMap<
    Option<nyatidraw_api::LayerId>,
    (nyatidraw_api::PanelSample, PanelReply),
>;

struct LiveInkInner {
    save_state: crate::native_canvas::SaveState,
    panel_requests: Mutex<PanelRequests>,
    sample_device: Mutex<Option<Arc<SampleDevice>>>,
    canvas_input_mode: AtomicU8,
    canvas_input_mode_writable: bool,
    pressure_preset: AtomicU8,
    pressure_preset_writable: bool,
    free_transform_scaling: AtomicBool,
    layout: OnceLock<crate::layout_store::LayoutStore>,
    workspace_appearance: Mutex<crate::workspace_appearance::WorkspaceAppearance>,
    raw_input: Mutex<RawInputState>,
    canvas_viewport: Mutex<CanvasViewportSnapshot>,
    editor_commands: Mutex<VecDeque<CanvasCommand>>,
    command_capacity: usize,
    next_command_id: AtomicU64,
    protocol: Mutex<ProtocolMailbox>,
    export: Mutex<ExportMailbox>,
    navigator: Mutex<NavigatorSnapshot>,
    layer_thumbnails: Mutex<LayerThumbnailSnapshot>,
    frame_thumbnails: Mutex<nyatidraw_editor_ui::preview::FrameThumbnailCache>,
    picker: Mutex<Option<PickerSnapshot>>,
    brush_hover: Mutex<Option<[f64; 2]>>,
    picker_epoch: AtomicU64,
    project_epoch: AtomicU64,
    canvas_client_css_origin: Mutex<Option<[f64; 2]>>,
    activation_notice: Mutex<Option<String>>,
    transfer: Mutex<Option<crate::outlink::Transfer>>,
    saving_as: AtomicBool,
    redraw_notifier: Mutex<Option<Notifier>>,
    ui_notifier: Mutex<Option<Notifier>>,
    redraw_requested: AtomicBool,
    fatal_input_quarantine: AtomicBool,
    navigation_tool: AtomicBool,
    closing: AtomicBool,
    retiring: AtomicBool,
    close_status: Mutex<CloseStatus>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum CloseStatus {
    Open,
    SavingProject,
    Exporting,
    Failed {
        project_saved: bool,
        project_path: String,
    },
    Ready,
}

type Notifier = Arc<dyn Fn() + Send + Sync + 'static>;

struct ProtocolMailbox {
    projection: UiProjection,
    latest_event: Option<EventEnvelope>,
    last_rejection: Option<nyatidraw_api::CommandRejectReason>,
    tracked_receipt: Option<(CommandId, Option<EditorEvent>)>,
    next_event_sequence: u64,
}

/// Desktop-private export state. It is intentionally separate from the
/// semantic editor projection: export completion must wake the UI, but it must
/// not make a command rendered against the document projection stale.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ExportStatus {
    Idle,
    Waiting { generation: u64 },
    Queued { generation: u64 },
    Running { generation: u64 },
    Current { generation: u64 },
    Failed { generation: u64 },
}

impl ExportStatus {
    pub(crate) fn generation(self) -> Option<u64> {
        match self {
            Self::Idle => None,
            Self::Waiting { generation }
            | Self::Queued { generation }
            | Self::Running { generation }
            | Self::Current { generation }
            | Self::Failed { generation } => Some(generation),
        }
    }

    fn progression(self) -> u8 {
        match self {
            Self::Idle => 0,
            Self::Waiting { .. } => 1,
            Self::Queued { .. } => 2,
            Self::Running { .. } => 3,
            Self::Current { .. } | Self::Failed { .. } => 4,
        }
    }
}

struct ExportMailbox {
    status: ExportStatus,
}

// Admission, edit pausing, clean-Begin recovery and temporary intent are
// independent gates; combining them into one enum would hide valid overlaps.
#[allow(clippy::struct_excessive_bools)]
struct RawInputState {
    performance_batch_start: Option<std::time::Instant>,
    queue: InputQueue,
    /// Bounded retry lane for transitions encountered while the primary queue
    /// contains only transitions. The producer never waits for the consumer.
    pending_transitions: VecDeque<QueuedSample>,
    transition_capacity: usize,
    begins: VecDeque<BeginMetadata>,
    admission_layer: LayerId,
    admitted_active: bool,
    last_gesture_end: Option<std::time::Instant>,
    admitted_temporary_picker: bool,
    temporary_read_pending: Option<(u64, u64)>,
    edit_paused: bool,
    skipped_edit_gesture: bool,
    discontinuity: Option<InputDiscontinuity>,
    stats: InputSafetyStats,
}

struct BeginMetadata {
    sequence: u64,
    layer: LayerId,
    temporary_picker: bool,
    picker_epoch: u64,
    transform_scale_mode: TransformScaleMode,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct NativeInputIntent {
    pub(crate) temporary_picker: bool,
    pub(crate) shift_at_begin: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct InputDiscontinuity {
    pub(crate) first_lost_sequence: u64,
    pub(crate) first_lost_phase: PointerPhase,
    pub(crate) quarantined_before_ack: u64,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct InputSafetyStats {
    pub(crate) discontinuities_latched: u64,
    pub(crate) discontinuities_acknowledged: u64,
    pub(crate) quarantined_after_discontinuity: u64,
    pub(crate) quarantined_after_fatal: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AdmittedSample {
    pub(crate) queued: QueuedSample,
    /// The authoritative active layer observed when this Begin was admitted.
    /// Non-Begin samples intentionally carry no UI/editor state.
    pub(crate) begin_layer: Option<LayerId>,
    /// Begin-only intent, ordered with the raw sample rather than UI commands.
    pub(crate) temporary_picker: bool,
    pub(crate) picker_epoch: u64,
    pub(crate) transform_scale_mode: TransformScaleMode,
}

impl AdmittedSample {
    fn new(queued: QueuedSample) -> Self {
        Self {
            queued,
            begin_layer: None,
            temporary_picker: false,
            picker_epoch: 0,
            transform_scale_mode: TransformScaleMode::default(),
        }
    }
}

impl LiveInkBridge {
    /// Called once by the primary shell before creating the canvas or UI.
    pub(crate) fn enable_layout_persistence(
        &self,
    ) -> Option<nyatidraw_editor_ui::layout_store::PanelHeights> {
        let weak = Arc::downgrade(&self.inner);
        let (store, tree, legacy_heights) =
            crate::layout_store::LayoutStore::open(Arc::new(move || {
                if let Some(inner) = weak.upgrade() {
                    Self { inner }.notify_ui();
                }
            }));
        if self.inner.layout.set(store).is_ok() {
            *self
                .inner
                .workspace_appearance
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                crate::workspace_appearance::WorkspaceAppearance::load();
            self.inner
                .protocol
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .projection
                .dock = tree;
            legacy_heights
        } else {
            None
        }
    }

    pub(crate) fn persist_layout(&self, tree: &nyatidraw_api::DockTree) {
        if let Some(store) = self.inner.layout.get() {
            store.submit(tree);
        }
    }

    pub(crate) fn layout_notice(&self) -> Option<String> {
        self.inner
            .layout
            .get()
            .and_then(crate::layout_store::LayoutStore::notice)
    }

    pub(crate) fn workspace_appearance(&self) -> crate::workspace_appearance::WorkspaceAppearance {
        *self
            .inner
            .workspace_appearance
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn set_workspace_appearance(
        &self,
        appearance: crate::workspace_appearance::WorkspaceAppearance,
    ) {
        let mut current = self
            .inner
            .workspace_appearance
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *current == appearance {
            return;
        }
        *current = appearance;
        drop(current);
        if let Some(store) = self.inner.layout.get() {
            store.submit_appearance(appearance);
        }
        self.request_redraw();
        self.notify_ui();
    }

    pub(crate) fn flush_layout(&self) {
        if let Some(store) = self.inner.layout.get() {
            store.flush();
        }
    }

    pub(crate) fn with_capacity(capacity: usize, initial_layer: LayerId) -> Self {
        let (pressure_preset, pressure_preset_writable) = crate::pressure_preferences::load();
        let (canvas_input_mode, canvas_input_mode_writable) = crate::input_preferences::load();
        Self {
            inner: Arc::new(LiveInkInner {
                save_state: crate::native_canvas::SaveState::default(),
                canvas_input_mode: AtomicU8::new(canvas_input_mode as u8),
                canvas_input_mode_writable,
                pressure_preset: AtomicU8::new(pressure_preset as u8),
                pressure_preset_writable,
                free_transform_scaling: AtomicBool::new(false),
                layout: OnceLock::new(),
                workspace_appearance: Mutex::new(
                    crate::workspace_appearance::WorkspaceAppearance::default(),
                ),
                raw_input: Mutex::new(RawInputState {
                    performance_batch_start: None,
                    queue: InputQueue::with_capacity(capacity),
                    pending_transitions: VecDeque::with_capacity(capacity),
                    transition_capacity: capacity,
                    begins: VecDeque::with_capacity(capacity.saturating_mul(2)),
                    admission_layer: initial_layer,
                    admitted_active: false,
                    last_gesture_end: None,
                    admitted_temporary_picker: false,
                    temporary_read_pending: None,
                    edit_paused: false,
                    skipped_edit_gesture: false,
                    discontinuity: None,
                    stats: InputSafetyStats::default(),
                }),
                canvas_viewport: Mutex::new(CanvasViewportSnapshot::unavailable()),
                editor_commands: Mutex::new(VecDeque::with_capacity(64)),
                command_capacity: 64,
                next_command_id: AtomicU64::new(1),
                protocol: Mutex::new(ProtocolMailbox {
                    projection: UiProjection::empty(),
                    latest_event: None,
                    last_rejection: None,
                    tracked_receipt: None,
                    next_event_sequence: 1,
                }),
                export: Mutex::new(ExportMailbox {
                    status: ExportStatus::Idle,
                }),
                panel_requests: Mutex::default(),
                navigator: Mutex::new(NavigatorSnapshot::default()),
                sample_device: Mutex::new(None),
                layer_thumbnails: Mutex::new(LayerThumbnailSnapshot::default()),
                frame_thumbnails: Mutex::new(
                    nyatidraw_editor_ui::preview::FrameThumbnailCache::default(),
                ),
                picker: Mutex::new(None),
                brush_hover: Mutex::new(None),
                picker_epoch: AtomicU64::new(0),
                project_epoch: AtomicU64::new(0),
                canvas_client_css_origin: Mutex::new(None),
                activation_notice: Mutex::new(None),
                transfer: Mutex::new(None),
                saving_as: AtomicBool::new(false),
                redraw_notifier: Mutex::new(None),
                ui_notifier: Mutex::new(None),
                redraw_requested: AtomicBool::new(false),
                fatal_input_quarantine: AtomicBool::new(false),
                navigation_tool: AtomicBool::new(false),
                closing: AtomicBool::new(false),
                retiring: AtomicBool::new(false),
                close_status: Mutex::new(CloseStatus::Open),
            }),
        }
    }

    /// Enqueues one sample and reports whether the event loop needs one wake-up.
    pub(crate) fn push(&self, sample: StylusSample) -> Result<bool, PushError> {
        self.push_native_input(sample, NativeInputIntent::default())
    }

    pub(crate) fn transform_scale_mode(&self) -> TransformScaleMode {
        if self.inner.free_transform_scaling.load(Ordering::Relaxed) {
            TransformScaleMode::Free
        } else {
            TransformScaleMode::Proportional
        }
    }

    pub(crate) fn set_transform_scale_mode(&self, mode: TransformScaleMode) {
        self.inner
            .free_transform_scaling
            .store(mode == TransformScaleMode::Free, Ordering::Relaxed);
        self.notify_ui();
    }

    pub(crate) fn pressure_preset(&self) -> PressurePreset {
        match self.inner.pressure_preset.load(Ordering::Relaxed) {
            0 => PressurePreset::Linear,
            2 => PressurePreset::Softer,
            _ => PressurePreset::Soft,
        }
    }

    pub(crate) fn canvas_input_mode(&self) -> nyatidraw_input::CanvasInputMode {
        use nyatidraw_input::CanvasInputMode;
        match self.inner.canvas_input_mode.load(Ordering::Relaxed) {
            1 => CanvasInputMode::Pen,
            2 => CanvasInputMode::Finger,
            _ => CanvasInputMode::Auto,
        }
    }

    pub(crate) fn set_canvas_input_mode(
        &self,
        mode: nyatidraw_input::CanvasInputMode,
    ) -> Result<(), String> {
        if !self.inner.canvas_input_mode_writable {
            return Err("저장된 입력 설정을 읽지 못해 원본을 보존합니다".into());
        }
        crate::input_preferences::save(mode)?;
        self.inner
            .canvas_input_mode
            .store(mode as u8, Ordering::Relaxed);
        self.notify_ui();
        Ok(())
    }

    pub(crate) fn set_pressure_preset(&self, preset: PressurePreset) -> Result<(), String> {
        if !self.inner.pressure_preset_writable {
            return Err("저장된 펜 필압 설정을 읽지 못해 원본을 보존합니다".into());
        }
        crate::pressure_preferences::save(preset)?;
        self.inner
            .pressure_preset
            .store(preset as u8, Ordering::Relaxed);
        self.notify_ui();
        Ok(())
    }

    pub(crate) fn push_native_input(
        &self,
        sample: StylusSample,
        intent: NativeInputIntent,
    ) -> Result<bool, PushError> {
        let performance_start = crate::performance::start();
        if sample.phase == PointerPhase::Cancel {
            self.invalidate_picker();
        }
        let mut raw = self.raw_input();
        if self.is_closing() || self.inner.saving_as.load(Ordering::Acquire) {
            return Err(PushError::TransitionQueueFull);
        }
        if self.inner.fatal_input_quarantine.load(Ordering::Acquire) {
            raw.stats.quarantined_after_fatal = raw.stats.quarantined_after_fatal.saturating_add(1);
            return Err(PushError::TransitionQueueFull);
        }
        if let Some(mut discontinuity) = raw.discontinuity {
            discontinuity.quarantined_before_ack =
                discontinuity.quarantined_before_ack.saturating_add(1);
            raw.discontinuity = Some(discontinuity);
            raw.stats.quarantined_after_discontinuity =
                raw.stats.quarantined_after_discontinuity.saturating_add(1);
            return Err(PushError::TransitionQueueFull);
        }

        if raw.edit_paused || raw.temporary_read_pending.is_some() {
            if sample.phase == PointerPhase::Begin {
                raw.skipped_edit_gesture = true;
                eprintln!(
                    "native-input event=gesture-not-admitted reason=selection-edit sequence={} resume=clean-begin",
                    sample.sequence
                );
            }
            return Err(PushError::AdmissionPaused);
        }
        if raw.skipped_edit_gesture {
            if sample.phase != PointerPhase::Begin {
                return Err(PushError::AdmissionPaused);
            }
            raw.skipped_edit_gesture = false;
        }
        let admission_layer = raw.admission_layer;
        let queued = QueuedSample::new(sample);
        match raw.queue.push_queued(queued) {
            Ok(()) => {}
            Err(error @ PushError::TransitionQueueFull) if sample.phase != PointerPhase::Move => {
                if raw.pending_transitions.len() >= raw.transition_capacity {
                    raw.discontinuity = Some(InputDiscontinuity {
                        first_lost_sequence: sample.sequence,
                        first_lost_phase: sample.phase,
                        quarantined_before_ack: 0,
                    });
                    raw.stats.discontinuities_latched =
                        raw.stats.discontinuities_latched.saturating_add(1);
                    let total = raw.stats.discontinuities_latched;
                    drop(raw);
                    self.invalidate_picker();
                    eprintln!(
                        "native-input event=input-discontinuity-latched first_lost_sequence={} phase={:?} total={} admission=quarantine-until-consumer-ack",
                        sample.sequence, sample.phase, total,
                    );
                    self.request_redraw();
                    return Err(error);
                }
                raw.pending_transitions.push_back(queued);
            }
            Err(error) => return Err(error),
        }
        if raw.performance_batch_start.is_none() {
            raw.performance_batch_start = performance_start;
        }
        if sample.phase == PointerPhase::Begin {
            raw.admitted_active = true;
            raw.admitted_temporary_picker = intent.temporary_picker;
            raw.begins.push_back(BeginMetadata {
                sequence: sample.sequence,
                layer: admission_layer,
                temporary_picker: intent.temporary_picker,
                picker_epoch: self.picker_epoch(),
                transform_scale_mode: self
                    .transform_scale_mode()
                    .with_shift(intent.shift_at_begin),
            });
        } else if matches!(sample.phase, PointerPhase::End | PointerPhase::Cancel) {
            raw.admitted_active = false;
            raw.last_gesture_end = Some(std::time::Instant::now());
            raw.temporary_read_pending = (sample.phase == PointerPhase::End
                && raw.admitted_temporary_picker)
                .then_some((sample.device_id, sample.sequence));
            raw.admitted_temporary_picker = false;
        }
        drop(raw);
        Ok(self.request_redraw())
    }

    /// Atomically excludes an in-flight or newly admitted stroke before a CPU edit.
    /// Resume only after CPU/GPU selection state is ready for the next Begin.
    pub(crate) fn try_pause_for_edit(&self) -> bool {
        let mut raw = self.raw_input();
        if self.is_closing()
            || self.inner.fatal_input_quarantine.load(Ordering::Acquire)
            || raw.admitted_active
            || !raw.queue.is_empty()
            || !raw.pending_transitions.is_empty()
            || raw.discontinuity.is_some()
        {
            return false;
        }
        raw.edit_paused = true;
        true
    }

    pub(crate) fn resume_after_edit(&self) {
        self.raw_input().edit_paused = false;
    }

    /// Separate from ordinary edit pauses: unrelated UI commands cannot release
    /// a read-before-paint barrier established by the admitted temporary End.
    pub(crate) fn complete_temporary_pick(&self, sequence: (u64, u64)) {
        let mut raw = self.raw_input();
        if raw.temporary_read_pending == Some(sequence) {
            raw.temporary_read_pending = None;
        }
    }

    pub(crate) fn temporary_pick_pending(&self) -> bool {
        self.raw_input().temporary_read_pending.is_some()
    }

    /// Enqueues one versioned semantic command. This bounded lane cannot carry
    /// raw input samples and is never touched by UI per stylus sample.
    pub(crate) fn push_editor_command(
        &self,
        based_on: Revision,
        command: EditorCommand,
    ) -> Result<CommandId, CanvasCommandQueueFull> {
        self.push_editor_command_inner(based_on, command, false, None)
    }

    pub(crate) fn push_tracked_command(
        &self,
        based_on: Revision,
        command: EditorCommand,
    ) -> Result<CommandId, CanvasCommandQueueFull> {
        self.push_editor_command_inner(based_on, command, true, None)
    }

    pub(crate) fn push_assisted_command(
        &self,
        epoch: u64,
        based_on: Revision,
        command: EditorCommand,
    ) -> Result<CommandId, CanvasCommandQueueFull> {
        if self.project_epoch() != epoch {
            return Err(CanvasCommandQueueFull);
        }
        self.push_editor_command_inner(based_on, command, true, Some(epoch))
    }

    pub(crate) fn request_document(
        &self,
        request: crate::native_canvas::assistant::Request,
    ) -> Result<(), String> {
        let mut commands = self
            .inner
            .editor_commands
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.workspace_failed()
            || self.is_closing()
            || self.inner.saving_as.load(Ordering::Acquire)
            || commands.len() >= self.inner.command_capacity
        {
            return Err("The editor cannot accept another request right now.".into());
        }
        commands.push_back(CanvasCommand::Document(Box::new(request)));
        drop(commands);
        self.request_redraw();
        Ok(())
    }

    fn push_editor_command_inner(
        &self,
        based_on: Revision,
        command: EditorCommand,
        track: bool,
        assisted_epoch: Option<u64>,
    ) -> Result<CommandId, CanvasCommandQueueFull> {
        if matches!(&command, EditorCommand::Edit(nyatidraw_api::EditCommand::SelectLasso { vertices } | nyatidraw_api::EditCommand::CombineLasso { vertices, .. }) if !(3..=4096).contains(&vertices.len()))
        {
            return Err(CanvasCommandQueueFull);
        }
        if self.workspace_failed() {
            return Err(CanvasCommandQueueFull);
        }
        let id = CommandId(u128::from(
            self.inner.next_command_id.fetch_add(1, Ordering::Relaxed),
        ));
        let mut commands = self
            .inner
            .editor_commands
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.is_closing() || self.inner.saving_as.load(Ordering::Acquire) {
            return Err(CanvasCommandQueueFull);
        }
        if commands.len() >= self.inner.command_capacity {
            return Err(CanvasCommandQueueFull);
        }
        if let EditorCommand::Edit(nyatidraw_api::EditCommand::FreeTransform(
            nyatidraw_api::TransformCommand::ImportRaster(import),
        )) = &command
        {
            let length = nyatidraw_paint_cpu::RasterFragment::byte_len([0, 0], import.size)
                .map_err(|_| CanvasCommandQueueFull)?;
            if import.project_epoch != self.project_epoch()
                || import.pixels.len() != length
                || commands.iter().any(|queued| {
                    matches!(
                        queued,
                        CanvasCommand::Ui(CommandEnvelope {
                            command: EditorCommand::Edit(
                                nyatidraw_api::EditCommand::FreeTransform(
                                    nyatidraw_api::TransformCommand::ImportRaster(_)
                                )
                            ),
                            ..
                        })
                    )
                })
            {
                return Err(CanvasCommandQueueFull);
            }
        }
        if track {
            let mut protocol = self
                .inner
                .protocol
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if protocol.tracked_receipt.is_some() {
                return Err(CanvasCommandQueueFull);
            }
            protocol.tracked_receipt = Some((id, None));
        }
        let envelope = CommandEnvelope {
            id,
            based_on,
            command,
        };
        commands.push_back(match assisted_epoch {
            Some(epoch) => CanvasCommand::Assisted { epoch, envelope },
            None => CanvasCommand::Ui(envelope),
        });
        drop(commands);
        self.request_redraw();
        Ok(id)
    }

    /// Enqueues a UI command against the authoritative projection observed at
    /// the instant the event handler runs, not against a captured revision.
    pub(crate) fn push_ui_editor_command(
        &self,
        command: EditorCommand,
    ) -> Result<CommandId, CanvasCommandQueueFull> {
        let based_on = self
            .inner
            .protocol
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .projection
            .revision;
        self.push_editor_command(based_on, command)
    }

    pub(crate) fn push_native_viewport(
        &self,
        command: nyatidraw_api::ViewportCommand,
    ) -> Result<(), CanvasCommandQueueFull> {
        let mut commands = self
            .inner
            .editor_commands
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.workspace_failed() || self.is_closing() || self.is_saving_as() {
            return Err(CanvasCommandQueueFull);
        }
        if let (
            Some(CanvasCommand::NativeViewport {
                command:
                    nyatidraw_api::ViewportCommand::PanBy {
                        logical_x: x,
                        logical_y: y,
                    },
                ..
            }),
            nyatidraw_api::ViewportCommand::PanBy {
                logical_x,
                logical_y,
            },
        ) = (commands.back_mut(), command)
            && let (Some(next_x), Some(next_y)) =
                (x.checked_add(logical_x), y.checked_add(logical_y))
        {
            *x = next_x;
            *y = next_y;
            drop(commands);
            self.request_redraw();
            return Ok(());
        }
        if commands.len() >= self.inner.command_capacity {
            return Err(CanvasCommandQueueFull);
        }
        let id = CommandId(u128::from(
            self.inner.next_command_id.fetch_add(1, Ordering::Relaxed),
        ));
        commands.push_back(CanvasCommand::NativeViewport { id, command });
        drop(commands);
        self.request_redraw();
        Ok(())
    }

    pub(crate) fn drain_editor_commands(&self, output: &mut Vec<CanvasCommand>) {
        output.clear();
        let mut commands = self
            .inner
            .editor_commands
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        output.extend(commands.drain(..));
    }

    /// Publishes the renderer/editor authority's response and immutable UI
    /// projection, then wakes the UI.
    pub(crate) fn publish_editor_event(
        &self,
        event: EditorEvent,
        projection: Option<UiProjection>,
    ) {
        if self.inner.fatal_input_quarantine.load(Ordering::Acquire)
            && projection.as_ref().is_some_and(|projection| {
                !matches!(projection.workspace, WorkspaceProjection::Error { .. })
            })
        {
            self.notify_ui();
            return;
        }
        {
            let mut protocol = self
                .inner
                .protocol
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(projection) = projection {
                if projection.revision < protocol.projection.revision {
                    eprintln!(
                        "native-ui event=projection-publication-ignored reason=revision-regression incoming={} current={}",
                        projection.revision.0, protocol.projection.revision.0,
                    );
                    return;
                }
                protocol.projection = projection;
            }
            if let Some((id, receipt)) = protocol.tracked_receipt.as_mut()
                && matches!(
                    &event,
                    EditorEvent::CommandAccepted { command, .. }
                        | EditorEvent::CommandRejected { command, .. } if command == id
                )
            {
                *receipt = Some(event.clone());
            } else if let EditorEvent::CommandRejected { reason, .. } = &event {
                protocol.last_rejection = Some(*reason);
            }
            let sequence = protocol.next_event_sequence;
            protocol.next_event_sequence = protocol.next_event_sequence.saturating_add(1);
            protocol.latest_event = Some(EventEnvelope { sequence, event });
        }
        self.notify_ui();
    }

    pub(crate) fn protocol_snapshot(&self) -> (UiProjection, Option<EventEnvelope>) {
        let protocol = self
            .inner
            .protocol
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (protocol.projection.clone(), protocol.latest_event.clone())
    }

    pub(crate) fn view_update(&self) -> (UiProjection, Option<nyatidraw_api::CommandRejectReason>) {
        let mut protocol = self
            .inner
            .protocol
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (protocol.projection.clone(), protocol.last_rejection.take())
    }

    pub(crate) fn set_brush_hover(&self, point: Option<[f64; 2]>) {
        let mut hover = self
            .inner
            .brush_hover
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *hover != point {
            *hover = point;
            drop(hover);
            self.request_redraw();
        }
    }

    pub(crate) fn brush_hover(&self) -> Option<([f64; 2], f64)> {
        let point = (*self
            .inner
            .brush_hover
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner))?;
        Some((point, self.brush_diameter()?))
    }

    pub(crate) fn brush_diameter(&self) -> Option<f64> {
        use nyatidraw_api::DrawingTool;
        let protocol = self
            .inner
            .protocol
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let p = &protocol.projection;
        (matches!(p.workspace, WorkspaceProjection::Ready)
            && !p.animation.playing
            && !p.edit.busy
            && p.edit.transform.is_none()
            && p.edit.color_adjustment.is_none()
            && matches!(
                p.drawing_tool,
                DrawingTool::Pencil | DrawingTool::Pen | DrawingTool::Brush | DrawingTool::Eraser
            ))
        .then_some(f64::from(p.brush_size_tenths) / 10.0)
    }

    pub(crate) fn take_command_receipt(&self, id: u128) -> Option<Result<(), String>> {
        let mut protocol = self
            .inner
            .protocol
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (tracked, event) = protocol.tracked_receipt.as_ref()?;
        if tracked.0 != id {
            return None;
        }
        let result = match event {
            Some(EditorEvent::CommandAccepted { .. }) => Ok(()),
            Some(EditorEvent::CommandRejected { reason, .. }) => {
                Err(format!("요청을 적용하지 못했습니다: {reason:?}"))
            }
            _ => match &protocol.projection.workspace {
                WorkspaceProjection::Error { summary } => Err(summary.clone()),
                _ => return None,
            },
        };
        protocol.tracked_receipt = None;
        Some(result)
    }

    pub(crate) fn abandon_command_receipt(&self, id: u128) {
        let mut protocol = self
            .inner
            .protocol
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if protocol
            .tracked_receipt
            .as_ref()
            .is_some_and(|(tracked, _)| tracked.0 == id)
        {
            protocol.tracked_receipt = None;
        }
    }

    pub(crate) fn project_epoch(&self) -> u64 {
        self.inner.project_epoch.load(Ordering::Acquire)
    }

    /// Clears only process-local presentation and admission state before the
    /// canvas replaces one already-drained durable project with another.
    ///
    /// The last revision is retained so a newly opened document can publish a
    /// strictly newer projection. No raw sample, queued command, preview, or
    /// export state from the previous document can cross this boundary.
    pub(crate) fn reset_for_project_activation(&self) {
        self.inner.project_epoch.fetch_add(1, Ordering::AcqRel);
        self.invalidate_picker();
        // The next document must submit its own frame before a native Begin
        // can use a mapping. Surface geometry is still owned by the UI thread.
        {
            let mut viewport = self.canvas_viewport();
            viewport.origin_client_px = None;
            viewport.revision = viewport.revision.wrapping_add(1);
        }
        self.inner
            .fatal_input_quarantine
            .store(false, Ordering::Release);
        self.inner.navigation_tool.store(false, Ordering::Release);
        {
            let mut raw = self.raw_input();
            while raw.queue.pop().is_some() {}
            raw.pending_transitions.clear();
            raw.begins.clear();
            raw.performance_batch_start = None;
            raw.discontinuity = None;
            raw.last_gesture_end = None;
            raw.admitted_active = false;
            raw.admitted_temporary_picker = false;
            raw.temporary_read_pending = None;
            raw.edit_paused = false;
            raw.skipped_edit_gesture = false;
        }
        self.inner
            .editor_commands
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        {
            let mut protocol = self
                .inner
                .protocol
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let previous = protocol.projection.clone();
            let mut next = UiProjection::empty();
            next.revision = previous.revision;
            next.dock = previous.dock;
            next.drawing_tool = previous.drawing_tool;
            next.brush_size_tenths = previous.brush_size_tenths;
            next.recent_brush_sizes = previous.recent_brush_sizes;
            next.brush_opacity_u16 = previous.brush_opacity_u16;
            next.brush_color = previous.brush_color;
            next.recent_colors = previous.recent_colors;
            protocol.projection = next;
            protocol.latest_event = None;
            protocol.last_rejection = None;
            protocol.tracked_receipt = None;
        }
        self.inner
            .export
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .status = ExportStatus::Idle;
        *self
            .inner
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = NavigatorSnapshot::default();
        self.take_panel_requests();
        *self
            .inner
            .layer_thumbnails
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = LayerThumbnailSnapshot::default();
        *self
            .inner
            .frame_thumbnails
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            nyatidraw_editor_ui::preview::FrameThumbnailCache::default();
        *self
            .inner
            .activation_notice
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        self.request_redraw();
        self.notify_ui();
    }

    /// A failed secondary activation must be visible, but unlike a writer or
    /// GPU failure it must not quarantine the still-open current document.
    pub(crate) fn publish_activation_notice(&self, summary: String) {
        *self
            .inner
            .activation_notice
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(summary);
        self.notify_ui();
    }

    pub(crate) fn activation_notice_snapshot(&self) -> Option<String> {
        self.inner
            .activation_notice
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Returns the latest result for the colocated PNG only. This mailbox has
    /// no raw samples, document pixels, or GPU objects.
    pub(crate) fn export_status_snapshot(&self) -> ExportStatus {
        self.inner
            .export
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .status
    }

    /// Restore the source's PNG failure after its writer has joined and a new
    /// writer is being installed with generation zero. Admission must remain
    /// paused across this boundary; no old worker may publish afterward.
    pub(crate) fn restore_export_failure_after_reopen(&self, previous: ExportStatus) {
        if matches!(previous, ExportStatus::Failed { .. }) {
            self.inner
                .export
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .status = ExportStatus::Failed { generation: 0 };
            self.notify_ui();
        }
    }

    /// Publishes monotonic export progress. A delayed worker from an older
    /// generation, or a late Queued notification after Running, cannot replace
    /// a newer visible result.
    pub(crate) fn publish_export_status(&self, incoming: ExportStatus) {
        let changed = {
            let mut export = self
                .inner
                .export
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let replace = match (export.status.generation(), incoming.generation()) {
                (None, Some(_)) => true,
                (Some(current), Some(next)) if next > current => true,
                (Some(current), Some(next)) if next == current => {
                    incoming.progression() >= export.status.progression()
                }
                _ => false,
            };
            if replace && export.status != incoming {
                export.status = incoming;
                true
            } else {
                false
            }
        };
        if changed {
            self.notify_ui();
            if matches!(
                incoming,
                ExportStatus::Current { .. } | ExportStatus::Failed { .. }
            ) {
                self.request_redraw();
            }
        }
    }

    /// A writer that stops unexpectedly cannot leave the UI reporting an
    /// export that will never finish. A completed PNG remains a completed PNG;
    /// only work still waiting on that writer becomes failed.
    pub(crate) fn fail_incomplete_export(&self) {
        let changed = {
            let mut export = self
                .inner
                .export
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match export.status {
                ExportStatus::Waiting { generation }
                | ExportStatus::Queued { generation }
                | ExportStatus::Running { generation } => {
                    export.status = ExportStatus::Failed { generation };
                    true
                }
                ExportStatus::Idle | ExportStatus::Current { .. } | ExportStatus::Failed { .. } => {
                    false
                }
            }
        };
        if changed {
            self.notify_ui();
        }
    }

    /// Returns the single latest disposable navigator artifact. It lives next
    /// to, rather than inside, the semantic UI projection so pixel payloads
    /// cannot enter the command protocol.
    pub(crate) fn navigator_snapshot(&self) -> NavigatorSnapshot {
        self.inner
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn picker_epoch(&self) -> u64 {
        self.inner.picker_epoch.load(Ordering::Acquire)
    }

    /// The native child's input mapping stays child-local. Only disposable UI
    /// feedback adds the child's measured position in the parent client area.
    pub(crate) fn set_canvas_client_css_origin(&self, origin: Option<[f64; 2]>) {
        let changed = {
            let mut current = self
                .inner
                .canvas_client_css_origin
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *current == origin {
                false
            } else {
                *current = origin;
                true
            }
        };
        if changed {
            self.invalidate_picker();
        }
    }

    pub(crate) fn picker_client_css(&self, point: Point) -> Option<[f64; 2]> {
        let origin = (*self
            .inner
            .canvas_client_css_origin
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner))?;
        let local = self
            .canvas_viewport_snapshot()
            .client_css_for_document(point)?;
        Some([local[0] + origin[0], local[1] + origin[1]])
    }

    /// Invalidate even a read whose End already left the native adapter.
    pub(crate) fn invalidate_picker(&self) {
        self.inner.picker_epoch.fetch_add(1, Ordering::AcqRel);
        self.publish_picker_snapshot(None);
        self.request_redraw();
    }

    pub(crate) fn picker_snapshot(&self) -> Option<PickerSnapshot> {
        self.inner
            .picker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn publish_picker_snapshot(&self, snapshot: Option<PickerSnapshot>) {
        let changed = {
            let mut picker = self
                .inner
                .picker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *picker == snapshot {
                false
            } else {
                *picker = snapshot;
                true
            }
        };
        if changed {
            self.notify_ui();
        }
    }

    pub(crate) fn invalidate_navigator(&self) {
        self.invalidate_frame_thumbnails();
        let mut state = self
            .inner
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.revision = state.revision.wrapping_add(1);
        drop(state);
        self.notify_ui();
    }

    pub(crate) fn request_panel(&self, sample: nyatidraw_api::PanelSample, reply: PanelReply) {
        let mut requests = self
            .inner
            .panel_requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        requests.retain(|_, (_, tx)| !tx.is_closed());
        let key = sample.layer();
        if requests.len() <= crate::preview::MAX_LAYER_THUMBNAILS || requests.contains_key(&key) {
            requests.insert(key, (sample, reply));
        }
        drop(requests);
        self.request_redraw();
    }

    pub(crate) fn take_panel_requests(&self) -> PanelRequests {
        std::mem::take(
            &mut *self
                .inner
                .panel_requests
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    pub(crate) fn attach_sample_device(&self, device: &wgpu::Device, queue: &wgpu::Queue) {
        if let Ok(mut slot) = self.inner.sample_device.lock() {
            *slot = Some(Arc::new(SampleDevice {
                device: device.clone(),
                queue: queue.clone(),
                painter: Mutex::new(None),
            }));
        }
    }

    pub(crate) fn sample_device(&self) -> Option<Arc<SampleDevice>> {
        self.inner.sample_device.lock().ok()?.clone()
    }

    pub(crate) fn layer_thumbnail_snapshot(&self) -> LayerThumbnailSnapshot {
        self.inner
            .layer_thumbnails
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Merges a writer-owned durable thumbnail update. The worker's separate
    /// generation is monotonic even when undo moves to an older snapshot, so a
    /// delayed render cannot overwrite the visible current cache.
    pub(crate) fn publish_layer_thumbnails(
        &self,
        generation: u64,
        frames: impl IntoIterator<Item = LayerThumbnailFrame>,
    ) {
        let changed = {
            let mut thumbnails = self
                .inner
                .layer_thumbnails
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if generation < thumbnails.generation {
                return;
            }
            let mut changed = generation != thumbnails.generation;
            for mut frame in frames {
                let layer = frame.layer;
                if let Some(previous) = thumbnails.frames.get(&layer) {
                    if previous.as_ref() == &frame {
                        continue;
                    }
                    if previous.mask == frame.mask {
                        frame.mask.clone_from(&previous.mask);
                    }
                } else if thumbnails.frames.len() >= crate::preview::MAX_LAYER_THUMBNAILS {
                    continue;
                }
                thumbnails.frames.insert(layer, Arc::new(frame));
                changed = true;
            }
            thumbnails.generation = generation;
            changed
        };
        if changed {
            self.notify_ui();
        }
    }

    /// Publishes only changed viewport geometry. Raw stylus samples never
    /// enter this mailbox; callers update it from resolved render view/size.
    pub(crate) fn publish_navigator_viewport(&self, viewport: NavigatorViewport) {
        let changed = {
            let mut navigator = self
                .inner
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if navigator.viewport == Some(viewport) {
                false
            } else {
                navigator.viewport = Some(viewport);
                true
            }
        };
        if changed {
            self.notify_ui();
        }
    }

    pub(crate) fn clear_navigator_viewport(&self) {
        let changed = {
            let mut navigator = self
                .inner
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            navigator.viewport.take().is_some()
        };
        if changed {
            self.notify_ui();
        }
    }

    /// Latches the first fatal workspace error. The same mailbox projection is
    /// the renderer and UI authority until process restart/recovery.
    pub(crate) fn publish_workspace_error(&self, summary: String) -> bool {
        self.invalidate_picker();
        self.inner
            .fatal_input_quarantine
            .store(true, Ordering::Release);
        let published = {
            let mut protocol = self
                .inner
                .protocol
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if matches!(
                protocol.projection.workspace,
                WorkspaceProjection::Error { .. }
            ) {
                false
            } else {
                protocol.projection.workspace = WorkspaceProjection::Error { summary };
                protocol.projection.dirty = true;
                let revision = protocol
                    .projection
                    .advance_revision()
                    .unwrap_or(protocol.projection.revision);
                let sequence = protocol.next_event_sequence;
                protocol.next_event_sequence = protocol.next_event_sequence.saturating_add(1);
                protocol.latest_event = Some(EventEnvelope {
                    sequence,
                    event: EditorEvent::ProjectionChanged { revision },
                });
                true
            }
        };
        self.request_redraw();
        self.notify_ui();
        published
    }

    pub(crate) fn save_state(&self) -> &crate::native_canvas::SaveState {
        &self.inner.save_state
    }

    pub(crate) fn can_retry_project_save(&self) -> bool {
        self.workspace_failed() && !self.is_saving_as() && self.save_state().can_retry()
    }

    pub(crate) fn png_outdated(&self) -> bool {
        self.inner
            .protocol
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .projection
            .dirty
    }

    pub(crate) fn project_save_pending(&self) -> bool {
        self.save_state().pending()
    }

    pub(crate) fn autosave_input(&self) -> (bool, Option<std::time::Instant>) {
        let raw = self.raw_input();
        (
            raw.admitted_active || !raw.queue.is_empty() || !raw.pending_transitions.is_empty(),
            raw.last_gesture_end,
        )
    }

    pub(crate) fn workspace_failed(&self) -> bool {
        self.inner.fatal_input_quarantine.load(Ordering::Acquire)
    }

    pub(crate) fn is_closing(&self) -> bool {
        self.inner.closing.load(Ordering::Acquire) || self.inner.retiring.load(Ordering::Acquire)
    }

    pub(crate) fn queue_save_as(&self, path: std::path::PathBuf) -> Result<(), String> {
        self.queue_transfer(crate::outlink::Transfer::SaveAs(path))
    }

    #[cfg(any(target_os = "ios", all(test, feature = "save-probe")))]
    pub(crate) fn queue_switch(
        &self,
        path: std::path::PathBuf,
        new_canvas: Option<nyatidraw_api::CanvasSpec>,
    ) -> Result<(), String> {
        self.queue_transfer(crate::outlink::Transfer::Switch { path, new_canvas })
    }

    pub(crate) fn queue_transfer(&self, path: crate::outlink::Transfer) -> Result<(), String> {
        if self.protocol_snapshot().0.edit.transform.is_some() {
            return Err("변형을 확정하거나 취소한 뒤 저장하세요.".into());
        }
        let raw = self.raw_input();
        let commands = self
            .inner
            .editor_commands
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.is_closing()
            || self.workspace_failed()
            || self.inner.saving_as.swap(true, Ordering::AcqRel)
        {
            return Err("현재 저장 작업이 끝난 뒤 다시 시도해주세요".into());
        }
        *self
            .inner
            .transfer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(path);
        drop(commands);
        drop(raw);
        self.notify_ui();
        Ok(())
    }

    pub(crate) fn take_save_as(&self) -> Option<crate::outlink::Transfer> {
        self.inner
            .transfer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    pub(crate) fn finish_save_as(&self) {
        self.inner.saving_as.store(false, Ordering::Release);
        self.notify_ui();
    }

    pub(crate) fn is_saving_as(&self) -> bool {
        self.inner.saving_as.load(Ordering::Acquire)
    }

    pub(crate) fn begin_close(&self) -> bool {
        // Lock both admission lanes so the returned boundary includes every
        // previously accepted sample/command, with no late admission behind it.
        let raw = self.raw_input();
        let commands = self
            .inner
            .editor_commands
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.is_saving_as() {
            drop(commands);
            drop(raw);
            self.publish_activation_notice("다른 이름으로 저장이 끝난 뒤 종료해주세요".into());
            return false;
        }
        let first = !self.inner.closing.swap(true, Ordering::AcqRel);
        drop(commands);
        drop(raw);
        if first {
            self.invalidate_picker();
            self.publish_close_status(CloseStatus::SavingProject);
        }
        first
    }

    #[cfg(any(windows, test))]
    /// Framework teardown cannot reopen admission when an in-flight Save As
    /// releases its ordinary pause. Both lanes stay closed until process exit.
    pub(crate) fn begin_retirement(&self) {
        let raw = self.raw_input();
        let commands = self
            .inner
            .editor_commands
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.inner.retiring.store(true, Ordering::Release);
        self.inner.closing.store(true, Ordering::Release);
        drop(commands);
        drop(raw);
        self.invalidate_picker();
    }

    pub(crate) fn close_status(&self) -> CloseStatus {
        self.inner
            .close_status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn publish_close_status(&self, status: CloseStatus) {
        *self
            .inner
            .close_status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = status;
        self.notify_ui();
        self.request_redraw();
    }

    pub(crate) fn reopen_after_close_failure(&self) {
        self.reset_for_project_activation();
        self.inner.closing.store(false, Ordering::Release);
        self.publish_close_status(CloseStatus::Open);
    }

    pub(crate) fn set_admission_layer(&self, layer: LayerId) {
        self.raw_input().admission_layer = layer;
    }

    pub(crate) fn set_navigation_tool(&self, enabled: bool) {
        self.inner.navigation_tool.store(enabled, Ordering::Release);
    }

    pub(crate) fn navigation_tool(&self) -> bool {
        self.inner.navigation_tool.load(Ordering::Acquire)
    }

    pub(crate) fn set_redraw_notifier(&self, notifier: Notifier) {
        *self
            .inner
            .redraw_notifier
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(notifier);
        if self.inner.redraw_requested.load(Ordering::Acquire) {
            self.notify_redraw();
        }
    }

    pub(crate) fn set_ui_notifier(&self, notifier: Notifier) {
        *self
            .inner
            .ui_notifier
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(notifier);
    }

    /// Marks renderer work pending and wakes the event loop without waiting.
    pub(crate) fn request_redraw(&self) -> bool {
        let was_pending = self.inner.redraw_requested.swap(true, Ordering::AcqRel);
        if !was_pending {
            self.notify_redraw();
        }
        !was_pending
    }

    /// Consumes the wakeup represented by the render currently beginning.
    /// Work requested during that render can then post one fresh wakeup.
    pub(crate) fn begin_redraw(&self) {
        self.inner.redraw_requested.store(false, Ordering::Release);
    }

    fn notify_redraw(&self) {
        let notifier = self
            .inner
            .redraw_notifier
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(notifier) = notifier {
            notifier();
        }
    }

    pub(crate) fn notify_ui(&self) {
        let notifier = self
            .inner
            .ui_notifier
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(notifier) = notifier {
            notifier();
        }
    }

    pub(crate) fn drain_into(
        &self,
        output: &mut Vec<AdmittedSample>,
    ) -> Option<InputDiscontinuity> {
        let mut raw = self.raw_input();
        let first = output.len();
        while let Some(queued) = raw.queue.pop() {
            output.push(AdmittedSample::new(queued));
        }
        output.extend(raw.pending_transitions.drain(..).map(AdmittedSample::new));
        for admitted in &mut output[first..] {
            let sample = admitted.queued.sample;
            if admitted.queued.sample.phase != PointerPhase::Begin {
                continue;
            }
            let Some(begin) = raw.begins.pop_front() else {
                debug_assert!(false, "every admitted Begin retains its admission metadata");
                continue;
            };
            debug_assert_eq!(begin.sequence, sample.sequence);
            admitted.begin_layer = Some(begin.layer);
            admitted.temporary_picker = begin.temporary_picker;
            admitted.picker_epoch = begin.picker_epoch;
            admitted.transform_scale_mode = begin.transform_scale_mode;
        }
        let discontinuity = raw.discontinuity.take();
        if discontinuity.is_some() {
            raw.admitted_active = false;
            raw.admitted_temporary_picker = false;
            raw.stats.discontinuities_acknowledged =
                raw.stats.discontinuities_acknowledged.saturating_add(1);
        }
        let performance_start = raw.performance_batch_start.take();
        drop(raw);
        if discontinuity.is_none() && output.len() > first {
            crate::performance::input_dequeued(performance_start);
        }
        discontinuity
    }

    /// Maximum number of samples one drain can transfer from the primary
    /// queue and its transition-only retry lane together.
    pub(crate) fn maximum_drain_len(&self) -> usize {
        self.raw_input().transition_capacity.saturating_mul(2)
    }

    pub(crate) fn primary_input_capacity(&self) -> usize {
        self.raw_input().transition_capacity
    }

    pub(crate) fn input_safety_stats(&self) -> InputSafetyStats {
        self.raw_input().stats
    }

    /// Publishes the physical surface metrics exposed by `CustomPaintSource`.
    ///
    /// A size or scale change invalidates the independently measured layout
    /// origin until the event-loop owner publishes a matching complete view.
    pub(crate) fn publish_canvas_surface(&self, width_px: u32, height_px: u32, scale: f64) -> bool {
        let mut viewport = self.canvas_viewport();
        let changed = viewport.width_px != width_px
            || viewport.height_px != height_px
            || viewport.scale.to_bits() != scale.to_bits();
        if changed {
            viewport.width_px = width_px;
            viewport.height_px = height_px;
            viewport.scale = scale;
            viewport.origin_client_px = None;
            viewport.revision = viewport.revision.wrapping_add(1);
            viewport.geometry_epoch = viewport.geometry_epoch.wrapping_add(1);
        }
        changed
    }

    /// Publishes the affine that the renderer actually used for the display
    /// texture. Input admission observes the same revisioned mapping.
    pub(crate) fn publish_renderer_view(
        &self,
        pan: Point,
        zoom: f64,
        rotation_radians: f64,
        mirrored_horizontal: bool,
        geometry_epoch: u64,
    ) -> Result<CanvasViewportSnapshot, CanvasViewportPublishError> {
        let mut viewport = self.canvas_viewport();
        if viewport.geometry_epoch != geometry_epoch {
            return Err(CanvasViewportPublishError::StaleGeometry);
        }
        let candidate = ViewportTransform {
            revision: viewport.revision,
            window_origin_physical: Point { x: 0.0, y: 0.0 },
            physical_size: [viewport.width_px, viewport.height_px],
            dpi_scale: viewport.scale,
            pan,
            zoom,
            rotation_radians,
            mirrored_horizontal,
        };
        if candidate.validate().is_err() {
            return Err(CanvasViewportPublishError::InvalidGeometry);
        }
        let changed = viewport.origin_client_px.is_none()
            || viewport.pan != pan
            || viewport.zoom.to_bits() != zoom.to_bits()
            || viewport.rotation_radians.to_bits() != rotation_radians.to_bits()
            || viewport.mirrored_horizontal != mirrored_horizontal;
        if changed {
            viewport.origin_client_px = Some(Point { x: 0.0, y: 0.0 });
            viewport.pan = pan;
            viewport.zoom = zoom;
            viewport.rotation_radians = rotation_radians;
            viewport.mirrored_horizontal = mirrored_horizontal;
            viewport.revision = viewport.revision.wrapping_add(1);
        }
        Ok(*viewport)
    }

    pub(crate) fn invalidate_canvas_viewport(&self) {
        {
            let mut viewport = self.canvas_viewport();
            viewport.width_px = 0;
            viewport.height_px = 0;
            viewport.origin_client_px = None;
            viewport.revision = viewport.revision.wrapping_add(1);
            viewport.geometry_epoch = viewport.geometry_epoch.wrapping_add(1);
        }
        self.clear_navigator_viewport();
    }

    pub(crate) fn canvas_viewport_snapshot(&self) -> CanvasViewportSnapshot {
        *self.canvas_viewport()
    }

    fn raw_input(&self) -> MutexGuard<'_, RawInputState> {
        self.inner
            .raw_input
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn canvas_viewport(&self) -> MutexGuard<'_, CanvasViewportSnapshot> {
        self.inner
            .canvas_viewport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyatidraw_input::PenButtons;

    #[test]
    fn temporary_read_barrier_cannot_be_released_by_old_or_other_device_completion() {
        // Product risk: an old cancelled picker or recorder-local sequence
        // collision may let the next stroke paint before its sampled color.
        let bridge = LiveInkBridge::with_capacity(8, LayerId(7));
        let sample = |device, sequence, phase| StylusSample {
            sequence,
            device_id: device,
            phase,
            timestamp_ns: sequence,
            position_document: Point { x: 1.0, y: 1.0 },
            pressure: 1.0,
            tilt: None,
            twist_radians: None,
            tangential_pressure: None,
            buttons: PenButtons::default(),
            eraser: false,
            viewport_revision: 0,
        };
        let picker = NativeInputIntent {
            temporary_picker: true,
            ..NativeInputIntent::default()
        };
        bridge
            .push_native_input(sample(1, 1, PointerPhase::Begin), picker)
            .unwrap();
        bridge.push(sample(1, 2, PointerPhase::Cancel)).unwrap();
        bridge
            .push_native_input(sample(2, 1, PointerPhase::Begin), picker)
            .unwrap();
        bridge.push(sample(2, 2, PointerPhase::End)).unwrap();
        bridge.complete_temporary_pick((1, 2));
        bridge.resume_after_edit();
        assert!(bridge.push(sample(1, 3, PointerPhase::Begin)).is_err());
        let mut admitted = Vec::new();
        bridge.drain_into(&mut admitted);
        assert_eq!(
            admitted.len(),
            4,
            "all admitted transitions survive the barrier"
        );
        assert!(admitted[0].temporary_picker && admitted[2].temporary_picker);
        assert!(!admitted[1].temporary_picker && !admitted[3].temporary_picker);
        bridge.complete_temporary_pick((2, 2));
        assert!(bridge.push(sample(1, 4, PointerPhase::Move)).is_err());
        assert!(bridge.push(sample(1, 5, PointerPhase::Begin)).is_ok());
    }

    #[test]
    fn native_navigation_preserves_delta_and_order_without_rebasing_ui_edits() {
        // Product risk: flooding native input must not lose movement, reorder
        // it across zoom/edits, or remove artwork commands' revision guards.
        use nyatidraw_api::ViewportCommand;
        let bridge = LiveInkBridge::with_capacity(8, LayerId(7));
        for _ in 0..4096 {
            bridge
                .push_native_viewport(ViewportCommand::PanBy {
                    logical_x: 2,
                    logical_y: -1,
                })
                .unwrap();
        }
        bridge
            .push_native_viewport(ViewportCommand::ZoomSteps(1))
            .unwrap();
        bridge
            .push_ui_editor_command(EditorCommand::Project(nyatidraw_api::ProjectCommand::Save))
            .unwrap();
        bridge
            .push_native_viewport(ViewportCommand::PanBy {
                logical_x: -3,
                logical_y: 4,
            })
            .unwrap();
        let mut commands = Vec::new();
        bridge.drain_editor_commands(&mut commands);
        assert!(matches!(
            commands.as_slice(),
            [
                CanvasCommand::NativeViewport {
                    command: ViewportCommand::PanBy {
                        logical_x: 8192,
                        logical_y: -4096,
                    },
                    ..
                },
                CanvasCommand::NativeViewport {
                    command: ViewportCommand::ZoomSteps(1),
                    ..
                },
                CanvasCommand::Ui(CommandEnvelope {
                    based_on: Revision(0),
                    ..
                }),
                CanvasCommand::NativeViewport {
                    command: ViewportCommand::PanBy {
                        logical_x: -3,
                        logical_y: 4,
                    },
                    ..
                },
            ]
        ));

        for _ in 0..bridge.inner.command_capacity {
            bridge
                .push_native_viewport(ViewportCommand::ZoomSteps(1))
                .unwrap();
        }
        assert!(
            bridge
                .push_native_viewport(ViewportCommand::ZoomSteps(-1))
                .is_err()
        );
        bridge.reset_for_project_activation();
        bridge.drain_editor_commands(&mut commands);
        assert!(
            commands.is_empty(),
            "navigation must not cross project replacement"
        );
        assert!(bridge.begin_close());
        assert!(
            bridge
                .push_native_viewport(ViewportCommand::ZoomSteps(1))
                .is_err()
        );
    }

    #[test]
    fn stale_render_geometry_cannot_reenable_input_after_resize_or_hide() {
        // Product risk: input admitted against an obsolete completed frame
        // draws into the wrong document coordinates after concurrent resize.
        let bridge = LiveInkBridge::with_capacity(8, LayerId(7));
        let pan = Point { x: 0.0, y: 0.0 };
        bridge.publish_canvas_surface(800, 600, 1.0);
        let old_epoch = bridge.canvas_viewport_snapshot().geometry_epoch;
        let displayed = bridge
            .publish_renderer_view(pan, 1.0, 0.0, false, old_epoch)
            .unwrap();
        assert!(
            bridge
                .canvas_viewport_snapshot()
                .recorder_mapping()
                .is_some()
        );
        let mirrored = bridge
            .publish_renderer_view(pan, 1.0, 0.0, true, old_epoch)
            .unwrap();
        assert_ne!(
            mirrored.revision, displayed.revision,
            "mirror changes input revision even when pan and zoom match"
        );
        let sample = mirrored
            .recorder_mapping()
            .unwrap()
            .document_point(Point { x: 30.0, y: 20.0 });
        assert_eq!(sample, Point { x: -30.0, y: 20.0 });
        bridge.publish_canvas_surface(1600, 900, 1.5);
        let resized = bridge.canvas_viewport_snapshot();
        assert!(resized.recorder_mapping().is_none());
        assert_eq!(
            bridge.publish_renderer_view(pan, 2.0, 0.0, false, old_epoch),
            Err(CanvasViewportPublishError::StaleGeometry)
        );
        assert_eq!(bridge.canvas_viewport_snapshot(), resized);
        bridge
            .publish_renderer_view(pan, 1.0, 0.0, false, resized.geometry_epoch)
            .unwrap();
        bridge.invalidate_canvas_viewport();
        let hidden = bridge.canvas_viewport_snapshot();
        assert_eq!(
            bridge.publish_renderer_view(pan, 1.0, 0.0, false, resized.geometry_epoch),
            Err(CanvasViewportPublishError::StaleGeometry)
        );
        assert_eq!(bridge.canvas_viewport_snapshot(), hidden);
        assert!(hidden.recorder_mapping().is_none());
    }

    #[test]
    fn save_as_completion_cannot_reopen_input_after_framework_retirement() {
        // Product risk: releasing a Save As pause during emergency teardown
        // must not admit artwork behind the retiring writer's final drain.
        let bridge = LiveInkBridge::with_capacity(8, LayerId(7));
        bridge.queue_save_as("copy.ntdr".into()).unwrap();
        bridge.begin_retirement();
        bridge.finish_save_as();
        bridge.reopen_after_close_failure();
        assert!(bridge.is_closing());
        assert!(bridge.push(sample(1, PointerPhase::Begin)).is_err());
        assert!(
            bridge
                .push_ui_editor_command(EditorCommand::Project(nyatidraw_api::ProjectCommand::Save))
                .is_err()
        );
    }

    #[test]
    fn edit_admission_never_splits_a_stroke_or_adopts_a_paused_gesture_tail() {
        let bridge = LiveInkBridge::with_capacity(8, LayerId(7));
        let mut received = Vec::new();
        bridge.push(sample(1, PointerPhase::Begin)).unwrap();
        bridge.drain_into(&mut received);
        assert!(
            !bridge.try_pause_for_edit(),
            "an empty queue can still have an active stroke"
        );
        bridge.push(sample(2, PointerPhase::End)).unwrap();
        assert!(
            !bridge.try_pause_for_edit(),
            "queued End must be consumed before editing"
        );
        bridge.drain_into(&mut received);
        assert!(bridge.try_pause_for_edit());
        for (sequence, phase) in [(3, PointerPhase::Begin), (4, PointerPhase::Move)] {
            assert_eq!(
                bridge.push(sample(sequence, phase)),
                Err(PushError::AdmissionPaused)
            );
        }
        bridge.resume_after_edit();
        assert_eq!(
            bridge.push(sample(5, PointerPhase::End)),
            Err(PushError::AdmissionPaused)
        );
        bridge.push(sample(6, PointerPhase::Begin)).unwrap();
        bridge.push(sample(7, PointerPhase::End)).unwrap();
        assert!(bridge.drain_into(&mut received).is_none());
        assert_eq!(
            received
                .iter()
                .map(|item| item.queued.sample.sequence)
                .collect::<Vec<_>>(),
            [1, 2, 6, 7],
            "only complete admitted gestures reach replay"
        );
        assert!(bridge.try_pause_for_edit());
        bridge.reset_for_project_activation();
        bridge.push(sample(8, PointerPhase::Begin)).unwrap();
    }

    #[test]
    fn close_boundary_preserves_admitted_input_and_rejects_late_artwork() {
        let bridge = LiveInkBridge::with_capacity(2, LayerId(7));
        bridge.push(sample(1, PointerPhase::Begin)).unwrap();
        bridge.push(sample(2, PointerPhase::Move)).unwrap();
        bridge
            .push_editor_command(
                Revision(0),
                EditorCommand::Project(nyatidraw_api::ProjectCommand::Save),
            )
            .unwrap();
        assert!(bridge.begin_close());
        assert!(!bridge.begin_close());
        assert!(bridge.push(sample(3, PointerPhase::End)).is_err());
        assert!(
            bridge
                .push_editor_command(
                    Revision(0),
                    EditorCommand::Project(nyatidraw_api::ProjectCommand::Save)
                )
                .is_err()
        );
        let mut received = Vec::new();
        assert!(bridge.drain_into(&mut received).is_none());
        assert_eq!(
            received
                .iter()
                .map(|entry| entry.queued.sample.sequence)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );
        let mut commands = Vec::new();
        bridge.drain_editor_commands(&mut commands);
        assert_eq!(commands.len(), 1, "an admitted Save must survive Close");
        assert!(
            !bridge.workspace_failed(),
            "intentional close is not input discontinuity"
        );
    }

    #[test]
    fn save_as_boundary_keeps_admitted_artwork_and_blocks_close_until_completion() {
        // Product risk: late input/commands must not disappear during document
        // replacement, and Close must not bypass an in-flight durable copy.
        let bridge = LiveInkBridge::with_capacity(8, LayerId(7));
        bridge.push(sample(1, PointerPhase::Begin)).unwrap();
        bridge.push(sample(2, PointerPhase::End)).unwrap();
        bridge
            .push_editor_command(
                Revision(0),
                EditorCommand::Project(nyatidraw_api::ProjectCommand::Save),
            )
            .unwrap();
        bridge
            .queue_save_as(std::path::PathBuf::from("new.ntdr"))
            .unwrap();
        assert!(!bridge.begin_close());
        assert!(!bridge.is_closing());
        assert!(bridge.push(sample(3, PointerPhase::Begin)).is_err());
        assert!(
            bridge
                .push_editor_command(
                    Revision(0),
                    EditorCommand::Project(nyatidraw_api::ProjectCommand::Save)
                )
                .is_err()
        );
        let mut samples = Vec::new();
        assert!(bridge.drain_into(&mut samples).is_none());
        assert_eq!(samples.len(), 2);
        let mut commands = Vec::new();
        bridge.drain_editor_commands(&mut commands);
        assert_eq!(commands.len(), 1);
        assert!(bridge.take_save_as().is_some());
        bridge.finish_save_as();
        assert!(bridge.push(sample(4, PointerPhase::Begin)).is_ok());
        assert!(!bridge.workspace_failed());
    }

    #[test]
    fn fatal_workspace_latch_preserves_error_projection_and_quarantines_art_input() {
        let bridge = LiveInkBridge::with_capacity(2, LayerId(7));
        let mut ready = UiProjection::empty();
        ready.workspace = WorkspaceProjection::Ready;
        ready.revision = Revision(4);
        bridge.publish_editor_event(
            EditorEvent::ProjectionChanged {
                revision: ready.revision,
            },
            Some(ready.clone()),
        );

        assert!(bridge.publish_workspace_error("writer failed".into()));
        bridge.publish_editor_event(
            EditorEvent::CommandAccepted {
                command: CommandId(1),
                revision: Revision(6),
            },
            Some(ready),
        );
        bridge.publish_editor_event(
            EditorEvent::CommandRejected {
                command: CommandId(2),
                reason: nyatidraw_api::CommandRejectReason::WorkspaceFailed,
            },
            None,
        );

        let (projection, event) = bridge.protocol_snapshot();
        assert!(projection.dirty);
        assert!(matches!(
            projection.workspace,
            WorkspaceProjection::Error { ref summary } if summary == "writer failed"
        ));
        assert_eq!(projection.revision, Revision(5));
        assert!(matches!(
            event.map(|event| event.event),
            Some(EditorEvent::CommandRejected {
                reason: nyatidraw_api::CommandRejectReason::WorkspaceFailed,
                ..
            })
        ));
        assert!(bridge.push(sample(9, PointerPhase::Begin)).is_err());
        assert!(
            bridge
                .push_editor_command(
                    Revision(5),
                    EditorCommand::Viewport(nyatidraw_api::ViewportCommand::FitDocument)
                )
                .is_err()
        );
        assert_eq!(bridge.input_safety_stats().quarantined_after_fatal, 1);
    }

    #[test]
    fn source_export_failure_survives_reopen_without_blocking_the_next_save() {
        // Product risk: failed Save As must retain the source PNG warning,
        // but its new writer's first successful Save must clear that warning.
        for generation in [1, 99, u64::MAX] {
            let bridge = LiveInkBridge::with_capacity(2, LayerId(7));
            bridge.publish_export_status(ExportStatus::Failed { generation });
            let previous = bridge.export_status_snapshot();
            bridge.reset_for_project_activation();
            bridge.restore_export_failure_after_reopen(previous);
            assert_eq!(
                bridge.export_status_snapshot(),
                ExportStatus::Failed { generation: 0 }
            );
            for status in [
                ExportStatus::Waiting { generation: 1 },
                ExportStatus::Running { generation: 1 },
                ExportStatus::Current { generation: 1 },
            ] {
                bridge.publish_export_status(status);
                assert_eq!(bridge.export_status_snapshot(), status);
            }
        }
    }

    #[test]
    fn writer_exit_fails_only_an_incomplete_png_export() {
        // Product risk: a writer fail-stop/panic/disconnect must not leave the
        // UI waiting forever, nor erase evidence that an older PNG is current.
        let bridge = LiveInkBridge::with_capacity(2, LayerId(7));
        bridge.publish_export_status(ExportStatus::Current { generation: 4 });
        bridge.fail_incomplete_export();
        assert_eq!(
            bridge.export_status_snapshot(),
            ExportStatus::Current { generation: 4 }
        );

        bridge.publish_export_status(ExportStatus::Queued { generation: 5 });
        bridge.fail_incomplete_export();
        assert_eq!(
            bridge.export_status_snapshot(),
            ExportStatus::Failed { generation: 5 }
        );
        bridge.publish_export_status(ExportStatus::Waiting { generation: 6 });
        bridge.publish_export_status(ExportStatus::Current { generation: 5 });
        assert_eq!(
            bridge.export_status_snapshot(),
            ExportStatus::Waiting { generation: 6 }
        );
        bridge.fail_incomplete_export();
        assert_eq!(
            bridge.export_status_snapshot(),
            ExportStatus::Failed { generation: 6 }
        );
    }

    fn sample(sequence: u64, phase: PointerPhase) -> StylusSample {
        StylusSample {
            sequence,
            timestamp_ns: sequence,
            device_id: 1,
            phase,
            position_document: Point { x: 1.0, y: 1.0 },
            pressure: 0.5,
            tilt: None,
            twist_radians: None,
            tangential_pressure: None,
            buttons: PenButtons::default(),
            eraser: false,
            viewport_revision: 0,
        }
    }
}
